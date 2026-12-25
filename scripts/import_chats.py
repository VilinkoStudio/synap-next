#!/usr/bin/env python3
"""通过本机 Synap 节点把 Markdown 对话导入现有资料库。默认只试跑，不改 main。"""

import argparse
import json
import re
import sys
from collections import Counter
from hashlib import sha256
from http.client import HTTPConnection, HTTPException
from pathlib import Path
from urllib.parse import urlencode

from chat_markdown import Message, parse

PLUGIN = Path(__file__).resolve().parents[1] / "evals/plugins/chat.lua"
SECRET = re.compile(
    r"\b(?:sk-|gh[pors]_|AKIA|xox[bp]-)[a-z0-9_-]{13,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|"
    r"\bbearer\s+[a-z0-9_./:+-]{12,}|"
    r'''\b(?:authorization|api[_-]?key|[a-z_-]*token|password|passwd|secret)[\s"']*[:=][\s"']*[a-z0-9_./:+-]{7,}''',
    re.IGNORECASE,
)


def sources(directory):
    paths = sorted(directory.glob("*.md")) if directory.is_dir() else [directory]
    if not paths:
        raise ValueError("没有找到 Markdown 文件")
    for number, path in enumerate(paths, 1):
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"第 {number} 个输入不是普通文件")
        try:
            title, messages = parse(path.read_text(encoding="utf-8-sig"))
        except UnicodeError:
            raise ValueError(f"文件 {number} 不是 UTF-8") from None
        except ValueError as err:
            raise ValueError(f"文件 {number}: {err}") from None
        if SECRET.search(title) or any(
            SECRET.search(msg.text) or any(SECRET.search(q.text) for q in msg.quoted or ())
            for msg in messages
        ):
            raise ValueError(f"文件 {number} 的待导入正文或标题疑似含凭据，请先检查原件")
        yield title, messages


