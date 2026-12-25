import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:markdown/markdown.dart' as md;
import 'package:synap_client/design/markdown/markdown_syntax.dart';

/// 阅读侧的判断：这段文字里每个可见字符带哪些格式。
String _readInline(String source) {
  final document = md.Document(
    extensionSet: md.ExtensionSet.gitHubFlavored,
    encodeHtml: false,
  );
  final out = StringBuffer();
  void walk(md.Node node, Set<String> on) {
    if (node is md.Element) {
      final tag = switch (node.tag) {
        'strong' || 'em' || 'del' || 'code' || 'a' => node.tag,
        _ => null,
      };
      for (final child in node.children ?? const <md.Node>[]) {
        walk(child, {...on, ?tag});
      }
      return;
    }
    final style = (on.toList()..sort()).join('+');
    for (final char in node.textContent.split('')) {
      out.write('$char<$style>');
    }
  }

  for (final node in document.parseInline(source)) {
    walk(node, const {});
  }
  return out.toString();
}

/// 编辑侧对同一段文字的判断：去掉标记，剩下的字符带哪些格式。
String _editInline(String source) {
  final marks = inlineMarks(source);
  final out = StringBuffer();
  for (var i = 0; i < source.length; i++) {
    if (marks.any(
      (m) => (i >= m.start && i < m.open) || (i >= m.close && i < m.end),
    )) {
      continue;
    }
    final style = {
      for (final m in marks)
        if (i >= m.open && i < m.close)
          ...switch (m.kind) {
            MarkdownMarkKind.strong => ['strong'],
            MarkdownMarkKind.emphasis => ['em'],
            MarkdownMarkKind.strike => ['del'],
            MarkdownMarkKind.code => ['code'],
            MarkdownMarkKind.link => ['a'],
            _ => const <String>[],
          },
    }.toList()..sort();
    out.write('${source[i]}<${style.join('+')}>');
  }
  return out.toString();
}

/// 阅读侧看到的块，按顺序。
List<String> _readBlocks(String source) {
  final nodes = md.Document(
    extensionSet: md.ExtensionSet.gitHubFlavored,
    encodeHtml: false,
  ).parseLines(source.split('\n'));
  final found = <String>[];
  void walk(md.Node node) {
    if (node is! md.Element) return;
    switch (node.tag) {
      case 'h1' || 'h2' || 'h3' || 'h4' || 'h5' || 'h6':
        found.add(node.tag);
      case 'pre':
        found.add('code');
        return;
      case 'hr':
        found.add('rule');
      case 'table':
        found.add('table');
        return;
      case 'li':
        final first = node.children?.firstOrNull;
        found.add(
          first is md.Element && first.tag == 'input'
              ? 'task:${first.attributes.containsKey('checked')}'
              : 'item',
        );
    }
    node.children?.forEach(walk);
  }

  nodes.forEach(walk);
  return found;
}

List<String> _editBlocks(String source) {
  final found = <String>[];
  var open = false;
  for (final line in MarkdownOutline(source).lines) {
    switch (line.kind) {
      case MarkdownLineKind.heading:
        found.add('h${line.level}');
      case MarkdownLineKind.fence:
        if (!open) found.add('code');
        open = !open;
      case MarkdownLineKind.rule:
        found.add('rule');
      case MarkdownLineKind.tableHead:
        found.add('table');
      case MarkdownLineKind.task:
        found.add('task:${line.done}');
      case MarkdownLineKind.bullet || MarkdownLineKind.ordered:
        found.add('item');
      default:
    }
  }
  return found;
}

