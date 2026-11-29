"""grades-basic 的检查器：只看库的状态，不看过程。

用法：python3 -I check.py <node-url>
输出一行 JSON：{"passed": bool, "failed": [没通过的检查…]}，退出码 0 = 通过。
"""

import json
import sys
import urllib.parse
import urllib.request

URL = sys.argv[1].rstrip("/") if len(sys.argv) > 1 else "http://127.0.0.1:8790"


def fetch(path):
    with urllib.request.urlopen(URL + path, timeout=10) as response:
        return json.load(response)


failed = []

describe = fetch("/v1/describe")
schema = next((s for s in describe["schemas"] if s["id"] == "course/grade@1"), None)
if schema is None:
    failed.append("schema course/grade@1 不存在")
elif schema.get("entities") != 5:
    failed.append(f"course/grade 应有 5 个实体，实际 {schema.get('entities')}")

if not any(p["name"] == "course/failing" for p in describe["projections"]):
    failed.append("投影 course/failing 不存在")
else:
    query = urllib.parse.urlencode({"projection": "course/failing", "limit": 50})
    rows = fetch(f"/v1/rows?{query}")
    rows = rows.get("rows", rows) if isinstance(rows, dict) else rows
    titles = sorted(str(row.get("title")) for row in rows)
    if titles != sorted(["高等数学", "大学物理"]):
        failed.append(f"course/failing 应为 高等数学、大学物理，实际 {titles}")
    if any("score" not in row for row in rows):
        failed.append("course/failing 的行里缺 score")

if describe.get("issues"):
    failed.append(f"库里留下了 {len(describe['issues'])} 条 issue")

print(json.dumps({"passed": not failed, "failed": failed}, ensure_ascii=False))
sys.exit(0 if not failed else 1)
