import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/sync_peers.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';

/// 按脚本回答的同步资料库。每条命令记进 [calls]，状态由测试摆出来。
class FakePool extends SyncPool {
  FakePool([this._snapshot = const PoolSnapshot()]);

  PoolSnapshot _snapshot;
  final List<String> calls = [];

  /// 下一条命令以这个原因失败。
  String? failNext;

  /// 设了以后，命令停在这里直到测试放行。
  Completer<void>? gate;
  String invitation = 'synap2:one-time-secret';

  @override
  bool busy = false;

  @override
  bool loaded = true;

  @override
  SyncTrouble? trouble;

  @override
  PoolSnapshot get snapshot => _snapshot;

  @override
  String suggestedName = '书房电脑';

  @override
  String suggestCopyPath() => '/vaults/copy-${calls.length}';

  void show(PoolSnapshot next) {
    _snapshot = next;
    notifyListeners();
  }

  void pairing(PoolPairing? pairing) => show(withPairing(_snapshot, pairing));

  Future<void> _command(String call, [void Function()? apply]) async {
    calls.add(call);
    busy = true;
    notifyListeners();
    await gate?.future;
    busy = false;
    if (failNext case final code?) {
      failNext = null;
      notifyListeners();
      throw SyncTrouble(code);
    }
    apply?.call();
    notifyListeners();
  }

  @override
  Future<void> refresh() async => calls.add('refresh');

  @override
  Future<void> pause(bool paused) => _command('pause $paused');

  @override
  Future<void> rename(String name) => _command('rename $name');

  @override
  Future<void> reconnect() => _command('reconnect');

  @override
  Future<String> invite({required bool allowInvite, String? name}) async {
    await _command('invite allow=$allowInvite name=$name');
    pairing(
      PoolPairing(
        step: PairingStep.inviting,
        outgoing: true,
        expiresAt: DateTime.now().add(const Duration(minutes: 5)),
      ),
    );
    return invitation;
  }

  @override
  Future<void> join({
    required String invitation,
    required String name,
    required String directory,
  }) => _command(
    'join name=$name directory=$directory',
    () =>
        pairing(const PoolPairing(step: PairingStep.joining, outgoing: false)),
  );

  @override
  Future<void> confirm(String code) => _command('confirm $code');

  @override
  Future<void> cancel() => _command('cancel', () => pairing(null));

  @override
  Future<void> dismiss(String id) => _command('dismiss $id');
}

PoolSnapshot withPairing(PoolSnapshot from, PoolPairing? pairing) =>
    PoolSnapshot(
      enabled: from.enabled,
      paused: from.paused,
      canInvite: from.canInvite,
      name: from.name,
      id: from.id,
      deviceId: from.deviceId,
      network: from.network,
      trouble: from.trouble,
      devices: from.devices,
      pairing: pairing,
    );

/// 一份开着同步的资料库，里面有这些别的设备。
PoolSnapshot poolWith(
  List<PoolDevice> devices, {
  bool paused = false,
  bool canInvite = true,
  String? trouble,
}) => PoolSnapshot(
  enabled: true,
  paused: paused,
  canInvite: canInvite,
  name: 'Desk',
  id: 'pool-0123456789abcdef',
  deviceId: 'self-0123456789abcdef',
  network: paused ? PoolNetwork.off : PoolNetwork.listening,
  trouble: trouble,
  devices: devices,
);

final DateTime noon = DateTime(2026, 12, 25, 12, 30);

PoolReceipt receipt({int behind = 0, bool exact = true}) =>
    (at: noon, behind: behind, exact: exact);

PoolDevice alignedPhone() => PoolDevice(
  id: 'phone',
  name: 'Phone',
  contact: PoolContact.present,
  canInvite: true,
  lastSeen: noon,
  exchange: (stage: ExchangeStage.settled, progress: null),
  receipt: receipt(),
);

PoolDevice absentLaptop({int behind = 3, bool exact = true}) => PoolDevice(
  id: 'laptop',
  name: 'Laptop',
  contact: PoolContact.away,
  lastSeen: noon,
  receipt: receipt(behind: behind, exact: exact),
);

/// 只记下别人叫它做了什么的中继列表。
class FakeRelays extends SyncPeers {
  FakeRelays([List<SyncPeer> peers = const []]) : _peers = [...peers];

  final List<SyncPeer> _peers;
  final List<String> calls = [];
  String? failNext;

  @override
  bool busy = false;

  @override
  SyncTrouble? error;

  @override
  List<SyncPeer> get peers => List.unmodifiable(_peers);

  void show(List<SyncPeer> next) {
    _peers
      ..clear()
      ..addAll(next);
    notifyListeners();
  }

  Future<void> _command(String call, [void Function()? apply]) async {
    calls.add(call);
    if (failNext case final code?) {
      failNext = null;
      throw SyncTrouble(code);
    }
    apply?.call();
    notifyListeners();
  }

  @override
  Future<void> refresh() async => calls.add('refresh');

  @override
  Future<void> save({String? id, required String url, String? apiKey}) =>
      _command('save id=$id url=$url key=$apiKey');

  @override
  Future<void> setEnabled(String id, bool enabled) =>
      _command('enable $id $enabled');

  @override
  Future<void> remove(String id) =>
      _command('remove $id', () => _peers.removeWhere((p) => p.id == id));

  @override
  Future<void> reconnect(String id) => _command('reconnect $id');
}

/// 只有同步这一面的本地后端。
class FakeSyncBackend extends Fake
    implements SynapBackend, SyncPoolHost, SyncPeerHost {
  FakeSyncBackend({FakePool? pool, FakeRelays? relays})
    : syncPool = pool ?? FakePool(),
      syncPeers = relays ?? FakeRelays();

  @override
  final FakePool syncPool;

  @override
  final FakeRelays syncPeers;
  int wakes = 0;

  @override
  void wakeSync() => wakes++;

  @override
  Future<void> close() async {}
}

/// 不真的连接，只让界面看到想要的会话状态。
class FakeSession extends LiveSessionController {
  FakeSession({SynapBackend? backend, BackendMode mode = BackendMode.localFfi})
    : _shown = backend,
      _shownMode = mode,
      super(initialNodeUrl: '', initialMode: mode, autoConnect: false);

  SynapBackend? _shown;
  final BackendMode _shownMode;
  int _shownGeneration = 0;
  bool isConnecting = false;
  String? switchFailure;
  final List<String?> opened = [];

  @override
  BackendMode get mode => _shownMode;

  @override
  SynapBackend? get backend => _shown;

  @override
  bool get connecting => isConnecting;

  @override
  int get generation => _shownGeneration;

  /// 换成另一份资料库。
  void replace(SynapBackend? backend) {
    _shown = backend;
    _shownGeneration++;
    notifyListeners();
  }

  @override
  Future<void> switchMode(
    BackendMode next, {
    String? nodeUrl,
    String? localVaultDir,
    String? workspaceName,
  }) async {
    opened.add(localVaultDir);
    if (switchFailure case final failure?) throw StateError(failure);
    _shownGeneration++;
    notifyListeners();
  }
}

Widget syncHost(
  Widget child, {
  double width = 500,
  Brightness brightness = Brightness.light,
}) => MaterialApp(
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
