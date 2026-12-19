import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/backend/sync_peers.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/settings_panes/sync_pane.dart';

class _FakeSyncPeers extends SyncPeers {
  _FakeSyncPeers([List<SyncPeer> initial = const []]) : _peers = [...initial];

  final List<SyncPeer> _peers;
  final List<({String? id, String url, String? apiKey})> saves = [];
  final List<({String id, bool enabled})> enabledChanges = [];
  final List<String> removed = [];
  final List<String> reconnected = [];

  int refreshes = 0;
  void connected() => notifyListeners();

  @override
  bool busy = false;

  @override
  String? error;

  @override
  List<SyncPeer> get peers => List.unmodifiable(_peers);

  @override
  Future<void> refresh() async {
    refreshes++;
  }

  @override
  Future<void> save({String? id, required String url, String? apiKey}) async {
    saves.add((id: id, url: url, apiKey: apiKey));
    final index = id == null ? -1 : _peers.indexWhere((peer) => peer.id == id);
    if (index < 0) {
      _peers.add(
        SyncPeer(
          id: 'peer-${_peers.length + 1}',
          url: url,
          state: SyncPeer.connecting,
          enabled: true,
          hasKey: apiKey != null && apiKey.isNotEmpty,
        ),
      );
    } else {
      final old = _peers[index];
      _peers[index] = SyncPeer(
        id: old.id,
        url: url,
        state: old.state,
        enabled: old.enabled,
        hasKey: apiKey == null
            ? (url == old.url && old.hasKey)
            : apiKey.isNotEmpty,
        message: old.message,
        retrySecs: old.retrySecs,
      );
    }
    notifyListeners();
  }

  @override
  Future<void> setEnabled(String id, bool enabled) async {
    enabledChanges.add((id: id, enabled: enabled));
    final index = _peers.indexWhere((peer) => peer.id == id);
    if (index < 0) throw const SyncPeerError('同步对端不存在');
    final old = _peers[index];
    _peers[index] = SyncPeer(
      id: old.id,
      url: old.url,
      state: enabled ? SyncPeer.connecting : SyncPeer.paused,
      enabled: enabled,
      hasKey: old.hasKey,
    );
    notifyListeners();
  }

  @override
  Future<void> remove(String id) async {
    removed.add(id);
    _peers.removeWhere((peer) => peer.id == id);
    notifyListeners();
  }

  @override
  Future<void> reconnect(String id) async {
    final peer = _peers.firstWhere(
      (peer) => peer.id == id,
      orElse: () => throw const SyncPeerError('同步对端不存在'),
    );
    if (!peer.enabled) throw const SyncPeerError('请先启用该同步对端');
    reconnected.add(id);
    notifyListeners();
  }
}

PoolSnapshot _snapshotWith(
  PoolSnapshot source, {
  bool? enabled,
  bool? paused,
  bool? canInvite,
  String? name,
  String? id,
  String? deviceId,
  String? error,
  bool clearError = false,
  List<PoolDevice>? devices,
  PoolPairing? pairing,
  bool clearPairing = false,
}) {
  return PoolSnapshot(
    enabled: enabled ?? source.enabled,
    paused: paused ?? source.paused,
    canInvite: canInvite ?? source.canInvite,
    name: name ?? source.name,
    id: id ?? source.id,
    deviceId: deviceId ?? source.deviceId,
    error: clearError ? null : error ?? source.error,
    devices: devices ?? source.devices,
    pairing: clearPairing ? null : pairing ?? source.pairing,
  );
}

class _FakeSyncPool extends ChangeNotifier implements SyncPool {
  _FakeSyncPool([PoolSnapshot initial = const PoolSnapshot()])
    : _snapshot = initial;

  PoolSnapshot _snapshot;
  bool _busy = false;
  String? _error;
  int refreshes = 0;
  Completer<void>? refreshGate;
  Completer<void>? actionGate;
  Object? failNext;
  final List<String> calls = [];
  final List<String> enabledNames = [];
  final List<bool> pauses = [];
  final List<String> renames = [];
  int reconnects = 0;
  int cancels = 0;

  @override
  bool get busy => _busy;

  @override
  String? get error => _error;

  @override
  PoolSnapshot get snapshot => _snapshot;

