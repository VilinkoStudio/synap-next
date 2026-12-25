import 'dart:async';
import 'dart:convert';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/sync_peers.dart';
import 'package:synap_client/backend/sync_peers_io.dart';

class _Call {
  const _Call(this.action, {this.id, this.url, this.apiKey});

  final String action;
  final String? id;
  final String? url;
  final String? apiKey;
}

class _FakeBridge {
  final List<_Call> calls = <_Call>[];
  final Map<String, Map<String, dynamic>> active =
      <String, Map<String, dynamic>>{};
  Object? failNext;
  bool failStarts = false;
  Completer<void>? gate;
  String nextState = 'connecting';

  Future<String> call({
    required String session,
    required String action,
    String? id,
    String? url,
    String? apiKey,
  }) async {
    calls.add(_Call(action, id: id, url: url, apiKey: apiKey));
    final waiting = gate;
    if (waiting != null) await waiting.future;
    final failure = failNext;
    if (failure != null) {
      failNext = null;
      throw failure;
    }
    if (failStarts && action == 'start') {
      throw StateError('relay offline');
    }
    switch (action) {
      case 'start':
        if (id == null || url == null) {
          throw StateError('start requires id and url');
        }
        active[id] = <String, dynamic>{'state': nextState};
        break;
      case 'stop':
        if (id != null) active.remove(id);
        break;
      case 'status':
        break;
      default:
        throw StateError('unknown action $action');
    }
    return jsonEncode({'peers': active});
  }
}

class _UnavailableStorage extends FlutterSecureStorage {
  const _UnavailableStorage();

  @override
  Future<String?> read({
    required String key,
    AppleOptions? iOptions,
    AndroidOptions? aOptions,
    LinuxOptions? lOptions,
    WebOptions? webOptions,
    AppleOptions? mOptions,
    WindowsOptions? wOptions,
  }) => Future<String?>.error(StateError('keyring unavailable'));

  @override
  Future<void> write({
    required String key,
    required String? value,
    AppleOptions? iOptions,
    AndroidOptions? aOptions,
    LinuxOptions? lOptions,
    WebOptions? webOptions,
    AppleOptions? mOptions,
    WindowsOptions? wOptions,
  }) => Future<void>.error(StateError('keyring unavailable'));

  @override
  Future<void> delete({
    required String key,
    AppleOptions? iOptions,
    AndroidOptions? aOptions,
    LinuxOptions? lOptions,
    WebOptions? webOptions,
    AppleOptions? mOptions,
    WindowsOptions? wOptions,
  }) => Future<void>.error(StateError('keyring unavailable'));
}

