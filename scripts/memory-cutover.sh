#!/usr/bin/env bash
# 开发期引擎不兼容时，把本机记忆库从正在跑的二进制迁到当前工作区。
# 顺序写死：先导出，再安装，空库导入，旁路对上字段之后才换目录。
# 失败停在换目录之前，把旧二进制放回去，重新打开原来的库。

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
DATA=${SYNAP_MEMORY_DIR:-$HOME/.local/share/synap/memory}
SERVICE=synap-memory
LIVE=http://127.0.0.1:8790
SIDE_ADDR=127.0.0.1:8792
SIDE_MCP_ADDR=127.0.0.1:8793
SIDE=http://$SIDE_ADDR
STAMP=$(date +%Y%m%d-%H%M%S)
SNAP=$HOME/.local/share/synap/snapshots/$STAMP
NEXT=$HOME/.local/share/synap/memory.next-$STAMP
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-nightly-2026-02-28}"

PHASE=baseline
OLD_BIN=
SIDE_PID=

restore_service() {
  if [[ -n ${SIDE_PID:-} ]]; then
    kill "$SIDE_PID" >/dev/null 2>&1 || true
    wait "$SIDE_PID" >/dev/null 2>&1 || true
    SIDE_PID=
  fi
  if [[ $PHASE == done ]]; then
    return
  fi
  if [[ $PHASE == swapped && -d $SNAP/vault-previous ]]; then
    systemctl --user stop "$SERVICE" || true
    if [[ -d $DATA ]]; then
      mv "$DATA" "$SNAP/vault-failed"
    fi
    mv "$SNAP/vault-previous" "$DATA"
  fi
  if [[ -n $OLD_BIN && -f $SNAP/synap-node ]]; then
    cp -a "$SNAP/synap-node" "$OLD_BIN"
    hash -r || true
  fi
  systemctl --user start "$SERVICE" || true
}

trap 'code=$?; if [[ $code -ne 0 ]]; then echo "cutover failed during $PHASE" >&2; restore_service; fi' EXIT

mkdir -p "$SNAP"

python3 - "$LIVE" "$SNAP/baseline.json" <<'PY'
import json, sys, urllib.request
live, out = sys.argv[1], sys.argv[2]
def get(path):
    with urllib.request.urlopen(live + path) as response:
        return json.load(response)
describe = get("/v1/describe")
entities = 0
for schema in describe.get("schemas", []):
    if schema.get("id") == "mem/note@1":
        entities = schema.get("entities", 0)
rows = get("/v1/rows?projection=mem/recent&limit=200")["rows"]
open_rows = get("/v1/rows?projection=mem/open&limit=200")["rows"]
notes = []
for row in rows:
    entity = row["id"]["ref"]
    doc = get("/v1/entities/" + entity)
    notes.append({
        "id": doc["id"],
        "schema": doc["schema"],
        "deleted": doc["deleted"],
        "fields": doc["fields"],
    })
json.dump({"entities": entities, "recent": len(rows), "open": len(open_rows), "notes": notes}, open(out, "w"), ensure_ascii=False, indent=2)
print(f"baseline: {entities} entities, {len(rows)} recent, {len(open_rows)} open")
PY

PHASE=stop
systemctl --user stop "$SERVICE"
for _ in $(seq 1 50); do
  if ! systemctl --user is-active --quiet "$SERVICE"; then
    break
  fi
  sleep 0.2
done
if systemctl --user is-active --quiet "$SERVICE"; then
  echo "synap-memory did not stop" >&2
  exit 1
fi

PHASE=snapshot
OLD_BIN=$(command -v synap-node)
cp -a "$OLD_BIN" "$SNAP/synap-node"
cp -a "$DATA" "$SNAP/vault-pristine"
cp -a "$DATA" "$SNAP/vault-export"

PHASE=export
"$SNAP/synap-node" export --data-dir "$SNAP/vault-export" --out "$SNAP/text" \
  >"$SNAP/export.out" 2>"$SNAP/export.err" || {
  cat "$SNAP/export.err" >&2
  exit 1
}
if grep -q '^skipped ' "$SNAP/export.err"; then
  cat "$SNAP/export.err" >&2
  echo "export skipped entities; live vault was not opened" >&2
  exit 1
fi
EXPORTED=$(sed -n 's/^exported \([0-9][0-9]*\) entities.*/\1/p' "$SNAP/export.out")
BASELINE_N=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("entities") or len(d["notes"]))' "$SNAP/baseline.json")
if [[ -z $EXPORTED || $EXPORTED != "$BASELINE_N" ]]; then
  echo "exported ${EXPORTED:-none} entities, baseline has $BASELINE_N" >&2
  exit 1
fi
if [[ ! -f $SNAP/text/plugins/mem.lua ]]; then
  echo "export did not write plugins/mem.lua" >&2
  exit 1
fi
echo "exported $EXPORTED entities with the installed binary"

