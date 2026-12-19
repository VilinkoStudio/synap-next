import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/markdown/markdown_blocks.dart';
import 'package:synap_client/design/markdown/markdown_editor.dart';
import 'package:synap_client/design/markdown/markdown_inline_style.dart';
import 'package:synap_client/design/markdown/markdown_view.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/shell/live_terminal.dart';

Widget _wrap(Widget child) => adw.AdwTheme(
  data: buildSynapAdwTheme(Brightness.dark),
  child: MaterialApp(
    theme: buildSynapThemeData(PlatformStyle.linux, Brightness.dark),
    home: Scaffold(body: child),
  ),
);

class _FakeBackend extends Fake implements SynapBackend, DraftWrites {
  final calls = <(String, String, String, Map<String, dynamic>)>[];
  final creates = <(String, Map<String, dynamic>)>[];
  String body = '# 标题\n\n第一段 **粗体** 文字\n\n- [ ] 待办 A\n- [x] 已完成 B';
  bool failWrite = false;

  Map<String, dynamic> get _catalog => {
    'projections': [
      {'name': workspacePages},
      {'name': workspaceAllPages},
      {'name': workspaceContexts},
    ],
    'schemas': [
      {'id': 'std/record@1'},
      {'id': 'synap.workspace/note@1'},
    ],
    'views': const [],
  };

  @override
  Future<Map<String, dynamic>> catalog() async => _catalog;

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'type': 'snapshot',
    'snapshot': 's1',
    'results': {
      for (final k in queries.keys) k: {'rows': const []},
    },
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield await read(queries);
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {
    'id': id,
    'schema': 'synap.workspace/note@1',
    'heads': 1,
    'deleted': false,
    'traits': {
      'std/Titled@1': {'title': '测试笔记'},
      'std/HasText@1': {'body': body},
    },
    'history': const [],
  };

  @override
  Future<Map<String, dynamic>> schemaInfo(String id, {String? draft}) async => {
    'id': id,
    'fields': const {},
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id, {String? draft}) async => {
    'id': id,
    'read': const {},
    'write': const {},
  };

  @override
  Future<Map<String, dynamic>> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    calls.add((id, trait, method, args));
    if (failWrite) throw StateError('模拟写入失败');
    if (trait == 'std/HasText@1' && method == 'set_body') {
      body = args['body'] as String;
    }
    return {'ok': true};
  }

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    creates.add((schema, args));
    return 'new-record-1';
  }
}

class _TestSession extends LiveSessionController {
  _TestSession(this._fakeBackend)
    : super(
        initialNodeUrl: '',
        autoConnect: false,
        initialMode: BackendMode.remoteHttp,
      );

  final _FakeBackend _fakeBackend;

  @override
  SynapBackend get backend => _fakeBackend;

  @override
  Map<String, dynamic> get catalog => _fakeBackend._catalog;

  @override
  Future<void> refreshCatalog() async {}
}

