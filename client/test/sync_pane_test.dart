import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/sync_peers.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/shell/settings_panes/sync_pane.dart';
import 'package:synap_client/shell/sync/sync_rows.dart';

import 'sync_fakes.dart';

const _url = 'wss://relay.example.com/v1/sync/ws';

Finder _key(String key) => find.byKey(ValueKey(key));

Future<FakeSession> _open(
  WidgetTester tester, {
  FakePool? pool,
  FakeRelays? relays,
  double width = 500,
}) async {
  final session = FakeSession(
    backend: FakeSyncBackend(pool: pool, relays: relays),
  );
  addTearDown(session.dispose);
  await tester.pumpWidget(syncHost(SyncPane(session: session), width: width));
  await tester.pump();
  return session;
}

SyncPeer _relay({
  String state = SyncPeer.live,
  bool enabled = true,
  bool hasKey = false,
  String? trouble,
  bool? durable = true,
  DateTime? alignedAt,
  int? behind,
}) => SyncPeer(
  id: 'r',
  url: _url,
  state: state,
  enabled: enabled,
  hasKey: hasKey,
  trouble: trouble,
  durable: durable,
  alignedAt: alignedAt,
  behind: behind,
);

void main() {
  setUp(() {
    PackageInfo.setMockInitialValues(
      appName: 'Synap',
      packageName: 'synap',
      version: '1.2.3',
      buildNumber: '4',
      buildSignature: '',
    );
  });

  group('没有东西可管时说清去哪里', () {
    testWidgets('远端节点', (tester) async {
      final session = FakeSession(mode: BackendMode.remoteHttp);
      addTearDown(session.dispose);
      await tester.pumpWidget(syncHost(SyncPane(session: session)));
      expect(find.text('这份资料库在远端节点上'), findsOneWidget);
      expect(_key('sync-add-device'), findsNothing);
      expect(_key('relay-add'), findsNothing);
    });

    testWidgets('正在打开和没有打开', (tester) async {
      final session = FakeSession()..isConnecting = true;
      addTearDown(session.dispose);
      await tester.pumpWidget(syncHost(SyncPane(session: session)));
      expect(find.text('正在打开资料库'), findsOneWidget);
      session
        ..isConnecting = false
        ..replace(null);
      await tester.pump();
      expect(find.text('资料库还没有打开'), findsOneWidget);
    });
  });

  group('设备', () {
    testWidgets('第一次来：只有一句说明和两个入口', (tester) async {
      await _open(tester);
      expect(find.text('这份资料库只在这台设备上'), findsOneWidget);
      expect(_key('sync-add-device'), findsOneWidget);
      expect(_key('sync-join'), findsOneWidget);
      expect(_key('sync-this-device'), findsNothing);
      expect(_key('sync-direct-switch'), findsNothing);
    });

    testWidgets('读到状态以前不下结论', (tester) async {
      final pool = FakePool()..loaded = false;
      await _open(tester, pool: pool);
      expect(find.text('这份资料库只在这台设备上'), findsNothing);
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
    });

    testWidgets('在哪些设备上、各自确认到哪', (tester) async {
      await _open(
        tester,
        pool: FakePool(poolWith([alignedPhone(), absentLaptop()])),
      );
      expect(find.text('改动都存好了，等 Laptop 上线'), findsOneWidget);
      expect(find.text('Desk'), findsOneWidget);
      expect(find.text('在线，两边内容一致'), findsOneWidget);
      expect(find.text('离线，有 3 处改动还没确认它收到'), findsOneWidget);
      // 离线是平常的事：没有警示，也没有按钮要人去按。
      expect(find.byIcon(Icons.error_outline_rounded), findsNothing);
      expect(_key('sync-retry'), findsNothing);

      expect(find.textContaining('它不能再介绍新的设备'), findsNothing);
      await tester.tap(find.text('Laptop'));
      await tester.pumpAndSettle();
      expect(find.textContaining('之前的内容它都有了'), findsOneWidget);
      expect(find.textContaining('它不能再介绍新的设备'), findsOneWidget);
    });

    testWidgets('一闪而过的收发不跳字，久了才说', (tester) async {
      final pool = FakePool(poolWith([alignedPhone()]));
      await _open(tester, pool: pool);
      final busy = PoolDevice(
        id: 'phone',
        name: 'Phone',
        contact: PoolContact.present,
        lastSeen: noon,
        exchange: (stage: ExchangeStage.sending, progress: null),
        receipt: receipt(behind: 1),
      );
      pool.show(poolWith([busy]));
      await tester.pump(CalmWords.patience ~/ 2);
      expect(find.text('在线，两边内容一致'), findsOneWidget);
      pool.show(poolWith([alignedPhone()]));
      await tester.pump(CalmWords.patience * 2);
      expect(find.text('在线，两边内容一致'), findsOneWidget);

      pool.show(poolWith([busy]));
      await tester.pump();
      await tester.pump(CalmWords.patience);
      await tester.pump();
      expect(find.text('在线，正在把改动交给它'), findsOneWidget);
      // 好消息马上说。
      pool.show(poolWith([alignedPhone()]));
      await tester.pump();
      expect(find.text('在线，两边内容一致'), findsOneWidget);
    });

    testWidgets('暂停和继续', (tester) async {
      final pool = FakePool(poolWith([alignedPhone()]));
      await _open(tester, pool: pool);
      await tester.tap(_key('sync-direct-switch'));
      await tester.pump();
      expect(pool.calls, contains('pause true'));

      pool.show(poolWith([absentLaptop()], paused: true));
      await tester.pump();
      expect(find.text('设备同步已暂停'), findsOneWidget);
      // 网络关着，发不出能用的邀请。
      expect(_key('sync-add-device'), findsNothing);
      await tester.tap(_key('sync-resume'));
      await tester.pump();
      expect(pool.calls, contains('pause false'));
    });

    testWidgets('一台出了问题：说明白是哪台、怎么办，不连累别的', (tester) async {
      final pool = FakePool(
        poolWith([
          alignedPhone(),
          PoolDevice(
            id: 'old',
            name: 'Tablet',
            contact: PoolContact.away,
            lastSeen: noon,
            trouble: 'content',
          ),
        ]),
      );
      await _open(tester, pool: pool);
      expect(find.text('Tablet 需要看一下'), findsOneWidget);
      expect(find.text('在线，两边内容一致'), findsOneWidget);
      expect(find.text('它发来的内容没有通过检查，这里没有收下'), findsOneWidget);
      // 要人动手的说明直接看得到，不用展开。
      expect(find.textContaining('两台都更新后再试'), findsOneWidget);
      await tester.tap(find.text('Tablet'));
      await tester.pumpAndSettle();
      await tester.tap(_key('sync-retry'));
      await tester.pump();
      expect(pool.calls, contains('reconnect'));
    });

    testWidgets('批准了却没装好的设备可以拿掉', (tester) async {
      final pool = FakePool(
        poolWith([
          const PoolDevice(
            id: 'ghost',
            name: 'Tablet',
            contact: PoolContact.granted,
          ),
        ]),
      );
      await _open(tester, pool: pool);
      expect(find.text('等 Tablet 第一次打开资料库'), findsOneWidget);
      await tester.tap(find.text('Tablet'));
      await tester.pumpAndSettle();
      await tester.tap(_key('sync-dismiss-ghost'));
      await tester.pump();
      expect(pool.calls, contains('dismiss ghost'));
    });

    testWidgets('不能介绍别人的设备看得到原因', (tester) async {
      await _open(
        tester,
        pool: FakePool(poolWith([alignedPhone()], canInvite: false)),
      );
      expect(_key('sync-add-device'), findsNothing);
      expect(find.textContaining('这台设备不能再介绍新设备'), findsOneWidget);
      expect(_key('sync-join'), findsOneWidget);
    });

    testWidgets('改名，失败说原因，做下一件事时清掉', (tester) async {
      final pool = FakePool(poolWith([alignedPhone()]))..failNext = 'name';
      await _open(tester, pool: pool);
      Future<void> rename(String name) async {
        await tester.tap(find.byTooltip('改名'));
        await tester.pumpAndSettle();
        await tester.enterText(_key('sync-rename-field'), name);
        await tester.tap(_key('sync-rename-save'));
        await tester.pumpAndSettle();
      }

      await rename('书房');
      expect(find.textContaining('这个设备名称不能用'), findsOneWidget);
      await rename(' 客厅 ');
      expect(pool.calls, containsAllInOrder(['rename 书房', 'rename 客厅']));
      expect(find.textContaining('这个设备名称不能用'), findsNothing);
      await rename('Desk');
      expect(pool.calls.where((c) => c == 'rename Desk'), isEmpty);
    });

    testWidgets('换了资料库就换成那一份的状态', (tester) async {
      final first = FakePool(poolWith([alignedPhone()]));
      final session = await _open(tester, pool: first);
      expect(find.text('Phone'), findsOneWidget);
      final second = FakePool();
      session.replace(FakeSyncBackend(pool: second));
      await tester.pump();
      expect(find.text('Phone'), findsNothing);
      expect(find.text('这份资料库只在这台设备上'), findsOneWidget);
      expect(second.calls, contains('refresh'));
      first.show(poolWith([absentLaptop()]));
      await tester.pump();
      expect(find.text('Laptop'), findsNothing);
    });
  });

  group('中继', () {
    testWidgets('说清它是什么，不和设备排在一起', (tester) async {
      await _open(
        tester,
        relays: FakeRelays([_relay(alignedAt: noon, durable: false)]),
      );
      expect(find.textContaining('它只存加密后的内容，自己读不懂'), findsOneWidget);
      expect(find.text('relay.example.com'), findsOneWidget);
      expect(find.text('已经交给它最新内容'), findsOneWidget);
      // 上面的设备部分仍然说只有这一台。
      expect(find.text('这份资料库只在这台设备上'), findsOneWidget);
      await tester.tap(find.text('relay.example.com'));
      await tester.pumpAndSettle();
      expect(find.textContaining('交给中继不等于别的设备已经收到'), findsOneWidget);
      expect(_key('relay-volatile-r'), findsOneWidget);
    });

    testWidgets('断开时说还差多少，恢复后换掉', (tester) async {
      final relays = FakeRelays([
        _relay(state: SyncPeer.retrying, trouble: 'unreachable', behind: 2),
      ]);
      await _open(tester, relays: relays);
      expect(find.text('现在连不上'), findsOneWidget);
      await tester.tap(find.text('relay.example.com'));
      await tester.pumpAndSettle();
      expect(find.textContaining('有 2 处改动还没交给它'), findsOneWidget);
      await tester.tap(_key('relay-retry-r'));
      await tester.pump();
      expect(relays.calls, contains('reconnect r'));
      relays.show([_relay(alignedAt: noon)]);
      await tester.pump();
      expect(find.text('现在连不上'), findsNothing);
      expect(find.text('已经交给它最新内容'), findsOneWidget);
    });

    testWidgets('添加：地址补全，不合规的当场说，ws 提醒密钥是明文', (tester) async {
      final relays = FakeRelays();
      await _open(tester, relays: relays);
      await tester.tap(_key('relay-add'));
      await tester.pumpAndSettle();
      Future<void> save(String url) async {
        await tester.enterText(_key('relay-url'), url);
        await tester.tap(_key('relay-save'));
        await tester.pumpAndSettle();
      }

      await save('https://relay.example.com');
      expect(find.textContaining('要以 wss:// 或 ws:// 开头'), findsOneWidget);
      await save('wss://me:secret@relay.example.com');
      expect(find.textContaining('地址里不能带用户名'), findsOneWidget);
      expect(relays.calls.where((c) => c.startsWith('save')), isEmpty);

      await tester.enterText(_key('relay-url'), 'ws://10.0.0.2:8787');
      await tester.pump();
      expect(find.textContaining('密钥会以明文经过网络'), findsOneWidget);
      await tester.enterText(_key('relay-key'), 'relay-secret');
      await save('wss://relay.example.com');
      expect(relays.calls.last, 'save id=null url=$_url key=relay-secret');
      expect(_key('relay-save'), findsNothing);
    });

    testWidgets('编辑：留空沿用密钥，换地址时说清旧密钥不会跟过去', (tester) async {
      final relays = FakeRelays([_relay(hasKey: true)]);
      await _open(tester, relays: relays);
      await tester.tap(find.text('relay.example.com'));
      await tester.pumpAndSettle();
      Future<void> edit() async {
        await tester.tap(_key('relay-edit-r'));
        await tester.pumpAndSettle();
      }

      await edit();
      await tester.tap(_key('relay-save'));
      await tester.pumpAndSettle();
      expect(relays.calls.last, 'save id=r url=$_url key=null');

      await edit();
      await tester.tap(_key('relay-clear-key'));
      await tester.pump();
      await tester.tap(_key('relay-save'));
      await tester.pumpAndSettle();
      expect(relays.calls.last, 'save id=r url=$_url key=');

      await edit();
      await tester.enterText(_key('relay-url'), 'wss://other.example.com');
      await tester.pump();
      expect(find.textContaining('原来的密钥不会发过去'), findsOneWidget);
      expect(_key('relay-clear-key'), findsNothing);
    });

    testWidgets('停用、移除要确认，失败说原因', (tester) async {
      final relays = FakeRelays([_relay()]);
      await _open(tester, relays: relays);
      await tester.tap(_key('relay-switch-r'));
      await tester.pump();
      expect(relays.calls.last, 'enable r false');

      await tester.tap(find.text('relay.example.com'));
      await tester.pumpAndSettle();
      relays.failNext = 'storage';
      await tester.tap(_key('relay-retry-r'));
      await tester.pump();
      expect(find.textContaining('这台设备读写资料库失败'), findsOneWidget);

      await tester.tap(_key('relay-remove-r'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('取消'));
      await tester.pumpAndSettle();
      expect(relays.peers, hasLength(1));
      await tester.tap(_key('relay-remove-r'));
      await tester.pumpAndSettle();
      await tester.tap(_key('relay-remove-confirm'));
      await tester.pumpAndSettle();
      expect(relays.peers, isEmpty);
    });
  });

  testWidgets('复制诊断信息', (tester) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      },
    );
    await _open(
      tester,
      pool: FakePool(poolWith([alignedPhone(), absentLaptop()])),
      relays: FakeRelays([_relay()]),
    );
    await tester.ensureVisible(_key('sync-copy-report'));
    await tester.tap(_key('sync-copy-report'));
    await tester.pumpAndSettle();
    expect(find.text('已复制诊断信息'), findsOneWidget);
    expect(copied, contains('app=1.2.3+4'));
    expect(copied, contains('device2'));
    expect(copied, isNot(contains('Laptop')));
    expect(copied, isNot(contains('relay.example.com')));
  });

  testWidgets('窄、宽、明、暗和很长的名字都放得下', (tester) async {
    const long = '一台名字特别特别长用来检查省略和换行是不是稳定的设备';
    final pool = poolWith([
      PoolDevice(
        id: 'a',
        name: long,
        contact: PoolContact.away,
        lastSeen: noon,
        receipt: receipt(behind: 123456, exact: false),
      ),
      const PoolDevice(
        id: 'b',
        name: long,
        contact: PoolContact.away,
        trouble: 'content',
      ),
      const PoolDevice(id: 'c', name: '', contact: PoolContact.granted),
    ], trouble: 'listen');
    for (final width in [280.0, 360.0, 500.0]) {
      for (final brightness in Brightness.values) {
        final session = FakeSession(
          backend: FakeSyncBackend(
            pool: FakePool(pool),
            relays: FakeRelays([
              _relay(state: SyncPeer.retrying, trouble: 'foreign'),
            ]),
          ),
        );
        addTearDown(session.dispose);
        await tester.pumpWidget(
          syncHost(
            SyncPane(session: session),
            width: width,
            brightness: brightness,
          ),
        );
        await tester.pump();
        for (final row in tester.widgetList<SyncRow>(find.byType(SyncRow))) {
          final title = find.descendant(
            of: find.byWidget(row),
            matching: find.byIcon(Icons.expand_more_rounded),
          );
          if (title.evaluate().isEmpty) continue;
          await tester.ensureVisible(title);
          await tester.tap(title);
        }
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull, reason: '$width $brightness');
      }
    }
    expect(find.byType(SynapSwitch), findsWidgets);
  });
}
