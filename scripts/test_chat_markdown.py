import json
import unittest

from chat_markdown import Message, parse

START = "# 会话\n\n## u User\n\n"
NEXT = "\n\n---\n## a Assistant\n\n"


class MarkdownTests(unittest.TestCase):
    def test_only_split_on_role_boundary_outside_code(self):
        for fence in ("```", "~~~~"):
            body = "  正文\n\n---\n分隔线\n" + fence + "md\n示例" + NEXT + "字面量\n" + fence
            title, messages = parse(START + body + NEXT + "回答  \n\n")
            self.assertEqual(title, "会话")
            self.assertEqual(messages, [Message("user", body), Message("assistant", "回答  \n")])

    def test_raw_export_keeps_duplicate_ids_and_filters_metadata(self):
        export = json.dumps({
            "inputs": {"model": "not evidence"},
            "messages": [
                {"id": "x", "role": "assistant", "content": "甲", "createAt": 1760000000001,
                 "reasoningContent": "not evidence"},
                {"id": "x", "role": "user", "content": "甲"},
                {"id": "x", "role": "user", "content": "甲"},
            ],
        })
        _, messages = parse(START + export + "\n我的问题\n")
        self.assertEqual(messages, [Message("user", "我的问题", quoted=[
            Message("assistant", "甲", 1760000000001), Message("user", "甲"), Message("user", "甲"),
        ])])

    def test_repair_only_wrapped_strings_and_keep_suffix(self):
        a = "a" * 9999
        wrapped = '{"messages":[{"role":"user","content":"' + a + "\n" + a + '\\\nn结束"}]}'
        _, messages = parse(START + wrapped + "\n问题\n\n补充\n")
        self.assertEqual(messages, [Message("user", "问题\n\n补充", wraps=2,
                                            quoted=[Message("user", a + a + "\n结束")])])

    def test_malformed_sources_are_not_attributed_to_the_user(self):
        for source in ("", START, START + "正文" + NEXT.replace("Assistant", "Unknown") + "回答",
                       START + "```text" + NEXT + "回答", START + '{"messages":[',
                       START + '{"messages":[{"role":"user","content":"短\n句"}]}',
                       START + '{"messages":[{"role":"unknown","content":"失去角色"}]}'):
            with self.subTest(source=source), self.assertRaises(ValueError):
                parse(source)

    def test_keep_normal_json_as_literal_text(self):
        for body in ('{"content":1}', '{"result":{"messages":[1,2]}}'):
            self.assertEqual(parse(START + body)[1], [Message("user", body)])
