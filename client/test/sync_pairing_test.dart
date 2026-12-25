import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/shell/settings_panes/sync_pane.dart';

import 'sync_fakes.dart';

Finder _key(String key) => find.byKey(ValueKey(key));

/// 有倒计时或进度条时动画不会停，只走过对话框出现的那一段。
Future<void> _settle(WidgetTester tester) async {
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 400));
}

Future<FakeSession> _open(WidgetTester tester, FakePool pool) async {
  final session = FakeSession(backend: FakeSyncBackend(pool: pool));
  addTearDown(session.dispose);
  await tester.pumpWidget(syncHost(SyncPane(session: session)));
  await tester.pump();
  return session;
}

PoolPairing _step(
  PairingStep step, {
  bool outgoing = true,
  String? code,
  String? trouble,
  String? directory,
  Progress? progress,
}) => PoolPairing(
  step: step,
  outgoing: outgoing,
  peerName: outgoing ? 'Phone' : 'Desk',
  code: code,
  trouble: trouble,
  directory: directory,
  progress: progress,
  expiresAt: switch (step) {
    PairingStep.inviting ||
    PairingStep.confirm ||
    PairingStep.waiting => DateTime.now().add(const Duration(minutes: 4)),
    _ => null,
  },
);

void main() {
  late List<String> clipboard;

  setUp(() {
    clipboard = [];
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform, (call) async {
          if (call.method == 'Clipboard.setData') {
            clipboard.add((call.arguments as Map)['text'] as String);
          }
          if (call.method == 'Clipboard.getData') {
            return {'text': clipboard.lastOrNull ?? ''};
          }
          return null;
        });
  });

  testWidgets('邀请的这一边：起名、生成、复制、核对、复制资料库、完成', (tester) async {
    final pool = FakePool();
    await _open(tester, pool);
    await tester.tap(_key('sync-add-device'));
    await _settle(tester);

    // 第一次用时顺便给这台起名，填好了建议。
    expect(find.text('书房电脑'), findsOneWidget);
    // 决定之前就知道后果。
    expect(find.textContaining('包括存在里面的模型密钥和聊天记录'), findsOneWidget);
    expect(find.textContaining('目前还不能把它移出'), findsOneWidget);
    await tester.tap(_key('pairing-allow-invite'));
    await tester.pump();
    await tester.tap(_key('pairing-invite'));
    await _settle(tester);
    expect(pool.calls, contains('invite allow=true name=书房电脑'));

    // 屏幕上没有邀请原文，只有剪贴板里有。
    expect(find.textContaining(pool.invitation), findsNothing);
    expect(find.textContaining('还有 4:5'), findsOneWidget);
    await tester.tap(_key('pairing-copy'));
    await _settle(tester);
    expect(clipboard, [pool.invitation]);
    expect(find.text('已复制'), findsOneWidget);

    pool.pairing(_step(PairingStep.confirm, code: '012345'));
    await _settle(tester);
    expect(find.text('两边是同一组数字吗'), findsWidgets);
    expect(find.textContaining('请看一眼 Phone 的屏幕'), findsOneWidget);
    expect(find.text('012'), findsOneWidget);
    expect(find.text('345'), findsOneWidget);
    await tester.tap(_key('pairing-confirm'));
    await _settle(tester);
    expect(pool.calls, contains('confirm 012345'));

    pool.pairing(_step(PairingStep.waiting));
    await _settle(tester);
    expect(find.text('等 Phone 也确认'), findsWidgets);

    pool.pairing(
      _step(PairingStep.copying, progress: (done: 1500, total: 4000)),
    );
    await _settle(tester);
    expect(find.text('正在把资料库复制给 Phone'), findsWidgets);
    expect(find.text('1,500 / 4,000'), findsWidgets);
    expect(find.textContaining('%'), findsNothing);

    pool.pairing(_step(PairingStep.complete));
    await _settle(tester);
    expect(find.text('Phone 也有这份资料库了'), findsWidgets);
    await tester.tap(_key('pairing-done'));
    await tester.pumpAndSettle();
    expect(pool.calls.last, 'cancel');
    expect(_key('pairing-done'), findsNothing);
  });

  testWidgets('加入的这一边：粘贴、核对、打开新副本', (tester) async {
    clipboard = ['  synap2:from-the-other-device\n'];
    final pool = FakePool();
    final session = await _open(tester, pool);
    await tester.tap(_key('sync-join'));
    await _settle(tester);
    expect(find.textContaining('现在打开的资料库不会被改动或覆盖'), findsOneWidget);
    SynapButton join() => tester.widget<SynapButton>(_key('pairing-join'));
    expect(join().onPressed, isNull);

    await tester.tap(_key('pairing-paste'));
    await _settle(tester);
    // 粘进来的也不露出原文。
    final field = tester.widget<TextField>(
      find.descendant(
        of: _key('pairing-ticket'),
        matching: find.byType(TextField),
      ),
    );
    expect(field.obscureText, isTrue);
    expect(field.controller!.text, 'synap2:from-the-other-device');
    await tester.tap(_key('pairing-join'));
    await _settle(tester);
    expect(pool.calls.last, startsWith('join name=书房电脑 directory=/vaults/'));
    expect(find.text('正在联系那台设备'), findsWidgets);

    pool.pairing(
      _step(PairingStep.complete, outgoing: false, directory: '/vaults/new'),
    );
    await _settle(tester);
    expect(find.text('/vaults/new'), findsOneWidget);
    // 打不开就留在原来的资料库，并说明白。
    session.switchFailure = '目录被占用';
    await tester.tap(_key('pairing-open'));
    await _settle(tester);
    expect(find.textContaining('现在用的还是原来那份'), findsOneWidget);
    session.switchFailure = null;
    await tester.tap(_key('pairing-open'));
    await tester.pumpAndSettle();
    expect(session.opened, ['/vaults/new', '/vaults/new']);
    expect(_key('pairing-open'), findsNothing);
  });

  testWidgets('位置不能用时才让人选位置', (tester) async {
    clipboard = ['synap2:x'];
    final pool = FakePool();
    await _open(tester, pool);
    await tester.tap(_key('sync-join'));
    await _settle(tester);
    expect(_key('pairing-place'), findsNothing);
    await tester.tap(_key('pairing-paste'));
    await _settle(tester);
    pool.failNext = 'place';
    await tester.tap(_key('pairing-join'));
    await _settle(tester);
    expect(find.text('没法在这个位置建立副本'), findsOneWidget);
    await tester.enterText(_key('pairing-place'), '/vaults/mine');
    await tester.tap(_key('pairing-join'));
    await _settle(tester);
    expect(pool.calls.last, contains('directory=/vaults/mine'));
  });

  testWidgets('数字不一样就停下，什么都不交出去', (tester) async {
    final pool = FakePool(
      withPairing(
        poolWith(const []),
        _step(PairingStep.confirm, code: '111222'),
      ),
    );
    await _open(tester, pool);
    // 窗口没开着，设置页上也看得到走到哪了。
    await tester.tap(_key('sync-pairing-open'));
    await _settle(tester);
    await tester.tap(_key('pairing-refuse'));
    await tester.pumpAndSettle();
    expect(pool.calls.where((c) => c.startsWith('confirm')), isEmpty);
    expect(pool.calls.last, 'cancel');
    expect(_key('pairing-code'), findsNothing);
  });

  testWidgets('没人用过的邀请跟着窗口一起作废', (tester) async {
    final pool = FakePool(poolWith([alignedPhone()]));
    await _open(tester, pool);
    await tester.tap(_key('sync-add-device'));
    await _settle(tester);
    // 已经有名字了，不再问。
    expect(_key('pairing-name'), findsNothing);
    await tester.tap(_key('pairing-invite'));
    await _settle(tester);
    expect(pool.calls, contains('invite allow=false name=null'));
    await tester.tap(_key('pairing-close'));
    await tester.pumpAndSettle();
    expect(pool.calls.last, 'cancel');
    expect(pool.snapshot.pairing, isNull);
  });

  testWidgets('复制到一半关掉窗口不会中断，设置页上接着看', (tester) async {
    final pool = FakePool(poolWith([alignedPhone()]));
    await _open(tester, pool);
    await tester.tap(_key('sync-add-device'));
    await _settle(tester);
    pool.pairing(_step(PairingStep.copying));
    await _settle(tester);
    await tester.tap(_key('pairing-close'));
    await _settle(tester);
    expect(pool.calls, isNot(contains('cancel')));
    expect(find.text('正在把资料库复制给 Phone'), findsOneWidget);
    // 一次只加一台。
    expect(_key('sync-add-device'), findsNothing);
    await tester.tap(_key('sync-pairing-open'));
    await _settle(tester);
    expect(_key('pairing-cancel'), findsOneWidget);
  });

  testWidgets('每一种失败都说清发生到哪一步，并能重来', (tester) async {
    for (final (code, said) in [
      ('expired', '邀请过期了'),
      ('cancelled', '这次添加已经取消'),
      ('unreachable', '联系不上那台设备'),
      ('code', '数字没有对上，已经停下'),
      ('copy', '副本没有传完整，已经清理掉'),
      ('handover', '已经批准它加入，但没等到它说副本装好了'),
    ]) {
      final pool = FakePool(
        withPairing(
          poolWith(const []),
          _step(PairingStep.error, trouble: code),
        ),
      );
      await _open(tester, pool);
      await tester.tap(_key('sync-pairing-open'));
      await _settle(tester);
      expect(find.text(said), findsWidgets, reason: code);
      await tester.tap(_key('pairing-again'));
      await _settle(tester);
      expect(pool.calls.last, 'cancel');
      expect(_key('pairing-invite'), findsOneWidget);
      await tester.tap(_key('pairing-close'));
      await tester.pumpAndSettle();
    }
  });

  testWidgets('命令还没答复时不会重复发', (tester) async {
    final pool = FakePool(poolWith([alignedPhone()]))..gate = Completer();
    await _open(tester, pool);
    await tester.tap(_key('sync-add-device'));
    await _settle(tester);
    await tester.tap(_key('pairing-invite'));
    await tester.pump();
    await tester.tap(_key('pairing-invite'));
    await tester.pump();
    pool.gate!.complete();
    await _settle(tester);
    expect(pool.calls.where((c) => c.startsWith('invite')), hasLength(1));
  });

  testWidgets('换了资料库，旧窗口自己关掉，不对新库动手', (tester) async {
    final pool = FakePool(poolWith([alignedPhone()]));
    final session = await _open(tester, pool);
    await tester.tap(_key('sync-add-device'));
    await _settle(tester);
    final next = FakePool();
    session.replace(FakeSyncBackend(pool: next));
    await tester.pumpAndSettle();
    expect(_key('pairing-invite'), findsNothing);
    expect(next.calls, ['refresh']);
  });

  testWidgets('手机宽度下铺满全屏，每一步都放得下', (tester) async {
    tester.view.physicalSize = const Size(320, 560);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final pool = FakePool();
    await _open(tester, pool);
    await tester.ensureVisible(_key('sync-add-device'));
    await tester.tap(_key('sync-add-device'));
    await _settle(tester);
    for (final pairing in [
      _step(PairingStep.inviting),
      _step(PairingStep.confirm, code: '012345'),
      _step(PairingStep.waiting),
      _step(PairingStep.copying, progress: (done: 1, total: 200000)),
      _step(PairingStep.installing),
      _step(PairingStep.complete),
      _step(PairingStep.error, trouble: 'handover'),
    ]) {
      pool.pairing(pairing);
      await _settle(tester);
      expect(tester.takeException(), isNull, reason: pairing.step.name);
      expect(tester.getSize(find.byType(Dialog)).width, 320);
    }
  });
}