void main() {
  group('编辑与阅读对同一份原文的判断一致', () {
    for (final (name, source) in [
      ('标题', '# 一\n正文\n## 二\n#不是标题\n###### 六\n####### 七个不是'),
      ('围栏里什么都不是', '```md\n# 不是\n- [ ] 不是\n```\n- [x] 是'),
      ('波浪围栏和更长的收尾', '~~~\n```\n~~~\n后文\n\n````\n```\n`````\n# 是'),
      ('没写完的围栏', '前文\n\n```dart\n- [ ] 还在代码里\n# 也是'),
      ('重复的任务', '- [ ] 买菜\n- [ ] 买菜\n- [x] 买菜\n\n1. [ ] 编号的'),
      ('嵌套列表', '- 一\n  - 二\n    - [ ] 三\n- 四'),
      ('列表里的代码', '- 一\n\n  ```\n  - 不是\n  ```\n- 二'),
      ('引用里的列表和代码', '> # 引\n> - [ ] 事\n>\n> ```\n> # 不是\n> ```\n\n# 外'),
      ('引用断开围栏就结束', '> ```\n> # 不是\n\n# 是'),
      ('分隔线', '上\n\n---\n\n***\n\n下'),
      ('表格', '| a | b |\n| --- | :-: |\n| 1 | 2 |\n\n后文 | 不是表'),
      ('列数不对不是表格', '| a | b |\n| --- |\n| 1 | 2 |'),
      ('没有前后竖线的表格', 'a | b\n--- | ---\n1 | 2'),
      ('不完整的写法', '- [ ]\n- []x\n-\n**没写完\n[没写完](http'),
    ]) {
      test(name, () => expect(_editBlocks(source), _readBlocks(source)));
    }

    for (final source in [
      '**粗** *斜* ***都有*** ~~删~~ `码` 普通',
      '**他说：“好。”**然后',
      '这是**重点**内容',
      '**重点：**后面',
      'snake_case_name 和 _斜_ 和 __粗__',
      '`a ** b` ** 没配上',
      '``带 ` 的码``',
      r'\*不是斜体\* \`不是码\`',
      '[链接](https://a.b/c_(d)) 后',
      '[*斜的*链接](<https://a.b> "题") 后',
      '[没有目标] 和 [断了](http://a b c)',
      '*外 [链*接](https://a.b)',
      '*外 [链*接](https://a.b) 完*',
      '[外 [内](a) 外](b)',
      '[a [b] c](https://a.b)',
      '[`]`](https://a.b)',
      '2 * 3 * 4 和 a*b*c',
      '**外 *内* 外**',
      '*外 **内** 外*',
      '**没写完 *也没有',
      '~~一~~二~~三~~',
    ]) {
      test(source, () => expect(_editInline(source), _readInline(source)));
    }

    test('随机拼接的行内写法', () {
      // 链接和尖括号另有用例；这里专压强调、删除线、代码和转义的配对。
      const pieces = ['*', '**', '_', '__', '`', r'\', ' ', '字', 'a', '，', '.'];
      final random = Random(20261225);
      final different = <String>[];
      for (var round = 0; round < 6000; round++) {
        final source = [
          '起',
          for (var i = 0; i < 2 + random.nextInt(9); i++)
            pieces[random.nextInt(pieces.length)],
          '止',
        ].join();
        if (_editInline(source) != _readInline(source)) different.add(source);
      }
      expect(different, isEmpty);
    });
  });

  group('大纲', () {
    const source =
        '# 标题\r\n\r\n正文 **粗**\r\n\n```dart\nfinal a = 1;\n```\n- [ ] 事\n> 引用\n\n| a | b |\n|---|---|\n| 1 | 2 |\n';

    test('行和位置拼回去就是原文', () {
      final outline = MarkdownOutline(source);
      for (final (i, line) in outline.lines.indexed) {
        expect(
          source.substring(
            outline.starts[i],
            outline.starts[i] + line.text.length,
          ),
          line.text,
        );
        expect(outline.lineAt(outline.starts[i]), i);
      }
      expect(outline.lines.last.text, isEmpty);
    });

    test('增量结果和从头解析相同', () {
      final random = Random(7);
      const inserts = [
        '字',
        '\n',
        '```\n',
        '- [ ] ',
        '# ',
        '| a | b |\n|-|-|\n',
        '> ',
        '\r\n',
        '',
      ];
      var text = source;
      var outline = MarkdownOutline(text);
      for (var round = 0; round < 1500; round++) {
        final at = random.nextInt(text.length + 1);
        final end = min(text.length, at + random.nextInt(6));
        text = text.replaceRange(
          at,
          end,
          inserts[random.nextInt(inserts.length)],
        );
        if (text.length > 600) text = source;
        outline = outline.update(text);
        final fresh = MarkdownOutline(text);
        String shape(MarkdownOutline o) => [
          for (final (i, l) in o.lines.indexed)
            '${o.starts[i]}:${l.kind.name}:${l.quote}:${l.content}:${l.box}:${l.text}',
        ].join('\n');
        expect(shape(outline), shape(fresh), reason: text);
      }
    });

    test('改一行只重看这一行', () {
      final before = MarkdownOutline(source);
      final after = before.update(source.replaceFirst('正文', '正文啊'));
      final kept = after.lines.where(before.lines.contains).length;
      expect(kept, before.lines.length - 1);
    });
  });

  test('表格的格式不跨格', () {
    final row = MarkdownOutline(
      '| a | b |\n|---|---|\n| **一 | 二** \\| `三` |',
    ).lines.last;
    expect(row.kind, MarkdownLineKind.tableRow);
    expect(tableCells(row.text), hasLength(2));
    expect(row.marks.map((m) => m.kind), [
      MarkdownMarkKind.escape,
      MarkdownMarkKind.code,
    ]);
  });

  test('链接目标', () {
    const text = '见 [图](<https://a.b/c d> "题") 和 [x](https://e.f)';
    final links = inlineMarks(text);
    expect(
      [for (final link in links) markdownTarget(text, link)],
      ['https://a.b/c d', 'https://e.f'],
    );
  });
}
