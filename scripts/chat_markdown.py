"""Markdown 对话导出：只解析有明确边界的发言，文章中的分隔线不是换人。"""

import json
import re
from dataclasses import dataclass


@dataclass
class Message:
    role: str
    text: str
    orig_at_ms: int | None = None
    quoted: list["Message"] | None = None
    wraps: int = 0


ROLES = {"user", "assistant", "system", "developer", "tool"}
HEADING = re.compile(r"## [^\s]+ ([A-Za-z]+)[ \t]*")
FENCE = re.compile(r" {0,3}(`{3,}|~{3,})(.*)")


def _embedded(text: str) -> Message | None:
    # 有的导出器在接近一万字符处强制折行，甚至会把转义序列切开。
    # 只修解码器在字符串内部指明的非法折行，不能吞掉对象后面的提问。
    wraps = last_break = 0
    decoder = json.JSONDecoder()
    while True:
        try:
            obj, end = decoder.raw_decode(text)
            break
        except json.JSONDecodeError as err:
            pos = err.pos
            if err.msg.startswith("Invalid \\escape") and text.startswith("\\\n", pos):
                pos += 1
            elif not err.msg.startswith("Invalid control character"):
                raise ValueError("内嵌对话 JSON 格式错误") from None
            line_start = max(last_break, text.rfind("\n", 0, pos) + 1)
            if text[pos:pos + 1] != "\n" or pos - line_start < 9900:
                raise ValueError("内嵌对话 JSON 中有无法确认的断行") from None
            last_break = pos
            text = text[:pos] + text[pos + 1:]
            wraps += 1
    if "messages" not in obj:
        return None
    if not isinstance(obj["messages"], list) or not obj["messages"]:
        raise ValueError("内嵌对话缺少消息列表")
    quoted = []
    for row in obj["messages"]:
        match row:
            case {"role": str(role), "content": str(body)} if role.lower() in ROLES:
                at = row.get("createAt")
            case _:
                raise ValueError("内嵌消息缺少可识别的角色或正文")
        if at is not None and type(at) is not int:
            raise ValueError("内嵌消息时间必须是整数毫秒")
        quoted.append(Message(role.lower(), body, at))
    return Message("user", text[end:].removeprefix("\n"), quoted=quoted, wraps=wraps)


def _message(role: str, body: str) -> Message:
    if not body.strip():
        raise ValueError("存在空发言")
    if role == "user" and body.lstrip().startswith("{") and re.search(r'"messages"\s*:', body):
        quoted = _embedded(body.lstrip())
        if quoted is not None:
            return quoted
    return Message(role, body)


def parse(text: str) -> tuple[str, list[Message]]:
    lines = text.removesuffix("\n").split("\n")
    if len(lines) < 5 or not lines[0].startswith("# ") or lines[1] or not lines[0][2:].strip():
        raise ValueError("缺少对话标题或首条发言")
    messages = []
    i = 2
    while i < len(lines):
        heading = HEADING.fullmatch(lines[i])
        if not heading or heading[1].lower() not in ROLES or lines[i + 1:i + 2] != [""]:
            raise ValueError(f"第 {i + 1} 行角色或分隔格式错误")
        role = heading[1].lower()
        start = i = i + 2
        fence = None
        while i < len(lines):
            marker = FENCE.fullmatch(lines[i])
            if marker:
                delim, info = marker.groups()
                if fence is None and not (delim[0] == "`" and "`" in info):
                    fence = delim
                elif fence and delim.startswith(fence) and not info.strip():
                    fence = None
            elif fence is None and (candidate := HEADING.fullmatch(lines[i])):
                if i >= start + 2 and lines[i - 2:i] == ["", "---"]:
                    break
                if candidate[1].lower() in ROLES:
                    raise ValueError(f"第 {i + 1} 行角色标题前缺少分隔线")
            i += 1
        if fence:
            raise ValueError("存在未闭合的代码块，无法确定发言边界")
        stop = i - 2 if i < len(lines) else i
        messages.append(_message(role, "\n".join(lines[start:stop])))
    return lines[0][2:], messages