def digest(value):
    return sha256(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


def request(conn, method, path, body=None, **query):
    url = "/v1/" + path
    if query:
        url += "?" + urlencode(query)
    data = None if body is None else json.dumps(body, ensure_ascii=False).encode()
    conn.request(method, url, data, {"Content-Type": "application/json"})
    response = conn.getresponse()
    data = response.read()
    if not 200 <= response.status < 300:
        # 错误正文可能带有写入参数，不把它们输出到日志。
        raise ValueError(f"{method} {path}: HTTP {response.status}")
    return json.loads(data)


class Importer:
    def __init__(self, conn, draft):
        self.conn = conn
        self.draft = draft
        self.counts = Counter(sessions=0, messages=0, extended=0, unchanged=0, wraps=0)
        self.extended = set()
        self.created = set()

    def prepare(self):
        catalog = request(self.conn, "GET", "describe", draft=self.draft)
        if catalog["issues"]:
            raise ValueError("目标库有诊断，请先检查 describe.issues")
        if not any(p["id"] == "chat" for p in catalog["plugins"]):
            request(self.conn, "POST", "plugins", {"source": PLUGIN.read_text(), "install": True},
                    draft=self.draft)
            catalog = request(self.conn, "GET", "describe", draft=self.draft)
        schemas = {s["id"]: s for s in catalog["schemas"]}
        required = {"session", "previous", "quoted_session", "role", "text", "turn", "orig_at_ms"}
        if not required.issubset(schemas["chat/message@1"]["construct"]["args"]):
            raise ValueError("请先在草稿中升级 chat 插件")

    def rows(self, projection, prefix):
        # 长消息占用整个覆盖值；小窗口避免超过 read 的 1 MiB 回包上限。
        window = {"kind": "page", "limit": 8}
        spec = {"projection": projection, "prefix": prefix, "window": window}
        while True:
            body = {"draft": self.draft, "queries": {"q": spec}}
            page = request(self.conn, "POST", "read", body)["results"]["q"]
            yield from (r["value"] for r in page["rows"])
            if not page["next"]:
                break
            window["after"] = page["next"]

    def batch(self, ops):
        result = request(self.conn, "POST", f"drafts/{self.draft}/batch", {"ops": ops})
        return [r["entity"] for r in result["results"]]

    def markdown(self, title: str, messages: list[Message]):
        quoted = {}
        opening_quote = None
        for i, message in enumerate(messages):
            if message.quoted:
                self.counts["wraps"] += message.wraps
                key = digest([(m.role, m.text, m.orig_at_ms) for m in message.quoted])
                quoted[i] = self.session("embedded-json", key, "引用的对话", message.quoted, {})
                if i == 0:
                    opening_quote = key
        # 这个格式没有会话 ID。标题和开场白不变才尝试按前缀续写，不靠文件路径或修改时间。
        first = messages[0]
        key = digest([title, first.role, first.text, opening_quote])
        self.session("markdown", key, title, messages, quoted)

    def check(self, session, messages, quoted):
        ids = []
        for i, row in enumerate(self.rows("chat/transcript", [{"$ref": session}])):
            if i >= len(messages):
                raise ValueError("输入比库中已有会话短，拒绝截断")
            msg = messages[i]
            expected = {
                "turn": i + 1, "step": 0, "body": msg.text, "role": msg.role,
                "orig_at_ms": msg.orig_at_ms, "previous": ids[-1] if i else None,
                "quoted_session": {"$ref": quoted[i]} if i in quoted else None,
            }
            if any(row.get(k) != v for k, v in expected.items()):
                raise ValueError(f"第 {i + 1} 条消息与原文或接续关系不一致，不覆盖")
            ids.append(row["id"])
        doc = request(self.conn, "GET", f"entities/{session}", draft=self.draft)
        if doc["heads"] != 1 or doc["fields"]["members"] != ids:
            raise ValueError("会话存在分叉，或成员与可见消息不一致")
        return ids

    def session(self, source, key, title, messages, quoted):
        existing = list(self.rows("chat/by_source", [source, key]))
        if len(existing) > 1:
            raise ValueError("同一来源对应多个会话，需先核对")
        if existing:
            session = existing[0]["id"]["$ref"]
            ids = self.check(session, messages, quoted)
            if len(ids) == len(messages):
                self.counts["unchanged"] += 1
                return session
            if session not in self.created:
                self.extended.add(session)
                self.counts["extended"] = len(self.extended)
        else:
            args = {"title": title, "source": source, "external_id": key, "status": "archived"}
            session, = self.batch([{"op": "construct", "schema": "chat/session@1", "args": args}])
            ids = []
            self.created.add(session)
            self.counts["sessions"] += 1

        self.counts["messages"] += len(messages) - len(ids)
        previous = ids[-1]["$ref"] if ids else None
        for start in range(len(ids), len(messages), 64):
            ops = []
            for i, msg in enumerate(messages[start:start + 64], start):
                args = {"session": session, "role": msg.role, "turn": i + 1, "text": msg.text}
                if previous:
                    args["previous"] = previous
                if msg.orig_at_ms is not None:
                    args["orig_at_ms"] = msg.orig_at_ms
                if i in quoted:
                    args["quoted_session"] = quoted[i]
                    args["meta"] = {"repaired_line_breaks": msg.wraps}
                name = f"message{i}"
                ops.append({"op": "construct", "schema": "chat/message@1", "args": args, "bind": name})
                previous = {"$batch": name}
            ids.extend({"$ref": entity} for entity in self.batch(ops))
            previous = ids[-1]["$ref"]
        self.batch([{"op": "call", "entity": session, "trait": "std/Context@1",
                     "method": "set_members", "args": {"members": ids}}])
        if self.check(session, messages, quoted) != ids or len(ids) != len(messages):
            raise ValueError("回读的消息身份或数量不一致")
        return session

    def review(self):
        # 多份导出可能先建后续写同一会话。新建的会话仍只算 created。
        if request(self.conn, "GET", "describe", draft=self.draft)["issues"]:
            raise ValueError("导入产生诊断，请检查索引与投影限制")
        report = request(self.conn, "GET", f"drafts/{self.draft}", limit=0)
        delta = report["entities"]
        if (report["main_moved"] or any(not s["ok"] for s in report["steps"])
                or any(d["kind"] != "added" for d in report["definitions"])
                or report["migration"]["failed"] or delta["deleted"]
                or delta["created"] != self.counts["sessions"] + self.counts["messages"]
                or delta["changed"] != self.counts["extended"]):
            raise ValueError("main 已移动或变更集不符合导入计划，请重新检查")
        return report["root"]


def run(conn, options):
    target = request(conn, "GET", "status")
    if Path(target["data_dir"]) != options.vault.resolve(strict=True):
        raise ValueError("节点打开的不是指定资料库，请核对 --port 和 --vault")
    draft = request(conn, "POST", "drafts")["id"]
    keep = False
    try:
        importer = Importer(conn, draft)
        importer.prepare()
        for title, messages in sources(options.path):
            importer.markdown(title, messages)
        root = importer.review()
        outcome = dict(importer.counts)
        if options.apply and outcome["messages"]:
            result = request(conn, "POST", f"drafts/{draft}/apply", {"expected_root": root, "rebase": False})
            if not result["applied"]:
                raise ValueError("未能发布已核对的草稿")
            keep = True
            outcome.update(applied=True, root=root)
        elif options.stage and outcome["messages"]:
            keep = True
            outcome.update(draft=draft, root=root)
        return outcome
    finally:
        if not keep:
            request(conn, "DELETE", f"drafts/{draft}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path, help="一个 Markdown 文件或含 .md 文件的目录")
    parser.add_argument("--port", type=int, default=8790, help="127.0.0.1 上的 App HTTP 端口")
    parser.add_argument("--vault", type=Path, default=Path.home() / ".local/share/synap/memory",
                        help="核对节点当前打开的资料库路径，默认 ~/.local/share/synap/memory")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--stage", action="store_true", help="保留草稿供审阅，返回草稿 ID 和根")
    mode.add_argument("--apply", action="store_true", help="核对原文、接续和变更集后发布")
    options = parser.parse_args()
    conn = HTTPConnection("127.0.0.1", options.port, timeout=90)
    try:
        print(json.dumps(run(conn, options)))
    except (OSError, HTTPException, ValueError) as err:
        sys.exit(f"导入停止：{err}")
    finally:
        conn.close()


if __name__ == "__main__":
    main()