void main() {
  group('markdown_blocks lossless round-trip', () {
    test('preserves diverse blocks, separators, and CRLF', () {
      const sample =
          '\n\n# 标题 1\n'
          '紧跟标题的段落\n'
          '第二行\n\n'
          '> 引用行 1\n'
          '> 引用行 2\n\n'
          '```dart\n'
          '# 不是标题\n'
          '- [ ] 代码里的复选框\n'
          '```\n\n'
          '- [ ] 第一项\n'
          '- [x] 第二项\n\n'
          '| 列 A | 列 B |\n'
          '| --- | ---: |\n'
          '| 1 | 2 |\n\n'
          '---\n\n'
          '结尾段落\n';
      final blocks = splitMarkdownBlocks(sample);
      expect(joinMarkdownBlocks(blocks), sample);
      expect(
        blocks.any((b) => b.kind == MarkdownBlockKind.codeFence),
        isTrue,
      );
      expect(blocks.any((b) => b.kind == MarkdownBlockKind.table), isTrue);
      expect(blocks.any((b) => b.kind == MarkdownBlockKind.list), isTrue);
      expect(
        blocks.any((b) => b.kind == MarkdownBlockKind.blockquote),
        isTrue,
      );
      expect(
        blocks.any((b) => b.kind == MarkdownBlockKind.thematicBreak),
        isTrue,
      );
      expect(countMarkdownTasks(sample), 2);
    });

    test('toggleMarkdownTaskAt flips only requested checkbox outside fences', () {
      const src =
          '```md\n- [ ] fenced\n```\n\n- [ ] first\n- [x] second\n- [ ] third';
      final after0 = toggleMarkdownTaskAt(src, 0);
      expect(after0, contains('- [ ] fenced'));
      expect(after0, contains('- [x] first'));
      expect(after0, contains('- [x] second'));
      final after1 = toggleMarkdownTaskAt(after0, 1);
      expect(after1, contains('- [ ] second'));
      expect(after1, contains('- [ ] third'));
    });

    test('empty string produces single empty paragraph block', () {
      final blocks = splitMarkdownBlocks('');
      expect(blocks.length, 1);
      expect(blocks.first.text, '');
      expect(joinMarkdownBlocks(blocks), '');
    });
  });

  test('MarkdownInlineEditingController preserves exact character length', () {
    const sample = '# 标题\n**粗体** *斜体* `code` ~~删除~~ [链接](https://a.b)\n- [x] 完成';
    final ctrl = MarkdownInlineEditingController(
      text: sample,
      tokens: tokensFor(PlatformStyle.linux, Brightness.dark),
    );
    expect(ctrl.text, sample);
    ctrl.dispose();
  });

  group('SynapMarkdownView', () {
    testWidgets('renders headings, inline styles, code block, table, and tasks', (
      tester,
    ) async {
      int? toggled;
      const md = '''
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
          SingleChildScrollView(
            child: SynapMarkdownView(
              data: md,
              onToggleTask: (i) => toggled = i,
            ),
          ),
        ),
      );
      expect(find.text('大标题'), findsOneWidget);
      expect(find.text('rust'), findsOneWidget);
      expect(find.text('复制'), findsOneWidget);
      expect(find.text('一段引用'), findsOneWidget);
      expect(find.text('fn main() {}'), findsOneWidget);
      expect(find.text('A'), findsOneWidget);
      expect(find.text('<script>alert(1)</script>'), findsOneWidget);

      await tester.tap(find.byIcon(Icons.check_box_outline_blank_rounded));
      expect(toggled, 0);
    });

    testWidgets('compact mode flattens markdown cleanly for card excerpts', (
      tester,
    ) async {
      await tester.pumpWidget(
        _wrap(
          const SynapMarkdownView(
            data: '# 卡片标题\n\n第一行 **加粗** 与 `代码`',
            compact: true,
            maxLines: 2,
          ),
        ),
      );
      final textWidget = tester.widget<Text>(find.byType(Text));
      expect(textWidget.maxLines, 2);
      expect(textWidget.overflow, TextOverflow.ellipsis);
    });
  });

  group('SynapMarkdownEditor', () {
    testWidgets('clicks block to edit, toggles source mode losslessly', (
      tester,
    ) async {
      final ctrl = TextEditingController(text: '# 标题\n\n正文段落');
      addTearDown(ctrl.dispose);

      await tester.pumpWidget(
        _wrap(
          SizedBox(
            height: 400,
            child: SynapMarkdownEditor(controller: ctrl, expand: true),
          ),
        ),
      );

      // 非聚焦块以渲染态展示。
      expect(find.byType(SynapMarkdownView), findsNWidgets(2));
      expect(find.byType(TextField), findsNothing);

      // 点击第二块原位展开编辑。
      await tester.tap(find.text('正文段落'));
      await tester.pumpAndSettle();
      expect(find.byType(TextField), findsOneWidget);

      await tester.enterText(find.byType(TextField), '修改后的正文');
      await tester.pump();
      expect(ctrl.text, '# 标题\n\n修改后的正文');

      // 切换到源码模式，内容无损保留。
      await tester.tap(find.text('源码'));
      await tester.pumpAndSettle();
      final sourceField = tester.widget<TextField>(find.byType(TextField));
      expect(sourceField.controller!.text, '# 标题\n\n修改后的正文');

      // 再切回所见即所得预览。
      await tester.tap(find.text('预览'));
      await tester.pumpAndSettle();
      expect(find.byType(SynapMarkdownView), findsNWidgets(2));
    });

    testWidgets('toggling task checkbox in non-active block updates source', (
      tester,
    ) async {
      final ctrl = TextEditingController(text: '- [ ] 写测试');
      addTearDown(ctrl.dispose);

      await tester.pumpWidget(
        _wrap(SynapMarkdownEditor(controller: ctrl, expand: false)),
      );
      await tester.tap(find.byIcon(Icons.check_box_outline_blank_rounded));
      await tester.pump();
      expect(ctrl.text, '- [x] 写测试');
    });

    testWidgets('Ctrl+Enter invokes onSubmit', (tester) async {
      final ctrl = TextEditingController(text: '内容');
      addTearDown(ctrl.dispose);
      var submitted = false;

      await tester.pumpWidget(
        _wrap(
          SynapMarkdownEditor(
            controller: ctrl,
            autofocus: true,
            onSubmit: () => submitted = true,
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pump();
      expect(submitted, isTrue);
    });
  });

  group('LiveEntityPageView inline body editor', () {
    testWidgets('edits inline without dialog, preserves input on error, saves', (
      tester,
    ) async {
      final backend = _FakeBackend();
      await tester.pumpWidget(
        _wrap(
          LiveEntityPageView(
            backend: backend,
            entityId: 'note-1',
            catalog: backend._catalog,
            onOpenEntity: (_) {},
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.byType(SynapMarkdownView), findsOneWidget);
      expect(find.text('编辑正文'), findsOneWidget);

      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();

      // 确认没有弹出旧的 AlertDialog。
      expect(find.byType(AlertDialog), findsNothing);
      expect(find.byType(SynapMarkdownEditor), findsOneWidget);

      // 切到源码模式方便直接输入并测试失败保留。
      await tester.tap(find.text('源码'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '# 新标题\n\n新正文');
      await tester.pump();

      backend.failWrite = true;
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(find.textContaining('写入失败'), findsOneWidget);
      expect(find.byType(SynapMarkdownEditor), findsOneWidget);

      // 恢复成功后正常保存并退回阅读态。
      backend.failWrite = false;
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(backend.calls.last.$2, 'std/HasText@1');
      expect(backend.calls.last.$3, 'set_body');
      expect(backend.calls.last.$4['body'], '# 新标题\n\n新正文');
      expect(find.byType(SynapMarkdownEditor), findsNothing);
      expect(find.text('新标题'), findsOneWidget);
    });
  });

  group('LiveSceneTerminal expandable composer', () {
    testWidgets('expands, preserves draft on collapse, and submits markdown', (
      tester,
    ) async {
      final backend = _FakeBackend();
      final session = _TestSession(backend);
      addTearDown(session.dispose);
      final ai = AiController();
      addTearDown(ai.dispose);

      await tester.pumpWidget(
        _wrap(
          LiveSceneTerminal(
            session: session,
            viewport: session.workspace.viewport,
            ai: ai,
            stage: const Center(child: Text('stage')),
            onSettings: () {},
          ),
        ),
      );
      await tester.pumpAndSettle();

      // 在单行输入框里先写一点内容。
      await tester.enterText(find.byType(TextField), '半句话');
      await tester.pump();

      // 点击「展开写作」打开大编辑器，草稿自动带入。
      await tester.tap(find.byTooltip('展开写作'));
      await tester.pumpAndSettle();
      expect(find.byType(SynapMarkdownEditor), findsOneWidget);
      expect(find.text('收起'), findsOneWidget);

      // 切到源码编辑并追加长文。
      await tester.tap(find.text('源码'));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byType(TextField),
        '# 长随手记\n\n第一段内容\n\n- [ ] 待办',
      );
      await tester.pump();

      // 收起后草稿保留在单行输入框中。
      await tester.tap(find.text('收起'));
      await tester.pumpAndSettle();
      expect(find.byType(SynapMarkdownEditor), findsNothing);
      final compactField = tester.widget<TextField>(find.byType(TextField));
      expect(compactField.controller!.text, '# 长随手记\n\n第一段内容\n\n- [ ] 待办');

      // 再次展开并直接点击「记下」。
      await tester.tap(find.byTooltip('展开写作'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('记下'));
      await tester.pumpAndSettle();

      expect(backend.creates.length, 1);
      expect(backend.creates.single.$1, 'std/record@1');
      expect(
        backend.creates.single.$2['body'],
        '# 长随手记\n\n第一段内容\n\n- [ ] 待办',
      );
      expect(find.byType(SynapMarkdownEditor), findsNothing);
    });
  });
}
