import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/design/markdown/document_history.dart';
import 'package:synap_client/design/markdown/markdown_edits.dart';
import 'package:synap_client/design/markdown/markdown_syntax.dart';

/// `|` 是光标，`«»` 圈住选区。
TextEditingValue at(String text) {
  final open = text.indexOf('«');
  if (open >= 0) {
    final close = text.indexOf('»') - 1;
    return TextEditingValue(
      text: text.replaceAll(RegExp('[«»]'), ''),
      selection: TextSelection(baseOffset: open, extentOffset: close),
    );
  }
  final caret = text.indexOf('‖');
  return TextEditingValue(
    text: text.replaceFirst('‖', ''),
    selection: TextSelection.collapsed(offset: caret),
  );
}

String show(TextEditingValue value) {
  final s = value.selection;
  if (s.isCollapsed) return value.text.replaceRange(s.start, s.start, '‖');
  return value.text
      .replaceRange(s.end, s.end, '»')
      .replaceRange(s.start, s.start, '«');
}

void main() {
  TextEditingValue strong(TextEditingValue v) =>
      toggleMark(v, MarkdownMarkKind.strong);
  TextEditingValue code(TextEditingValue v) =>
      toggleMark(v, MarkdownMarkKind.code);

  void check(
    String name,
    TextEditingValue Function(TextEditingValue) edit,
    List<(String, String)> cases,
  ) => group(name, () {
    for (final (before, after) in cases) {
      test(before.replaceAll('\n', '⏎'), () {
        expect(show(edit(at(before))), after);
      });
    }
  });

  check('加粗', strong, [
    ('今天«下雪»了', '今天**«下雪»**了'),
    ('今天**«下雪»**了', '今天«下雪»了'),
    ('今天«**下雪**»了', '今天«下雪»了'),
    ('今天**下‖雪**了', '今天下‖雪了'),
    ('今天‖', '今天**‖**'),
    ('今天**‖**', '今天‖'),
    ('前«面 »后', '前**«面»** 后'),
    // 标点让到外面，否则标准不认这个强调。
    ('«重点：»后面', '**«重点»**：后面'),
    // 跨段各自成对，标题和列表的标记不圈进去，空行和代码不动。
    ('# «一\n\n- 二\n三»', '# **«一**\n\n- **二**\n**三»**'),
    ('«a **b** c»', '**«a b c»**'),
  ]);
  check('行内代码', code, [('«a`b»', '`` «a`b» ``'), ('«ab»', '`«ab»`')]);

  check('标题', (v) => toggleHeading(v, 2), [
    ('第一句‖\n第二句', '## 第一句‖\n第二句'),
    ('## 第一句‖', '第一句‖'),
    ('# 第一句‖', '## 第一句‖'),
    ('> 引‖', '> ## 引‖'),
    ('```\n代码‖\n```', '```\n代码‖\n```'),
  ]);
  check('任务', (v) => toggleItems(v, MarkdownItem.task), [
    ('‖', '- [ ] ‖'),
    ('«一\n\n  二»\n三', '- [ ] «一\n\n  - [ ] 二»\n三'),
    ('- [x] 一‖', '一‖'),
    ('- 一‖', '- [ ] 一‖'),
  ]);
  check('编号', (v) => toggleItems(v, MarkdownItem.ordered), [
    ('«一\n二»', '1. «一\n2. 二»'),
  ]);
  check('引用', toggleQuote, [
    ('«一\n\n二»\n三', '> «一\n> \n> 二»\n三'),
    ('> «一\n> \n> 二»', '«一\n\n二»'),
  ]);
  check('代码块', toggleCodeBlock, [
    ('前\n«一\n二»', '前\n```\n«一\n二»\n```'),
    ('前\n```\n一‖\n```\n后', '前\n一‖\n后'),
    ('```\na\n```\n\n```\nb‖\n```', '```\na\n```\n\nb‖\n'),
    ('‖', '```\n‖\n```'),
  ]);
  check('链接', insertLink, [
    ('看«这里»', '看[这里](‖)'),
    ('«https://a.b»', '[‖](https://a.b)'),
    ('‖', '[‖]()'),
  ]);
  check('表格', insertTable, [
    ('前‖\n后', '前\n\n| «列一» | 列二 |\n| --- | --- |\n|  |  |\n\n后'),
  ]);

  check('回车', brokenLine, [
    ('- 一‖', '- 一\n- ‖'),
    ('- 一‖二', '- 一\n- ‖二'),
    ('9. 一‖', '9. 一\n10. ‖'),
    ('  - [x] 一‖', '  - [x] 一\n  - [ ] ‖'),
    ('- 一\n- ‖', '- 一\n‖'),
    ('> 引‖', '> 引\n> ‖'),
    ('> 引\n> ‖', '> 引\n‖'),
    ('> - 一‖', '> - 一\n> - ‖'),
    ('```\n  a‖', '```\n  a\n  ‖'),
    ('# 题‖', '# 题\n‖'),
    ('‖- 一', '\n‖- 一'),
    // 文档用 CRLF 就接着用 CRLF。
    ('- 一\r\n- 二‖', '- 一\r\n- 二\r\n- ‖'),
    (
      '| a | b |\n| - | - |\n| 1‖ | 2 |',
      '| a | b |\n| - | - |\n| 1 | 2 |\n| ‖ |  |',
    ),
    ('| a‖ | b |\n| - | - |', '| a | b |\n| - | - |\n| ‖ |  |'),
    ('| a | b |\n| - | - |\n| ‖ |  |', '| a | b |\n| - | - |\n\n‖'),
  ]);

  group('Tab', () {
    String? tab(String text, {bool back = false}) {
      final next = tabbed(at(text), back: back);
      return next == null ? null : show(next);
    }

    test('列表缩进和退回', () {
      expect(tab('- 一\n- 二‖'), '- 一\n  - 二‖');
      expect(tab('- 一\n  - 二‖', back: true), '- 一\n- 二‖');
      expect(tab('- 一‖', back: true), '- 一‖');
      expect(tab('普通文字‖'), isNull);
    });
    test('表格跳格，最后一格再跳就多一行', () {
      const table = '| 一 | 二 |\n| - | - |\n| 三 | 四 |';
      expect(
        tab(table.replaceFirst('一', '一‖')),
        table.replaceFirst('二', '«二»'),
      );
      expect(
        tab(table.replaceFirst('二', '二‖')),
        table.replaceFirst('三', '«三»'),
      );
      expect(
        tab(table.replaceFirst('三', '三‖'), back: true),
        table.replaceFirst('二', '«二»'),
      );
      expect(tab(table.replaceFirst('四', '四‖')), '$table\n| ‖ |  |');
    });
  });

  test('勾选只动这一行，内容相同的别的任务不变', () {
    const text = '```\n- [ ] 买菜\n```\n- [ ] 买菜\r\n- [ ] 买菜\n- [x] 买菜';
    final outline = MarkdownOutline(text);
    final second = toggleTaskAt(
      const TextEditingValue(text: text),
      outline.starts[4] + 2,
    );
    expect(second.text, '```\n- [ ] 买菜\n```\n- [ ] 买菜\r\n- [x] 买菜\n- [x] 买菜');
    expect(toggleTaskAt(second, outline.starts[4] + 2).text, text);
    // 代码里的不是任务。
    expect(toggleTaskAt(second, 6).text, second.text);
  });

  test('对没写完、认不出的写法做编辑，别处一个字不变', () {
    const rest = '\r\n\r\n<div>\r\n| 半张表\r\n  [没完](\r\n\r\n\r\n~~~\r\n**';
    for (final edit in [
      strong,
      code,
      toggleQuote,
      insertLink,
      (TextEditingValue v) => toggleHeading(v, 1),
      (TextEditingValue v) => toggleItems(v, MarkdownItem.bullet),
      brokenLine,
    ]) {
      final after = edit(at('«一句»$rest'));
      expect(after.text, endsWith(rest));
      expect(after.text, isNot('一句$rest'));
    }
  });

  group('打字', () {
    const typing = MarkdownTyping();
    TextEditingValue type(TextEditingValue old, String text, int caret) =>
        typing.formatEditUpdate(
          old,
          TextEditingValue(
            text: text,
            selection: TextSelection.collapsed(offset: caret),
          ),
        );

    test('输入法送来的换行也接着列表', () {
      final old = at('- 一‖\n尾');
      expect(show(type(old, '- 一\n\n尾', 4)), '- 一\n- ‖\n尾');
    });
    test('组词时原样放行', () {
      const composing = TextEditingValue(
        text: '- 一\n',
        selection: TextSelection.collapsed(offset: 4),
        composing: TextRange(start: 2, end: 4),
      );
      expect(typing.formatEditUpdate(at('- 一‖'), composing), composing);
    });
    test('在内容开头退格，去掉整个标记', () {
      expect(show(type(at('- [ ] ‖一'), '- [ ]一', 5)), '‖一');
      expect(show(type(at('## ‖一'), '##一', 2)), '‖一');
      expect(show(type(at('> > ‖一'), '> >一', 3)), '> ‖一');
      expect(show(type(at('一二‖'), '一', 1)), '一‖');
    });
    test('不留半个换行', () {
      expect(show(type(at('一\r\n‖二'), '一\r二', 2)), '一‖二');
    });
  });

  group('撤销', () {
    var now = DateTime(2026);
    late DocumentHistory history;
    late TextEditingValue value;
    void put(TextEditingValue next) {
      now = now.add(const Duration(milliseconds: 100));
      history.note(value = next);
    }

    void type(String text) {
      for (final char in text.split('')) {
        final caret = value.selection.start;
        put(
          TextEditingValue(
            text: value.text.replaceRange(caret, caret, char),
            selection: TextSelection.collapsed(offset: caret + 1),
          ),
        );
      }
    }

    void undo() => value = history.undo(value) ?? value;
    void redo() => value = history.redo(value) ?? value;

    setUp(() {
      value = at('‖');
      history = DocumentHistory(value, now: () => now);
    });

    test('连着打的字是一步，停顿后另起一步', () {
      type('今天');
      now = now.add(const Duration(seconds: 3));
      type('下雪');
      undo();
      expect(show(value), '今天‖');
      undo();
      expect(show(value), '‖');
      undo();
      expect(show(value), '‖');
      redo();
      redo();
      expect(show(value), '今天下雪‖');
      expect(history.canRedo, isFalse);
    });

    test('格式操作自成一步，选区一起回来', () {
      type('今天下雪');
      put(at('今天«下雪»'));
      put(strong(value));
      expect(value.text, '今天**下雪**');
      undo();
      expect(show(value), '今天«下雪»');
      type('晴');
      expect(history.canRedo, isFalse);
    });

    test('组词中间的字母不进记录，上屏算一步', () {
      type('一');
      now = now.add(const Duration(seconds: 3));
      for (final (i, letters) in ['x', 'xu', 'xue'].indexed) {
        put(
          TextEditingValue(
            text: '一$letters',
            selection: TextSelection.collapsed(offset: 2 + i),
            composing: TextRange(start: 1, end: 2 + i),
          ),
        );
      }
      put(at('一雪‖'));
      undo();
      expect(value.text.contains('x'), isFalse);
      expect(show(value), '一‖');
      redo();
      expect(show(value), '一雪‖');
    });
  });
}