Future<SyncPeersController> _open(
  _FakeBridge bridge, {
  String path = '/vaults/primary',
  String device = 'device-primary',
  String session = 'session-primary',
}) => SyncPeersController.open(
  vaultPath: path,
  deviceId: device,
  session: session,
  bridgeCall: bridge.call,
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUp(() {
    SharedPreferences.setMockInitialValues({});
    FlutterSecureStorage.setMockInitialValues({});
  });

  test('裸主机补全 ws 与标准路径，危险地址在保存前被拒绝', () async {
    expect(
      normalizeSyncUrl('relay.example.com'),
      'ws://relay.example.com/v1/sync/ws',
    );
    expect(
      normalizeSyncUrl('relay.example.com:8787'),
      'ws://relay.example.com:8787/v1/sync/ws',
    );
    expect(
      normalizeSyncUrl('wss://relay.example.com'),
      'wss://relay.example.com/v1/sync/ws',
    );
    expect(
      normalizeSyncUrl('ws://relay.example.com/custom'),
      'ws://relay.example.com/custom',
    );
    for (final bad in <String>[
      '',
      'relay example.com',
      'https://relay.example.com',
      'ws://user:pass@relay.example.com',
      'wss://relay.example.com/v1/sync/ws?token=secret',
      'wss://relay.example.com/v1/sync/ws#fragment',
    ]) {
      expect(
        () => normalizeSyncUrl(bad),
        throwsA(isA<SyncTrouble>()),
        reason: bad,
      );
    }

    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'wss://relay.example.com');
    expect(peers.peers.single.url, 'wss://relay.example.com/v1/sync/ws');
    expect(bridge.calls.single.action, 'start');
    expect(bridge.calls.single.url, 'wss://relay.example.com/v1/sync/ws');
    expect(bridge.calls.single.apiKey, isNull);

    await expectLater(
      peers.save(url: 'wss://relay.example.com/'),
      throwsA(isA<SyncTrouble>()),
    );
    await expectLater(
      peers.save(url: 'http://relay.example.com'),
      throwsA(isA<SyncTrouble>()),
    );
    expect(peers.peers, hasLength(1));
    expect(bridge.calls.where((call) => call.action == 'start'), hasLength(1));
  });

  test('偏好按库路径与设备 ID 隔离，重新打开可恢复并重连', () async {
    final bridge = _FakeBridge();
    final first = await _open(bridge);
    await first.save(url: 'relay.example.com', apiKey: 'first-secret');
    final id = first.peers.single.id;
    expect(first.peers.single.hasKey, isTrue);

    final preferences = await SharedPreferences.getInstance();
    final raw = preferences
        .getKeys()
        .map(preferences.get)
        .whereType<String>()
        .join('\n');
    expect(raw, isNot(contains('first-secret')));
    final secure = await const FlutterSecureStorage().readAll();
    expect(secure.values, contains('first-secret'));

    final otherPath = await _open(bridge, path: '/vaults/copy');
    expect(otherPath.peers, isEmpty);
    expect(otherPath.error, isNull);
    final otherDevice = await _open(bridge, device: 'device-copy');
    expect(otherDevice.peers, isEmpty);

    bridge.calls.clear();
    final reopened = await _open(bridge, session: 'session-next');
    expect(reopened.peers.single.id, id);
    expect(reopened.peers.single.hasKey, isTrue);
    expect(reopened.peers.single.state, SyncPeer.connecting);
    expect(bridge.calls, isEmpty);

    await reopened.restoreEnabled();
    expect(bridge.calls.single.action, 'start');
    expect(bridge.calls.single.apiKey, 'first-secret');
    expect(reopened.peers.single.state, SyncPeer.connecting);
  });

  test('换地址不会静默转发旧密钥，显式 null/空串语义正确', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.one', apiKey: 'alpha-secret');
    final id = peers.peers.single.id;

    await peers.save(id: id, url: 'relay.one');
    expect(peers.peers.single.hasKey, isTrue);
    expect(bridge.calls.last.apiKey, 'alpha-secret');

    await peers.save(id: id, url: 'relay.two');
    expect(peers.peers.single.hasKey, isFalse);
    expect(bridge.calls.last.url, 'ws://relay.two/v1/sync/ws');
    expect(bridge.calls.last.apiKey, '');
    final secure = await const FlutterSecureStorage().readAll();
    expect(secure.values, isNot(contains('alpha-secret')));

    await peers.save(id: id, url: 'relay.two', apiKey: 'beta-secret');
    expect(peers.peers.single.hasKey, isTrue);
    expect(bridge.calls.last.apiKey, 'beta-secret');

    await peers.save(id: id, url: 'relay.two', apiKey: '');
    expect(peers.peers.single.hasKey, isFalse);
    expect(bridge.calls.last.apiKey, '');
    final cleared = await const FlutterSecureStorage().readAll();
    expect(cleared.values, isNot(contains('beta-secret')));
  });

  test('暂停、启用、重连与删除同步持久化和原生动作', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.example.com', apiKey: 'secret-key');
    final id = peers.peers.single.id;

    await peers.setEnabled(id, false);
    expect(peers.peers.single.enabled, isFalse);
    expect(peers.peers.single.state, SyncPeer.paused);
    expect(bridge.calls.last.action, 'stop');

    await expectLater(peers.reconnect(id), throwsA(isA<SyncTrouble>()));

    await peers.setEnabled(id, true);
    expect(peers.peers.single.enabled, isTrue);
    expect(peers.peers.single.state, SyncPeer.connecting);
    expect(bridge.calls.last.action, 'start');
    expect(bridge.calls.last.apiKey, 'secret-key');

    final pausedAgain = await _open(bridge);
    await pausedAgain.setEnabled(id, false);
    expect(pausedAgain.peers.single.enabled, isFalse);
    final restored = await _open(bridge);
    bridge.calls.clear();
    await restored.restoreEnabled();
    expect(restored.peers.single.enabled, isFalse);
    expect(bridge.calls, isEmpty);

    await restored.setEnabled(id, true);
    await restored.remove(id);
    expect(restored.peers, isEmpty);
    expect(bridge.calls.last.action, 'stop');
    final reopened = await _open(bridge);
    expect(reopened.peers, isEmpty);
    final secure = await const FlutterSecureStorage().readAll();
    expect(secure.values, isNot(contains('secret-key')));
  });

  test('状态按字段读出来，刷新失败不清空已显示的', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.example.com');
    final id = peers.peers.single.id;

    bridge.active[id] = <String, dynamic>{
      'state': 'live',
      'durable': false,
      'aligned': {'at': 5000, 'behind': 0},
    };
    await peers.refresh();
    var relay = peers.peers.single;
    expect(relay.state, SyncPeer.live);
    expect(relay.durable, isFalse);
    expect(relay.alignedAt, DateTime.fromMillisecondsSinceEpoch(5000));
    expect(relay.behind, 0);
    expect(relay.trouble, isNull);

    bridge.active[id] = <String, dynamic>{
      'state': 'retrying',
      'trouble': 'unreachable',
      'retry_at': 9000,
      'durable': false,
      'aligned': {'at': 5000, 'behind': 3},
    };
    await peers.refresh();
    relay = peers.peers.single;
    expect(relay.state, SyncPeer.retrying);
    expect(relay.trouble, 'unreachable');
    expect(relay.behind, 3);
    expect(peers.error, isNull);

    bridge.failNext = StateError('relay status unavailable');
    await peers.refresh();
    expect(peers.error, const SyncTrouble(SyncTrouble.unavailable));
    expect(peers.peers.single.state, SyncPeer.retrying);

    // 后台任务没了要说出来，不能一直显示上一次的状态。
    bridge.active[id] = <String, dynamic>{'state': 'stopped'};
    await peers.refresh();
    expect(peers.error, isNull);
    expect(peers.peers.single.state, SyncPeer.error);
    expect(peers.peers.single.trouble, SyncTrouble.stopped);
  });

  test('并发的保存串行执行，恢复失败不阻塞打开库', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    final first = peers.save(url: 'relay.one');
    final second = peers.save(url: 'relay.two');
    await Future.wait(<Future<void>>[first, second]);
    expect(peers.peers, hasLength(2));
    expect(bridge.calls.where((call) => call.action == 'start'), hasLength(2));

    final gate = Completer<void>();
    bridge.gate = gate;
    final pending = peers.save(url: 'relay.three');
    await Future<void>.delayed(Duration.zero);
    expect(peers.busy, isTrue);
    gate.complete();
    await pending;
    expect(peers.busy, isFalse);
    expect(peers.peers, hasLength(3));

    bridge.failStarts = true;
    final reopened = await _open(bridge);
    await reopened.restoreEnabled();
    expect(reopened.peers, hasLength(3));
    expect(
      reopened.peers.every((peer) => peer.state == SyncPeer.error),
      isTrue,
    );
    expect(reopened.error, isNotNull);
  });

  test('没有密钥时不要求系统密钥库，写入密钥失败不会落盘', () async {
    final bridge = _FakeBridge();
    final peers = await SyncPeersController.open(
      vaultPath: '/vaults/locked',
      deviceId: 'device-locked',
      session: 'session-locked',
      bridgeCall: bridge.call,
      storage: const _UnavailableStorage(),
    );
    await peers.save(url: 'relay.example.com');
    expect(peers.peers.single.hasKey, isFalse);
    expect(peers.peers.single.state, SyncPeer.connecting);

    await expectLater(
      peers.save(url: 'relay.two', apiKey: 'secret-key'),
      throwsA(isA<SyncTrouble>()),
    );
    expect(peers.peers, hasLength(1));
    expect(peers.peers.single.url, 'ws://relay.example.com/v1/sync/ws');

    final reopened = await SyncPeersController.open(
      vaultPath: '/vaults/locked',
      deviceId: 'device-locked',
      session: 'session-locked-2',
      bridgeCall: bridge.call,
      storage: const _UnavailableStorage(),
    );
    bridge.calls.clear();
    await reopened.restoreEnabled();
    expect(bridge.calls.single.action, 'start');
    expect(reopened.peers.single.state, SyncPeer.connecting);
  });

  test('丢失的安全密钥仍允许清除、替换和移除', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.example.com', apiKey: 'lost-key');
    final id = peers.peers.single.id;

    FlutterSecureStorage.setMockInitialValues({});
    await peers.save(id: id, url: 'relay.example.com', apiKey: 'replacement');
    expect(peers.peers.single.hasKey, isTrue);

    FlutterSecureStorage.setMockInitialValues({});
    await peers.save(id: id, url: 'relay.example.com', apiKey: '');
    expect(peers.peers.single.hasKey, isFalse);

    await peers.save(id: id, url: 'relay.example.com', apiKey: 'again');
    FlutterSecureStorage.setMockInitialValues({});
    await peers.remove(id);
    expect(peers.peers, isEmpty);
    expect(bridge.calls.last.action, 'stop');
  });

  test('释放后的控制器不再发起变更或刷新', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.example.com');
    final id = peers.peers.single.id;
    final calls = bridge.calls.length;
    peers.dispose();

    await expectLater(
      peers.save(url: 'relay.two'),
      throwsA(isA<SyncTrouble>()),
    );
    await expectLater(peers.setEnabled(id, false), throwsA(isA<SyncTrouble>()));
    await peers.refresh();
    expect(bridge.calls, hasLength(calls));
  });

  test('刷新成功不会抹掉加载失败', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.example.com');
    final preferences = await SharedPreferences.getInstance();
    final key = preferences.getKeys().singleWhere(
      (value) => value.startsWith('synap.sync.peers.v1.'),
    );
    await preferences.setString(key, 'not-json');

    final reopened = await _open(bridge);
    expect(reopened.error, isNotNull);
    await reopened.refresh();
    expect(reopened.error?.code, SyncTrouble.preferences);
  });

  test('损坏的偏好退化为空列表并给出可显示错误', () async {
    final bridge = _FakeBridge();
    final peers = await _open(bridge);
    await peers.save(url: 'relay.example.com');
    final preferences = await SharedPreferences.getInstance();
    final key = preferences.getKeys().singleWhere(
      (value) => value.startsWith('synap.sync.peers.v1.'),
    );
    await preferences.setString(key, 'not-json');

    final reopened = await _open(bridge);
    expect(reopened.peers, isEmpty);
    expect(reopened.error?.code, SyncTrouble.preferences);
  });
}
