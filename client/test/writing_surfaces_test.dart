import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/markdown/markdown_editor.dart';
import 'package:synap_client/design/markdown/markdown_view.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/shell/live_terminal.dart';
import 'package:synap_client/writing/writing.dart';

import 'support/writing_host.dart';

class _Session extends LiveSessionController {
  _Session(this.vault)
    : super(
        initialNodeUrl: 'http://fake',
        initialMode: BackendMode.remoteHttp,
        autoConnect: false,
      );
  WritingVault vault;
  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) => vault;
}

Future<void> _show(WidgetTester tester, Widget child, {Size? size}) async {
  tester.view.physicalSize = size ?? const Size(1200, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    adw.AdwTheme(
      data: buildSynapAdwTheme(Brightness.light),
      child: MaterialApp(
        theme: buildSynapThemeData(PlatformStyle.linux, Brightness.light),
        home: Scaffold(body: child),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

Future<_Session> _terminal(
  WidgetTester tester,
  WritingVault vault, {
  Size? size,
}) async {
  final session = _Session(vault);
  addTearDown(session.dispose);
  await session.connect();
  final ai = AiController();
  addTearDown(ai.dispose);
  await _show(
    tester,
    LiveSceneTerminal(
      key: ObjectKey(session),
      session: session,
      viewport: session.workspace.viewport,
      ai: ai,
      onSettings: () {},
    ),
    size: size,
  );
  return session;
}

TextEditingController _field(WidgetTester tester) =>
    tester.widget<TextField>(find.byType(TextField).last).controller!;

Future<void> _undo(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyZ);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pump();
}

const _soon = Duration(seconds: 1);

void main() {
  for (final size in const [Size(1200, 900), Size(390, 844)]) {
    testWidgets('${size.width.toInt()} 宽：短记、展开、专注是同一篇，存一次', (tester) async {
      final vault = WritingVault();
      await _terminal(tester, vault, size: size);
      await tester.enterText(find.byType(TextField), '今天下雪了');
      _field(tester).selection = const TextSelection.collapsed(offset: 2);
      await tester.pump(_soon);
      expect(find.text('草稿已保存'), findsOneWidget);
      expect(vault.created, isEmpty);

      await tester.tap(find.byTooltip('展开写作'));
      await tester.pumpAndSettle();
      expect(find.byType(SynapMarkdownEditor), findsOneWidget);
      expect(_field(tester).text, '今天下雪了');
      expect(_field(tester).selection.baseOffset, 2, reason: '光标还在刚才的位置');
      await tester.enterText(find.byType(TextField), '今天下雪了\n\n- 扫雪\n- 煮茶');
      await tester.pump();
      expect(vault.created, isEmpty, reason: '写作区里换行不是发布');

      await tester.tap(find.byTooltip('专注全屏'));
      await tester.pumpAndSettle();
      expect(_field(tester).text, '今天下雪了\n\n- 扫雪\n- 煮茶');
      await tester.enterText(find.byType(TextField).last, '今天下雪了\n\n- 扫雪');
      await tester.tap(find.byTooltip('收起').last);
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('收起'));
      await tester.pumpAndSettle();
      expect(find.byType(SynapMarkdownEditor), findsNothing);
      expect(_field(tester).text, '今天下雪了\n\n- 扫雪');
      await _undo(tester);
      expect(
        _field(tester).text,
        isNot('今天下雪了\n\n- 扫雪'),
        reason: '收起以后，展开时打的字照样退得回去',
      );

      await tester.tap(find.byTooltip('展开写作'));
      await tester.pumpAndSettle();
      final last = _field(tester).text;
      await tester.tap(find.text('记下'));
      await tester.pumpAndSettle();
      expect(vault.bodies.values, [last]);
      expect(vault.created, hasLength(1));
      expect(vault.drafts, isEmpty);
      expect(find.byType(SynapMarkdownEditor), findsNothing);
      expect(_field(tester).text, isEmpty);
      expect(find.textContaining('已记入'), findsOneWidget);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('重开以后原处就是没写完的那篇，回车照样是记下', (tester) async {
    final vault = WritingVault();
    await _terminal(tester, vault);
    await tester.enterText(find.byType(TextField), '写了一半');
    await tester.pump(_soon);

    final next = vault.reopen();
    await _terminal(tester, next);
    expect(_field(tester).text, '写了一半');
    expect(find.text('草稿已保存'), findsOneWidget);
    await tester.tap(find.byType(TextField));
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(next.bodies.values, ['写了一半']);
    expect(next.drafts, isEmpty);
  });

  testWidgets('切库前未落盘就留在原库，恢复连接后切库也不串稿', (tester) async {
    final first = WritingVault();
    final session = await _terminal(tester, first);
    await tester.enterText(find.byType(TextField), '只在第一本');
    first.failure = StateError('离线');
    final second = WritingVault();
    session.vault = second;
    Future<void> switchToSecond() => session.switchMode(
      BackendMode.remoteHttp,
      nodeUrl: 'http://another.test',
    );
    await expectLater(switchToSecond(), throwsStateError);
    await tester.pump();
    expect(session.backend, same(first));
    expect(_field(tester).text, '只在第一本');
    first.failure = null;
    await switchToSecond();
    await tester.pumpAndSettle();
    expect(first.drafts.values.single['body'], '只在第一本');
    expect(session.backend, same(second));
    expect(_field(tester).text, isEmpty);
    expect(second.drafts, isEmpty);
  });

  testWidgets('命令不是正文，不存成草稿', (tester) async {
    final vault = WritingVault();
    final session = await _terminal(tester, vault);
    await tester.enterText(find.byType(TextField), '/ask 昨天写了什么');
    await tester.pump(const Duration(seconds: 5));
    expect(vault.ops('put'), isEmpty);
    expect(session.writings!.unfinished, isEmpty);
  });

  testWidgets('没写完的别处那份能找到、接着写，也能放弃', (tester) async {
    final vault = WritingVault();
    final before = WritingShelf();
    await before.connect(vault);
    before
            .begin(
              const NewRecord(
                place: 'previous:old',
                attributes: {
                  'previous': {r'$ref': 'old'},
                },
              ),
            )
            .text
            .text =
        '# 接着昨天的\n\n想到一半';
    await tester.pump(_soon);

    final session = await _terminal(tester, vault.reopen());
    expect(_field(tester).text, isEmpty);
    await tester.tap(find.text('还有 1 份没写完'));
    await tester.pumpAndSettle();
    expect(find.text('接着昨天的'), findsOneWidget);
    await tester.tap(find.text('接着昨天的'));
    await tester.pumpAndSettle();
    expect(_field(tester).text, '# 接着昨天的\n\n想到一半');
    await tester.tap(find.text('放弃'));
    await tester.pumpAndSettle();
    expect(find.text('放弃这份草稿？'), findsOneWidget);
    await tester.tap(find.widgetWithText(FilledButton, '放弃'));
    await tester.pumpAndSettle();
    expect(session.vault.drafts, isEmpty);
    expect(find.byType(SynapMarkdownEditor), findsNothing);
    expect(find.textContaining('没写完'), findsNothing);
  });

  group('详情里改正文', () {
    Widget page(WritingVault vault, {Map<String, dynamic>? catalog}) =>
        LiveEntityPageView(
          backend: vault,
          entityId: 'old',
          catalog: catalog ?? const {},
          onOpenEntity: (_) {},
        );

    testWidgets('改到一半离开，回来看到的是原文，选继续才接着改', (tester) async {
      final vault = WritingVault()..bodies['old'] = '# 原文';
      await _show(tester, page(vault));
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '# 原文\n\n补一段');
      await tester.pump(_soon);
      expect(find.text('草稿已保存'), findsOneWidget);
      await _show(tester, const SizedBox.shrink());

      final next = vault.reopen();
      await _show(tester, page(next));
      expect(find.text('原文'), findsOneWidget);
      expect(find.text('正文改到一半，还没保存'), findsOneWidget);
      await tester.tap(find.text('继续'));
      await tester.pumpAndSettle();
      expect(_field(tester).text, '# 原文\n\n补一段');
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(next.bodies, {'old': '# 原文\n\n补一段'});
      expect(next.created, isEmpty);
      expect(find.text('正文已更新'), findsOneWidget);
      expect(find.byType(SynapMarkdownEditor), findsNothing);
      expect(find.text('补一段'), findsOneWidget);
    });

    testWidgets('原文在别处改了：不覆盖，看过再决定', (tester) async {
      final vault = WritingVault()..bodies['old'] = '原文';
      await _show(tester, page(vault));
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '我写的');
      await tester.pump();
      vault.bodies['old'] = '**同步**来的';
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(find.textContaining('原文在别处改过了'), findsOneWidget);
      expect(vault.bodies['old'], '**同步**来的');
      expect(find.text('用我写的覆盖'), findsNothing);
      await tester.tap(find.text('对照现在的原文'));
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('同步来的'),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text('先不保存'));
      await tester.pumpAndSettle();
      expect(vault.bodies['old'], '**同步**来的');
      expect(_field(tester).text, '我写的');
      vault.bodies.remove('old');
      await tester.tap(find.text('对照现在的原文'));
      await tester.pumpAndSettle();
      expect(find.text('用我写的覆盖'), findsNothing);
      await tester.tap(find.text('先不保存'));
      await tester.pumpAndSettle();
      vault.bodies['old'] = '又改过一次';
      await tester.tap(find.text('对照现在的原文'));
      await tester.pumpAndSettle();
      expect(find.text('又改过一次'), findsOneWidget);
      await tester.tap(find.text('用我写的覆盖'));
      await tester.pumpAndSettle();
      expect(vault.bodies['old'], '我写的');
      expect(find.byType(SynapMarkdownEditor), findsNothing);
    });

    testWidgets('目录刷新不拆掉正在写的编辑器', (tester) async {
      final vault = WritingVault()..bodies['old'] = '原文';
      await _show(tester, page(vault));
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '写到一半');
      final field = tester.state(find.byType(EditableText));
      await _show(tester, page(vault, catalog: {'views': const []}));
      expect(tester.state(find.byType(EditableText)), same(field));
      expect(_field(tester).text, '写到一半');
      await tester.pump(_soon);
    });

    testWidgets('原来那条删了，另存成新的一条', (tester) async {
      final vault = WritingVault()..bodies['old'] = '原文';
      final opened = <String>[];
      await _show(
        tester,
        LiveEntityPageView(
          backend: vault,
          entityId: 'old',
          onOpenEntity: opened.add,
        ),
      );
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '我写的');
      await tester.pump();
      vault.bodies.remove('old');
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('另存为新记录'));
      await tester.pumpAndSettle();
      expect(vault.bodies, {'record-1': '我写的'});
      await tester.tap(find.text('查看'));
      expect(opened, ['record-1']);
    });
  });

  testWidgets('保存后读到的和写的是同一篇', (tester) async {
    final vault = WritingVault()..bodies['old'] = '1\n\n2';
    await _show(
      tester,
      LiveEntityPageView(backend: vault, entityId: 'old', onOpenEntity: (_) {}),
    );
    expect(
      tester.widget<SynapMarkdownView>(find.byType(SynapMarkdownView)).data,
      '1\n\n2',
    );
  });
}