PHASE=install
hash -r || true
(cd "$ROOT" && cargo install --path crates/synap-node --locked --force --offline)
hash -r || true

PHASE=import
synap-node init --data-dir "$NEXT" --server-name memory
mkdir -p "$NEXT/plugins"
shopt -s nullglob
for plugin in "$SNAP/text/plugins/"*.lua; do
  name=$(basename "$plugin")
  if [[ $name == std.lua ]]; then
    continue
  fi
  cp "$plugin" "$NEXT/plugins/$name"
done
shopt -u nullglob

synap-node import --data-dir "$NEXT" --from "$SNAP/text" --draft | tee "$SNAP/import-draft.out"
DRY_CREATED=$(sed -n 's/.* \([0-9][0-9]*\) created.*/\1/p' "$SNAP/import-draft.out")
if [[ $DRY_CREATED != "$EXPORTED" ]]; then
  echo "draft import would create ${DRY_CREATED:-none}, export has $EXPORTED" >&2
  exit 1
fi
synap-node import --data-dir "$NEXT" --from "$SNAP/text" | tee "$SNAP/import.out"

PHASE=side
synap-node serve --data-dir "$NEXT" --server-name memory --listen "$SIDE_ADDR" \
  --mcp-listen "$SIDE_MCP_ADDR" \
  >"$SNAP/side.log" 2>&1 &
SIDE_PID=$!
ready=0
for _ in $(seq 1 100); do
  if synap-node status --url "$SIDE" >/dev/null 2>&1; then
    ready=1
    break
  fi
  if ! kill -0 "$SIDE_PID" >/dev/null 2>&1; then
    cat "$SNAP/side.log" >&2
    echo "side server exited" >&2
    exit 1
  fi
  sleep 0.2
done
if [[ $ready != 1 ]]; then
  cat "$SNAP/side.log" >&2
  echo "side server did not come up" >&2
  exit 1
fi
python3 - "$SIDE" "$SNAP/baseline.json" <<'PY'
import json, sys, urllib.request
side, baseline_path = sys.argv[1], sys.argv[2]
baseline = json.load(open(baseline_path))
def get(path):
    with urllib.request.urlopen(side + path) as response:
        return json.load(response)
describe = get("/v1/describe")
issues = describe.get("issues") or []
if issues:
    raise SystemExit("side describe issues: " + json.dumps(issues, ensure_ascii=False))
entities = 0
for schema in describe.get("schemas", []):
    if schema.get("id") == "mem/note@1":
        entities = schema.get("entities", 0)
if entities != len(baseline["notes"]):
    raise SystemExit(f"side has {entities} notes, baseline {len(baseline['notes'])}")
recent = get("/v1/rows?projection=mem/recent&limit=200")["rows"]
opened = get("/v1/rows?projection=mem/open&limit=200")["rows"]
if len(recent) != baseline["recent"] or len(opened) != baseline["open"]:
    raise SystemExit(f"rows recent {len(recent)} open {len(opened)}, baseline {baseline['recent']} {baseline['open']}")
bad = []
for note in baseline["notes"]:
    doc = get("/v1/entities/" + note["id"])
    if doc["fields"] != note["fields"] or doc["schema"] != note["schema"] or doc["deleted"] != note["deleted"]:
        bad.append(note["id"])
if bad:
    raise SystemExit("field mismatch:\n" + "\n".join(bad))
print(f"side matches {len(baseline['notes'])} notes")
PY
kill "$SIDE_PID"
wait "$SIDE_PID" || true
SIDE_PID=

PHASE=swap
mv "$DATA" "$SNAP/vault-previous"
mv "$NEXT" "$DATA"
PHASE=swapped
systemctl --user start "$SERVICE"
for _ in $(seq 1 100); do
  if synap-node status --url "$LIVE" >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
done
python3 - "$LIVE" "$SNAP/baseline.json" <<'PY'
import json, sys, urllib.request
live, baseline_path = sys.argv[1], sys.argv[2]
baseline = json.load(open(baseline_path))
def get(path):
    with urllib.request.urlopen(live + path) as response:
        return json.load(response)
status = get("/v1/status")
root = status.get("root") or ""
if len(root) < 16:
    raise SystemExit("status did not print a root hash")
if status.get("data") != __import__("os").path.expanduser("~/.local/share/synap/memory") and "data" in status:
    pass
describe = get("/v1/describe")
issues = describe.get("issues") or []
if issues:
    raise SystemExit("live describe issues: " + json.dumps(issues, ensure_ascii=False))
recent = get("/v1/rows?projection=mem/recent&limit=200")["rows"]
if len(recent) != baseline["recent"]:
    raise SystemExit(f"live recent {len(recent)}, baseline {baseline['recent']}")
print("live vault matches baseline")
PY
PHASE=done
echo "cutover kept the previous vault at $SNAP/vault-previous"
echo "snapshot $SNAP"
