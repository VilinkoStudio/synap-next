import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/design/markdown/markdown_controller.dart';
import 'package:synap_client/design/markdown/markdown_editor.dart';
import 'package:synap_client/design/markdown/markdown_view.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';

Widget _wrap(Widget child) => adw.AdwTheme(
  data: buildSynapAdwTheme(Brightness.dark),
  child: MaterialApp(
    theme: buildSynapThemeData(PlatformStyle.linux, Brightness.dark),
    home: Scaffold(body: child),
  ),
);

/// 编辑器里实际排出来的一段文字：看不见的标记字号趋近于零。
String _visible(WidgetTester tester) {
  final shown = StringBuffer();
  final editable = tester.allRenderObjects.whereType<RenderEditable>().first;
  editable.text!.visitChildren((span) {
    if (span is TextSpan && (span.style?.fontSize ?? 14) > 1) {
      shown.write(span.text ?? '');
    }
    return true;
  });
  return shown.toString();
}

Future<MarkdownController> _editor(
  WidgetTester tester,
  String text, {
  VoidCallback? onSubmit,
  VoidCallback? onCancel,
}) async {
  final controller = MarkdownController()..open(text);
  await tester.pumpWidget(
    _wrap(
      SizedBox(
        height: 500,
        child: SynapMarkdownEditor(
          controller: controller,
          expand: true,
          autofocus: true,
          onSubmit: onSubmit,
          onCancel: onCancel,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return controller;
}

Future<void> _keys(
  WidgetTester tester,
  LogicalKeyboardKey key, {
  bool control = false,
  bool shift = false,
}) async {
  if (control) await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  if (shift) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyEvent(key);
  if (shift) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  if (control) await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pump();
}

void main() {
  group('阅读', () {
    testWidgets('标题、行内格式、代码、表格、任务都排出来，HTML 只当文字', (tester) async {
      const source = '''
# 大标题

这是 **粗体** 和 `inline` 以及 [官网](https://example.com)

> 一段引用

```rust
fn main() {}
```

- [ ] 待办项
- [x] 已完项

| A | B |
| --- | --- |
| 1 | 2 |

<script>alert(1)</script>
''';
      await tester.pumpWidget(
        _wrap(
          const SingleChildScrollView(child: SynapMarkdownView(data: source)),
        ),
      );
      expect(find.text('大标题'), findsOneWidget);
      expect(find.text('rust'), findsOneWidget);
      expect(find.text('一段引用'), findsOneWidget);
      expect(find.text('fn main() {}'), findsOneWidget);
      expect(find.text('A'), findsOneWidget);
      expect(find.text('<script>alert(1)</script>'), findsOneWidget);
      // 读的时候勾选框不能点：那是正文的一部分，要改就进编辑。
      await tester.tap(find.byIcon(Icons.check_box_outline_blank_rounded));
      expect(tester.takeException(), isNull);
    });

    testWidgets('没写完的围栏和链接定义不影响旁边那一篇', (tester) async {
      await tester.pumpWidget(
        _wrap(
          const Column(
            children: [
              SynapMarkdownView(data: '[说明][a]\n\n[a]: https://a.example'),
              SynapMarkdownView(data: '```\n没写完的代码'),
              SynapMarkdownView(data: '# 下一篇\n\n[说明][a]'),
            ],
          ),
        ),
      );
      expect(find.text('下一篇'), findsOneWidget);
      expect(find.text('[说明][a]'), findsOneWidget, reason: '别篇的定义不算数');
      expect(find.text('没写完的代码'), findsOneWidget);
    });

    testWidgets('摘要压成几行', (tester) async {
      await tester.pumpWidget(
        _wrap(
          const SynapMarkdownView(
            data: '# 卡片标题\n\n第一行 **加粗** 与 `代码`',
            compact: true,
            maxLines: 2,
          ),
        ),
      );
      final text = tester.widget<Text>(find.byType(Text));
      expect(text.maxLines, 2);
      expect(text.overflow, TextOverflow.ellipsis);
    });
  });

  group('编辑', () {
    testWidgets('标记平时藏起来，光标到了才露出来，原文一个字不变', (tester) async {
      const source = '# 标题\n\n今天**下雪**了，见[官网](https://a.b)';
      final controller = await _editor(tester, source);
      controller.selection = const TextSelection.collapsed(offset: 6);
      await tester.pump();
      expect(_visible(tester), isNot(contains('#')));
      expect(_visible(tester), isNot(contains('**')));
      expect(_visible(tester), isNot(contains('https')));
      controller.selection = TextSelection.collapsed(
        offset: source.indexOf('下雪') + 1,
      );
      await tester.pump();
      expect(_visible(tester), contains('**下雪**'));
      expect(_visible(tester), isNot(contains('https')));
      controller.selection = const TextSelection.collapsed(offset: 0);
      await tester.pump();
      expect(_visible(tester), contains('# '));
      expect(controller.text, source);
    });

    testWidgets('一篇只有一个输入框，选区可以跨过标题、列表和表格', (tester) async {
      const source = '# 标题\n\n- 一\n- 二\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\n尾';
      final controller = await _editor(tester, source);
      expect(find.byType(EditableText), findsOneWidget);
      await _keys(tester, LogicalKeyboardKey.keyA, control: true);
      expect(controller.selection.textInside(controller.text), source);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async =>
            call.method == 'Clipboard.getData' ? {'text': '贴进来\n两行'} : null,
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );
      await _keys(tester, LogicalKeyboardKey.keyV, control: true);
      await tester.pump();
      expect(controller.text, '贴进来\n两行');
      await _keys(tester, LogicalKeyboardKey.keyZ, control: true);
      expect(controller.text, source);
      await _keys(tester, LogicalKeyboardKey.keyZ, control: true, shift: true);
      expect(controller.text, '贴进来\n两行');
    });

    testWidgets('切到源码再切回来，字、光标、选区和撤销都接着用', (tester) async {
      final controller = await _editor(tester, '今天**下雪**了');
      await tester.enterText(find.byType(TextField), '今天**下雪**了，很大');
      controller.selection = const TextSelection(
        baseOffset: 2,
        extentOffset: 8,
      );
      final field = tester.state(find.byType(EditableText));
      await tester.tap(find.text('源码'));
      await tester.pumpAndSettle();
      expect(
        controller.selection,
        const TextSelection(baseOffset: 2, extentOffset: 8),
      );
      expect(tester.state(find.byType(EditableText)), same(field));
      expect(_visible(tester), contains('今天**下雪**了，很大'));
      await tester.tap(find.text('排版'));
      await tester.pumpAndSettle();
      expect(controller.text, '今天**下雪**了，很大');
      expect(
        controller.selection,
        const TextSelection(baseOffset: 2, extentOffset: 8),
      );
      expect(FocusManager.instance.primaryFocus?.hasFocus, isTrue);
      await _keys(tester, LogicalKeyboardKey.keyZ, control: true);
      expect(controller.text, '今天**下雪**了');
    });

    testWidgets('组词时不动标记、不记撤销、不吃回车', (tester) async {
      var submitted = 0;
      final controller = await _editor(
        tester,
        '今天',
        onSubmit: () => submitted++,
      );
      await tester.showKeyboard(find.byType(TextField));
      for (final text in ['n', 'ni', 'nih']) {
        tester.testTextInput.updateEditingValue(
          TextEditingValue(
            text: '今天$text',
            selection: TextSelection.collapsed(offset: 2 + text.length),
            composing: TextRange(start: 2, end: 2 + text.length),
          ),
        );
        await tester.pump();
      }
      expect(controller.value.composing, const TextRange(start: 2, end: 5));
      await _keys(tester, LogicalKeyboardKey.enter, control: true);
      expect(submitted, 0);
      expect(controller.text, '今天nih');
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '今天你好',
          selection: TextSelection.collapsed(offset: 4),
        ),
      );
      await tester.pump();
      controller.undo();
      expect(controller.text, '今天', reason: '一次组词是一步，不退回到拼音');
      await _keys(tester, LogicalKeyboardKey.enter, control: true);
      expect(submitted, 1);
    });

    testWidgets('点勾选框改原文，不挪光标，可以撤销', (tester) async {
      const source = '写在前面\n\n- [ ] 买牛奶\n- [x] 扫雪';
      final controller = await _editor(tester, source);
      controller.selection = const TextSelection.collapsed(offset: 2);
      await tester.pump();
      final editable = tester.allRenderObjects
          .whereType<RenderEditable>()
          .first;
      final at = source.indexOf('[ ]');
      final box = editable
          .getBoxesForSelection(
            TextSelection(baseOffset: at, extentOffset: at + 1),
          )
          .first
          .toRect();
      await tester.tapAt(editable.localToGlobal(box.center));
      await tester.pump(const Duration(milliseconds: 400));
      expect(controller.text, '写在前面\n\n- [x] 买牛奶\n- [x] 扫雪');
      expect(controller.selection, const TextSelection.collapsed(offset: 2));
      controller.undo();
      expect(controller.text, source);
    });

    testWidgets('不认识 Markdown 也能用：选中以后出现加粗', (tester) async {
      final controller = await _editor(tester, '今天下雪了');
      expect(find.byTooltip('加粗'), findsNothing);
      controller.selection = const TextSelection(
        baseOffset: 2,
        extentOffset: 4,
      );
      await tester.pump();
      await tester.tap(find.byTooltip('加粗'));
      await tester.pump();
      expect(controller.text, '今天**下雪**了');
      await _keys(tester, LogicalKeyboardKey.keyB, control: true);
      expect(controller.text, '今天下雪了');
    });

    testWidgets('回车是换行，接着列表往下写；Ctrl+Enter 才是保存，Esc 收起', (tester) async {
      var submitted = 0, closed = 0;
      final controller = await _editor(
        tester,
        '- 一',
        onSubmit: () => submitted++,
        onCancel: () => closed++,
      );
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '- 一\n',
          selection: TextSelection.collapsed(offset: 4),
        ),
      );
      await tester.pump();
      expect(controller.text, '- 一\n- ');
      expect(submitted, 0);
      await _keys(tester, LogicalKeyboardKey.enter, control: true);
      expect(submitted, 1);
      await _keys(tester, LogicalKeyboardKey.escape);
      expect(closed, 1);
    });

    testWidgets('写长文时每一下只有编辑器自己重排', (tester) async {
      final source = [
        for (var i = 0; i < 300; i++) '第 $i 段，**重点**和一些普通的话，写得长一点。',
      ].join('\n\n');
      var around = 0;
      final controller = MarkdownController()..open(source);
      await tester.pumpWidget(
        _wrap(
          Builder(
            builder: (context) {
              around++;
              return SizedBox(
                height: 500,
                child: SynapMarkdownEditor(
                  controller: controller,
                  expand: true,
                ),
              );
            },
          ),
        ),
      );
      final before = controller.outline.lines;
      for (var i = 0; i < 20; i++) {
        controller.value = controller.value.replaced(
          const TextRange.collapsed(10),
          '字',
        );
        await tester.pump();
      }
      expect(around, 1);
      final after = controller.outline.lines;
      final kept = [
        for (var i = 0; i < after.length; i++)
          if (identical(after[i], before[i])) i,
      ];
      expect(kept.length, after.length - 1, reason: '只重新解析改过的那一行');
      expect(tester.takeException(), isNull);
    });
  });
}