  void setSnapshot(PoolSnapshot next) {
    _snapshot = next;
    notifyListeners();
  }

  void setBusy(bool value) {
    _busy = value;
    notifyListeners();
  }

  Future<void> _mutate(String call, void Function() apply) async {
    calls.add(call);
    _busy = true;
    notifyListeners();
    final gate = actionGate;
    if (gate != null) await gate.future;
    final failure = failNext;
    if (failure != null) {
      failNext = null;
      _busy = false;
      _error = failure.toString();
      notifyListeners();
      throw failure;
    }
    apply();
    _busy = false;
    _error = null;
    notifyListeners();
  }

  @override
  Future<void> refresh() async {
    refreshes++;
    final gate = refreshGate;
    if (gate != null) await gate.future;
    if (_error != null) {
      _error = null;
      notifyListeners();
    }
  }

  @override
  Future<void> enable(String name) {
    enabledNames.add(name);
    return _mutate('enable:$name', () {
      _snapshot = _snapshotWith(
        _snapshot,
        enabled: true,
        name: name,
        canInvite: true,
      );
    });
  }

  @override
  Future<void> pause(bool paused) {
    pauses.add(paused);
    return _mutate('pause:$paused', () {
      _snapshot = _snapshotWith(_snapshot, paused: paused);
    });
  }

  @override
  Future<void> rename(String name) {
    renames.add(name);
    return _mutate('rename:$name', () {
      _snapshot = _snapshotWith(_snapshot, name: name);
    });
  }

  @override
  Future<void> reconnect() {
    reconnects++;
    return _mutate('reconnect', () {});
  }

  @override
  Future<String> invite(bool allowInvite) async {
    calls.add('invite:$allowInvite');
    return 'invite-text';
  }

  @override
  Future<void> join({
    required String invitation,
    required String name,
    required String directory,
  }) {
    return _mutate('join:$name:$directory', () {});
  }

  @override
  Future<void> confirm(String code) {
    return _mutate('confirm:$code', () {});
  }

  @override
  Future<void> cancel() {
    cancels++;
    return _mutate('cancel', () {
      _snapshot = _snapshotWith(_snapshot, clearPairing: true);
    });
  }
}

class _FakeSession extends LiveSessionController {
  _FakeSession({
    BackendMode mode = BackendMode.localFfi,
    String directory = '/tmp/vault',
  }) : _fakeMode = mode,
       _fakeDir = directory,
       super(
         initialNodeUrl: '',
         initialLocalVaultDir: directory,
         initialMode: mode,
         autoConnect: false,
       );

  BackendMode _fakeMode;
  String _fakeDir;
  int _fakeGeneration = 0;
  String? switchFailure;
  final List<({BackendMode mode, String? directory})> switches = [];

  @override
  BackendMode get mode => _fakeMode;

  @override
  String get localVaultDir => _fakeDir;

  @override
  int get generation => _fakeGeneration;

  void moveVault(String directory) {
    _fakeMode = BackendMode.localFfi;
    _fakeDir = directory;
    _fakeGeneration++;
    notifyListeners();
  }

  void reopenSamePath() {
    _fakeGeneration++;
    notifyListeners();
  }

  @override
  Future<void> switchMode(
    BackendMode next, {
    String? nodeUrl,
    String? localVaultDir,
    String? workspaceName,
  }) async {
    switches.add((mode: next, directory: localVaultDir));
    final failure = switchFailure;
    if (failure != null) throw StateError(failure);
    _fakeMode = next;
    _fakeDir = localVaultDir ?? _fakeDir;
    _fakeGeneration++;
    notifyListeners();
  }
}

Widget _host(
  Widget child, {
  double width = 360,
  Brightness brightness = Brightness.light,
}) {
  return MaterialApp(
    theme: buildSynapThemeData(PlatformStyle.material, brightness),
    home: Scaffold(
      body: SingleChildScrollView(
        child: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(width: width, child: child),
        ),
      ),
    ),
  );
}

const _url = 'ws://127.0.0.1:8787/v1/sync/ws';

const _enabledSnapshot = PoolSnapshot(
  enabled: true,
  canInvite: true,
  name: '我的电脑',
  id: 'pool-abcdef0123456789',
  deviceId: 'dev-1234567890',
);

void main() {
  testWidgets('远端模式保持薄客户端提示且不提供本地同步控件', (tester) async {
    final session = _FakeSession(mode: BackendMode.remoteHttp);
    await tester.pumpWidget(_host(SyncPane(session: session), width: 320));
    await tester.pump();

    expect(find.text('同步由远端节点管理'), findsOneWidget);
    expect(find.textContaining('Web 薄客户端不保存同步配置'), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-join')), findsNothing);
    expect(find.byKey(const ValueKey('sync-add')), findsNothing);
  });

  testWidgets('未启用时先展示实验性边界说明，且可直接加入资料库', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(const PoolSnapshot());
    await tester.pumpWidget(
      _host(
        PoolPanel(session: session, pool: pool),
        width: 280,
        brightness: Brightness.dark,
      ),
    );
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text('设备直连'), findsOneWidget);
    expect(find.text('实验性'), findsOneWidget);
    expect(find.text('启用前请了解'), findsOneWidget);
    expect(find.textContaining('实验性局域网直连协议'), findsOneWidget);
    expect(find.textContaining('模型服务 API Key'), findsOneWidget);
    expect(find.textContaining('已保存的聊天快照'), findsOneWidget);
    expect(find.textContaining('目前不能撤销授权'), findsOneWidget);
    expect(find.textContaining('暂停只停止本机直连，不是移除授权'), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-name-field')), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-enable')), findsOneWidget);
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-join')))
          .onPressed,
      isNotNull,
    );
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-invite')))
          .onPressed,
      isNull,
    );
    expect(find.textContaining('加入已有资料库无需先启用当前库'), findsOneWidget);
    expect(pool.refreshes, 1);
  });

  testWidgets('启用设备校验名称并调用 enable', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(const PoolSnapshot());
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    expect(find.text('本机设备名称'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('pool-enable')));
    await tester.pump();
    expect(find.text('请输入设备名称'), findsOneWidget);
    expect(pool.enabledNames, isEmpty);

    await tester.enterText(
      find.byKey(const ValueKey('pool-name-field')),
      ' 我的电脑 ',
    );
    await tester.tap(find.byKey(const ValueKey('pool-enable')));
    await tester.pumpAndSettle();

    expect(pool.enabledNames, ['我的电脑']);
    expect(find.text('我的电脑'), findsOneWidget);
    expect(find.text('本机设备'), findsOneWidget);
    expect(find.text('运行中'), findsOneWidget);
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-invite')))
          .onPressed,
      isNotNull,
    );
    expect(find.text('启用前请了解'), findsNothing);
  });

  testWidgets('设备名称限制 48 字符且禁止控制字符', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(const PoolSnapshot());
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    await tester.enterText(
      find.byKey(const ValueKey('pool-name-field')),
      List.filled(49, '电').join(),
    );
    await tester.tap(find.byKey(const ValueKey('pool-enable')));
    await tester.pump();
    expect(find.text('设备名称不能超过 48 个字符'), findsOneWidget);
    expect(pool.enabledNames, isEmpty);

    await tester.enterText(
      find.byKey(const ValueKey('pool-name-field')),
      '电脑\u0007手机',
    );
    await tester.tap(find.byKey(const ValueKey('pool-enable')));
    await tester.pump();
    expect(find.text('设备名称不能包含控制字符'), findsOneWidget);
    expect(pool.enabledNames, isEmpty);

    final name48 = List.filled(48, '电').join();
    await tester.enterText(
      find.byKey(const ValueKey('pool-name-field')),
      name48,
    );
    await tester.tap(find.byKey(const ValueKey('pool-enable')));
    await tester.pumpAndSettle();
    expect(pool.enabledNames, [name48]);
  });

  testWidgets('启用失败展示安全错误，刷新可重试', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(const PoolSnapshot());
    pool.failNext = const SyncPeerError('资料库身份初始化失败');
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    await tester.enterText(
      find.byKey(const ValueKey('pool-name-field')),
      '家庭资料库',
    );
    await tester.tap(find.byKey(const ValueKey('pool-enable')));
    await tester.pumpAndSettle();

    expect(find.text('资料库身份初始化失败'), findsOneWidget);
    final before = pool.refreshes;
    await tester.tap(find.byKey(const ValueKey('pool-retry-refresh')));
    await tester.pumpAndSettle();
    expect(pool.refreshes, greaterThan(before));
    expect(find.text('资料库身份初始化失败'), findsNothing);
  });

  testWidgets('已启用库呈现指纹、设备状态、上次确认与可邀请标记', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(
      PoolSnapshot(
        enabled: true,
        canInvite: true,
        name: '我的电脑',
        id: 'pool-abcdef0123456789',
        deviceId: 'dev-1234567890',
        devices: [
          PoolDevice(
            id: 'device-phone-1234567890',
            name: '手机',
            state: 'live',
            canInvite: true,
            lastSync: DateTime(2026, 1, 2, 3, 4),
          ),
          const PoolDevice(id: 'pad-1', name: '平板', state: 'syncing'),
          const PoolDevice(id: 'laptop-1', name: '笔记本', state: 'offline'),
          const PoolDevice(id: '', name: '', state: 'error'),
        ],
      ),
    );
    await tester.pumpWidget(
      _host(PoolPanel(session: session, pool: pool), width: 360),
    );
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text('我的电脑'), findsOneWidget);
    expect(find.text('本机设备'), findsOneWidget);
    expect(find.textContaining('资料库指纹 pool-abcdef'), findsOneWidget);
    expect(find.textContaining('设备指纹 dev-12345678…'), findsOneWidget);
    expect(find.text('手机'), findsOneWidget);
    expect(find.textContaining('设备指纹 device-phone'), findsOneWidget);
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('同步中'), findsOneWidget);
    expect(find.text('离线'), findsOneWidget);
    expect(find.text('错误'), findsOneWidget);
    expect(find.text('上次确认：2026-01-02 03:04'), findsOneWidget);
    expect(find.text('上次确认：暂无'), findsNWidgets(3));
    expect(find.text('可邀请'), findsOneWidget);
    expect(find.text('未命名设备'), findsOneWidget);
    expect(find.text('4 台'), findsOneWidget);
  });

  testWidgets('暂停/恢复只调用 pause，并提示不影响中继且不是撤销', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(_enabledSnapshot);
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('pool-pause')));
    await tester.pumpAndSettle();
    expect(pool.pauses, [true]);
    expect(find.text('已暂停'), findsOneWidget);
    expect(find.text('直连已暂停'), findsOneWidget);
    expect(find.textContaining('WS 中继仍会运行'), findsOneWidget);
    expect(find.textContaining('这不是撤销'), findsOneWidget);
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-invite')))
          .onPressed,
      isNull,
    );
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-reconnect')))
          .onPressed,
      isNull,
    );

    await tester.tap(find.byKey(const ValueKey('pool-pause')));
    await tester.pumpAndSettle();
    expect(pool.pauses, [true, false]);
    expect(find.text('运行中'), findsOneWidget);
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-join')))
          .onPressed,
      isNotNull,
    );
  });

  testWidgets('修改设备名称校验非空并调用 rename', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(_enabledSnapshot);
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('pool-rename')));
    await tester.pumpAndSettle();
    expect(find.text('修改设备名称'), findsOneWidget);
    await tester.enterText(
      find.byKey(const ValueKey('pool-rename-field')),
      '   ',
    );
    await tester.tap(find.byKey(const ValueKey('pool-rename-save')));
    await tester.pump();
    expect(find.text('请输入设备名称'), findsOneWidget);
    expect(pool.renames, isEmpty);

    await tester.enterText(
      find.byKey(const ValueKey('pool-rename-field')),
      ' 新设备名 ',
    );
    await tester.tap(find.byKey(const ValueKey('pool-rename-save')));
    await tester.pumpAndSettle();
    expect(pool.renames, ['新设备名']);
    expect(find.text('新设备名'), findsOneWidget);
    expect(find.text('修改设备名称'), findsNothing);
  });

  testWidgets('忙碌时禁用直连控件', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(_enabledSnapshot);
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();
    pool.setBusy(true);
    await tester.pump();

    expect(find.text('处理中…'), findsOneWidget);
    for (final key in const [
      'pool-invite',
      'pool-join',
      'pool-rename',
      'pool-reconnect',
    ]) {
      expect(
        tester.widget<SynapButton>(find.byKey(ValueKey(key))).onPressed,
        isNull,
        reason: '$key 在忙碌时应禁用',
      );
    }
    expect(
      tester
          .widget<SynapSwitch>(find.byKey(const ValueKey('pool-pause')))
          .onChanged,
      isNull,
    );
  });

  testWidgets('重连触发 reconnect', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(_enabledSnapshot);
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('pool-reconnect')));
    await tester.pumpAndSettle();
    expect(pool.reconnects, 1);
  });

  testWidgets('配对确认中展示 6 位确认码、过期时间并可取消', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(
      const PoolSnapshot(
        enabled: true,
        canInvite: true,
        name: '我的电脑',
        pairing: PoolPairing(
          state: 'confirm',
          outgoing: true,
          code: '123456',
          peerName: '手机',
          message: '等待双方核对',
          expiresAt: null,
        ),
      ),
    );
    await tester.pumpWidget(
      _host(PoolPanel(session: session, pool: pool), width: 300),
    );
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text('核对 6 位确认码'), findsOneWidget);
    expect(find.text('123456'), findsOneWidget);
    expect(find.text('对方设备：手机'), findsOneWidget);
    expect(find.text('等待双方核对'), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-pairing-continue')), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-pairing-switch')), findsNothing);
    expect(
      tester
          .widget<SynapButton>(find.byKey(const ValueKey('pool-join')))
          .onPressed,
      isNull,
    );
    expect(session.switches, isEmpty);

    await tester.tap(find.byKey(const ValueKey('pool-pairing-cancel')));
    await tester.pumpAndSettle();
    expect(pool.cancels, 1);
    expect(find.text('核对 6 位确认码'), findsNothing);
  });

  testWidgets('加入完成为加入方展示目标目录，确认后才切换新库', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(
      const PoolSnapshot(
        pairing: PoolPairing(
          state: 'complete',
          outgoing: false,
          peerName: '电脑',
          directory: '/tmp/joined-vault',
        ),
      ),
    );
    await tester.pumpWidget(
      _host(PoolPanel(session: session, pool: pool), width: 300),
    );
    await tester.pump();

    expect(find.text('已加入资料库'), findsOneWidget);
    expect(find.text('/tmp/joined-vault'), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-pairing-continue')), findsNothing);
    expect(session.switches, isEmpty);

    await tester.tap(find.byKey(const ValueKey('pool-pairing-switch')));
    await tester.pumpAndSettle();
    expect(pool.cancels, 1);
    expect(session.switches, [
      (mode: BackendMode.localFfi, directory: '/tmp/joined-vault'),
    ]);
  });

  testWidgets('加入完成但切换失败时保留错误提示', (tester) async {
    final session = _FakeSession()..switchFailure = '目标目录不可用';
    final pool = _FakeSyncPool(
      const PoolSnapshot(
        pairing: PoolPairing(
          state: 'complete',
          outgoing: false,
          peerName: '电脑',
          directory: '/tmp/joined-vault',
        ),
      ),
    );
    await tester.pumpWidget(
      _host(PoolPanel(session: session, pool: pool), width: 300),
    );
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('pool-pairing-switch')));
    await tester.pumpAndSettle();
    expect(session.switches, hasLength(1));
    expect(find.textContaining('目标目录不可用'), findsOneWidget);
    expect(find.textContaining('/tmp/joined-vault'), findsOneWidget);
    expect(find.textContaining('当前仍使用原资料库'), findsOneWidget);
  });

  testWidgets('邀请完成由邀请方确认关闭，错误状态可确认后重试', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(
      const PoolSnapshot(
        enabled: true,
        canInvite: true,
        pairing: PoolPairing(state: 'complete', outgoing: true, peerName: '平板'),
      ),
    );
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    expect(find.text('设备已加入'), findsOneWidget);
    expect(find.text('完成'), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-pairing-switch')), findsNothing);
    await tester.tap(find.byKey(const ValueKey('pool-pairing-cancel')));
    await tester.pumpAndSettle();
    expect(pool.cancels, 1);

    pool.setSnapshot(
      _snapshotWith(
        pool.snapshot,
        pairing: const PoolPairing(
          state: 'error',
          outgoing: true,
          peerName: '',
          message: '确认码不一致，配对已取消',
        ),
      ),
    );
    await tester.pump();
    expect(find.text('配对未完成'), findsOneWidget);
    expect(find.text('确认码不一致，配对已取消'), findsOneWidget);
    expect(find.text('知道了'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('pool-pairing-cancel')));
    await tester.pumpAndSettle();
    expect(pool.cancels, 2);
    expect(find.text('配对未完成'), findsNothing);
  });

  testWidgets('重新打开时已存在的配对状态可见并可继续', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(
      const PoolSnapshot(
        enabled: true,
        canInvite: true,
        pairing: PoolPairing(state: 'waiting', outgoing: true, peerName: '平板'),
      ),
    );
    await tester.pumpWidget(
      _host(PoolPanel(session: session, pool: pool), width: 300),
    );
    await tester.pump();

    expect(find.text('等待对方确认'), findsOneWidget);
    expect(find.text('对方设备：平板'), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-pairing-continue')), findsOneWidget);
    expect(find.byKey(const ValueKey('pool-pairing-cancel')), findsOneWidget);
  });

  testWidgets('同路径重开或更换控制器后旧对话框不会操作新池', (tester) async {
    final session = _FakeSession();
    final pool1 = _FakeSyncPool(_enabledSnapshot);
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool1)));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('pool-rename')));
    await tester.pumpAndSettle();
    session.reopenSamePath();
    final pool2 = _FakeSyncPool(_snapshotWith(_enabledSnapshot, name: '重开的设备'));
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool2)));
    await tester.pump();
    await tester.enterText(
      find.byKey(const ValueKey('pool-rename-field')),
      '不应保存到重开池',
    );
    await tester.tap(find.byKey(const ValueKey('pool-rename-save')));
    await tester.pumpAndSettle();
    expect(pool1.renames, isEmpty);
    expect(pool2.renames, isEmpty);

    await tester.tap(find.byKey(const ValueKey('pool-rename')));
    await tester.pumpAndSettle();
    final nextSession = _FakeSession(directory: '/tmp/vault');
    final pool3 = _FakeSyncPool(
      _snapshotWith(_enabledSnapshot, name: '另一会话设备'),
    );
    await tester.pumpWidget(
      _host(PoolPanel(session: nextSession, pool: pool3)),
    );
    await tester.pump();
    await tester.enterText(
      find.byKey(const ValueKey('pool-rename-field')),
      '不应保存到新控制器',
    );
    await tester.tap(find.byKey(const ValueKey('pool-rename-save')));
    await tester.pumpAndSettle();
    expect(pool2.renames, isEmpty);
    expect(pool3.renames, isEmpty);

    await tester.tap(find.byKey(const ValueKey('pool-pause')));
    await tester.pumpAndSettle();
    expect(pool3.pauses, [true]);
  });

  testWidgets('资料库切换后旧面板不再对旧池或新库执行动作', (tester) async {
    final session = _FakeSession();
    final pool = _FakeSyncPool(_enabledSnapshot);
    await tester.pumpWidget(_host(PoolPanel(session: session, pool: pool)));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('pool-rename')));
    await tester.pumpAndSettle();
    session.moveVault('/tmp/other');
    await tester.pump();
    await tester.enterText(
      find.byKey(const ValueKey('pool-rename-field')),
      '不应保存',
    );
    await tester.tap(find.byKey(const ValueKey('pool-rename-save')));
    await tester.pumpAndSettle();
    expect(pool.renames, isEmpty);

    await tester.tap(find.byKey(const ValueKey('pool-pause')));
    await tester.pump();
    expect(pool.pauses, isEmpty);
    expect(session.switches, isEmpty);
  });

  testWidgets('池错误与最新状态在窄、宽及明暗主题下都不溢出', (tester) async {
    final longName = '一个名字很长很长的家庭资料库副本用于检查换行与溢出处理';
    const directory =
        '/home/someone/Documents/Synap/joined-vault-with-a-very-long-name';
    final snapshot = PoolSnapshot(
      enabled: true,
      canInvite: true,
      name: longName,
      id: 'pool-0123456789abcdef0123456789abcdef',
      deviceId: 'device-0123456789abcdef0123456789abcdef',
      error: '同步服务暂不可用，请稍后重试',
      pairing: const PoolPairing(
        state: 'complete',
        outgoing: false,
        peerName: '另一台名字也很长的设备',
        message: '这是对方返回的安全说明',
        directory: directory,
      ),
      devices: const [
        PoolDevice(
          id: 'device-0123456789abcdef0123456789abcdef',
          name: '设备名字很长很长用于测试省略号与换行是否稳定',
          state: 'connecting',
          canInvite: true,
        ),
        PoolDevice(id: 'short', name: '手机', state: 'live'),
      ],
    );
    final session = _FakeSession();
    for (final width in const [280.0, 360.0, 500.0]) {
      for (final brightness in Brightness.values) {
        await tester.pumpWidget(
          _host(
            PoolPanel(session: session, pool: _FakeSyncPool(snapshot)),
            width: width,
            brightness: brightness,
          ),
        );
        await tester.pump();
        expect(
          tester.takeException(),
          isNull,
          reason: 'width=$width brightness=$brightness',
        );
      }
    }
  });

  testWidgets('窄布局完整呈现状态、错误重试与连接说明', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'live', url: _url, state: SyncPeer.live, enabled: true),
      SyncPeer(
        id: 'down',
        url: 'wss://relay.example.com/v1/sync/ws',
        state: SyncPeer.error,
        enabled: true,
        hasKey: true,
        message: '连接被拒绝：relay 未启动',
      ),
      SyncPeer(
        id: 'wait',
        url: 'ws://10.0.0.2:8787/v1/sync/ws',
        state: SyncPeer.retrying,
        enabled: true,
        retrySecs: 7,
      ),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers), width: 300));
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text('持久中继（可选）'), findsOneWidget);
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('错误'), findsOneWidget);
    expect(find.text('等待重试'), findsOneWidget);
    expect(find.text('连接被拒绝：relay 未启动'), findsOneWidget);
    expect(find.text('自动重试间隔：7 秒'), findsOneWidget);
    expect(find.text('添加同步对端'), findsOneWidget);
    expect(find.textContaining('一个 relay 实例只服务一个库'), findsOneWidget);
    expect(find.textContaining('中继只保存密文'), findsOneWidget);
    expect(find.textContaining('不含未应用的草稿'), findsOneWidget);
    expect(find.textContaining('已保存的聊天快照'), findsOneWidget);
    expect(find.textContaining('恢复完整备份'), findsNothing);
    expect(peers.refreshes, 1);
  });

  testWidgets('英文传输错误补充中文排查提示', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'auth',
        url: _url,
        state: SyncPeer.error,
        enabled: true,
        message: 'HTTP 401 Unauthorized',
      ),
      SyncPeer(
        id: 'path',
        url: _url,
        state: SyncPeer.error,
        enabled: true,
        message: 'HTTP 404 Not Found',
      ),
      SyncPeer(
        id: 'vault',
        url: _url,
        state: SyncPeer.retrying,
        enabled: true,
        message: 'relay did not accept all frames',
        retrySecs: 5,
      ),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers), width: 360));
    await tester.pump();

    expect(find.text('提示：密钥校验失败：请检查 relay API Key 是否正确。'), findsOneWidget);
    expect(find.text('提示：地址可能不对：relay 同步端点通常为 /v1/sync/ws。'), findsOneWidget);
    expect(find.textContaining('请确认两端使用同一份库的内容密钥'), findsOneWidget);
  });

  testWidgets('中继连接恢复后原位替换错误状态', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'r', url: _url, enabled: true, state: SyncPeer.retrying),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));
    expect(find.text('等待重试'), findsOneWidget);
    peers._peers[0] = const SyncPeer(
      id: 'r',
      url: _url,
      enabled: true,
      state: SyncPeer.live,
    );
    peers.connected();
    await tester.pump();
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('等待重试'), findsNothing);
  });

  testWidgets('添加对端规范化地址并传递密钥', (tester) async {
    final peers = _FakeSyncPeers();
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byKey(const ValueKey('sync-add')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), '127.0.0.1:8787');
    await tester.enterText(find.byType(TextField).at(1), 'relay-secret');
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();

    expect(peers.saves, hasLength(1));
    expect(peers.saves.single.id, isNull);
    expect(peers.saves.single.url, _url);
    expect(peers.saves.single.apiKey, 'relay-secret');
    expect(find.text(_url), findsOneWidget);
  });

  testWidgets('HTTP 地址在保存前被拒绝', (tester) async {
    final peers = _FakeSyncPeers();
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byKey(const ValueKey('sync-add')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byType(TextField).at(0),
      'http://127.0.0.1:8790',
    );
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();

    expect(peers.saves, isEmpty);
    expect(find.textContaining('只支持 ws:// 或 wss://'), findsOneWidget);
  });

  testWidgets('编辑留空保持密钥，改地址必须重输或清除', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'peer-1',
        url: _url,
        state: SyncPeer.live,
        enabled: true,
        hasKey: true,
      ),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    Future<void> openEditor() async {
      await tester.tap(find.byKey(const ValueKey('sync-edit-peer-1')));
      await tester.pumpAndSettle();
    }

    // 地址不变、密钥留空：保持原密钥。
    await openEditor();
    expect(find.byType(SynapCheckbox), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();
    expect(peers.saves.single.apiKey, isNull);
    expect(find.text(_url), findsOneWidget);

    // 换地址但密钥留空：拒绝保存，不把旧密钥转到新地址。
    await openEditor();
    await tester.enterText(
      find.byType(TextField).at(0),
      'ws://127.0.0.1:8788/v1/sync/ws',
    );
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();
    expect(peers.saves, hasLength(1));
    expect(find.text('地址已变更：请重新输入 API Key，或勾选「清除已保存的密钥」后再保存。'), findsOneWidget);

    // 重新输入密钥后允许保存。
    await tester.enterText(find.byType(TextField).at(1), 'new-secret');
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();
    expect(peers.saves, hasLength(2));
    expect(peers.saves.last.apiKey, 'new-secret');
    expect(peers.saves.last.url, 'ws://127.0.0.1:8788/v1/sync/ws');
  });

  testWidgets('显式勾选清除已保存密钥', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'peer-1',
        url: _url,
        state: SyncPeer.live,
        enabled: true,
        hasKey: true,
      ),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byKey(const ValueKey('sync-edit-peer-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byType(SynapCheckbox));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();

    expect(peers.saves.single.apiKey, '');
  });

  testWidgets('开关暂停与恢复', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'peer-1', url: _url, state: SyncPeer.live, enabled: true),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byType(SynapSwitch));
    await tester.pump();
    expect(peers.enabledChanges.last, (id: 'peer-1', enabled: false));
    expect(find.text('已暂停'), findsWidgets);

    await tester.tap(find.byType(SynapSwitch));
    await tester.pump();
    expect(peers.enabledChanges.last, (id: 'peer-1', enabled: true));
  });

  testWidgets('重连可用，移除需要确认', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'peer-1',
        url: _url,
        state: SyncPeer.error,
        enabled: true,
        message: '连接失败',
      ),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byKey(const ValueKey('sync-reconnect-peer-1')));
    await tester.pump();
    expect(peers.reconnected, ['peer-1']);

    await tester.tap(find.byKey(const ValueKey('sync-remove-peer-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('sync-cancel-remove')));
    await tester.pumpAndSettle();
    expect(peers.removed, isEmpty);

    await tester.tap(find.byKey(const ValueKey('sync-remove-peer-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('sync-confirm-remove')));
    await tester.pumpAndSettle();
    expect(peers.removed, ['peer-1']);
    expect(find.textContaining('尚未配置同步对端'), findsOneWidget);
  });

  testWidgets('对话框打开时对端被移除则拒绝保存', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'peer-1', url: _url, state: SyncPeer.live, enabled: true),
    ]);
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byKey(const ValueKey('sync-edit-peer-1')));
    await tester.pumpAndSettle();
    await peers.remove('peer-1');
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pump();

    expect(peers.saves, isEmpty);
    expect(find.text('该同步对端已被移除，请关闭后刷新列表。'), findsOneWidget);
  });

  testWidgets('编辑时控制器变为忙碌则阻止提交', (tester) async {
    final peers = _FakeSyncPeers();
    await tester.pumpWidget(_host(SyncPeerPanel(peers: peers)));

    await tester.tap(find.byKey(const ValueKey('sync-add')));
    await tester.pumpAndSettle();
    peers.busy = true;
    peers.notifyListeners();
    await tester.pump();
    await tester.enterText(find.byType(TextField).at(0), _url);
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pump();

    expect(peers.saves, isEmpty);
    expect(find.text('正在处理其他同步操作，请稍后重试。'), findsOneWidget);
  });
}
