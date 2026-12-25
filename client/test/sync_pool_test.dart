import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/store/ui_settings.dart';

import 'sync_fakes.dart';

/// `synap-pool` 的 `status.rs` 给出的形状。
Map<String, Object?> _pool([Map<String, Object?> more = const {}]) => {
  'as_of': 1766600000000,
  'enabled': true,
  'paused': false,
  'can_invite': true,
  'name': 'Desk',
  'device_id': 'device-a',
  'id': 'pool-a',
  'network': 'listening',
  'trouble': null,
  'devices': <Object?>[],
  'pairing': null,
  ...more,
};

String _reply([Map<String, Object?> more = const {}, String? invitation]) =>
    jsonEncode({'pool': _pool(more), 'invitation': ?invitation});

String _action(String request) =>
    (jsonDecode(request) as Map)['action'] as String;

Object _envelope(String code) => jsonEncode({
  'error': {'code': code},
});

Future<SyncTrouble> _troubleOf(Future<void> Function() command) async {
  try {
    await command();
  } on SyncTrouble catch (trouble) {
    return trouble;
  }
  fail('应当失败');
}

SyncPoolController _controller(FutureOr<String> Function(String) call) {
  final pool = SyncPoolController(call: (request) async => call(request));
  addTearDown(pool.dispose);
  return pool;
}

void main() {
  group('读懂内核给的状态', () {
    test('联系、交换、收据、配对各是各的字段', () async {
      final pool = _controller(
        (_) => _reply({
          'devices': [
            {
              'id': 'b',
              'name': 'Laptop',
              'can_invite': true,
              'contact': 'present',
              'last_seen': 1000,
              'retry_at': null,
              'exchange': {'stage': 'sending', 'done': 3, 'total': 8},
              'receipt': {'at': 900, 'behind': 5, 'exact': true},
              'trouble': null,
            },
            {
              'id': 'c',
              'name': 'Phone',
              'can_invite': false,
              'contact': 'never',
              'last_seen': null,
              'retry_at': 5000,
              'exchange': null,
              'receipt': null,
              'trouble': 'version',
            },
            {
              'id': 'd',
              'name': 'Tablet',
              'contact': 'granted',
              'granted_at': 700,
            },
          ],
          'pairing': {
            'state': 'copying',
            'outgoing': true,
            'peer_name': 'Tablet',
            'code': null,
            'directory': null,
            'expires_at': null,
            'progress': {'done': 1, 'total': 4},
            'trouble': null,
          },
        }),
      );
      expect(pool.loaded, isFalse);
      await pool.refresh();
      expect(pool.loaded, isTrue);

      final [laptop, phone, tablet] = pool.snapshot.devices;
      expect(laptop.contact, PoolContact.present);
      expect(laptop.exchange, (
        stage: ExchangeStage.sending,
        progress: (done: 3, total: 8),
      ));
      expect(laptop.receipt, (
        at: DateTime.fromMillisecondsSinceEpoch(900),
        behind: 5,
        exact: true,
      ));
      expect(phone.contact, PoolContact.never);
      expect(phone.lastSeen, isNull);
      expect(phone.trouble, 'version');
      expect(tablet.contact, PoolContact.granted);
      expect(tablet.grantedAt, DateTime.fromMillisecondsSinceEpoch(700));
      expect(pool.snapshot.network, PoolNetwork.listening);
      expect(pool.snapshot.pairing!.step, PairingStep.copying);
      expect(pool.snapshot.pairing!.progress, (done: 1, total: 4));
    });

    test('数不出来就没有进度，不认识的设备状态不硬猜', () async {
      final pool = _controller(
        (_) => _reply({
          'devices': [
            {
              'id': 'b',
              'name': 'Laptop',
              'contact': 'present',
              'exchange': {'stage': 'receiving', 'done': 9, 'total': 0},
            },
            {'id': 'c', 'name': 'Newer', 'contact': 'teleporting'},
            {'name': 'no id', 'contact': 'away'},
          ],
          'pairing': {'state': 'something new', 'outgoing': false},
        }),
      );
      await pool.refresh();
      expect(pool.snapshot.devices.single.exchange, (
        stage: ExchangeStage.receiving,
        progress: null,
      ));
      expect(pool.snapshot.pairing, isNull);
    });
  });

  group('一条队列', () {
    test('命令按先后执行，迟到的状态不会盖掉更新的', () async {
      final gates = [Completer<String>(), Completer<String>()];
      final seen = <String>[];
      final pool = _controller((request) {
        seen.add(_action(request));
        return gates[seen.length - 1].future;
      });
      final looking = pool.refresh();
      final renaming = pool.rename('New');
      await pumpEventQueue();
      // 前一个没有答复之前，后一个不发。
      expect(seen, ['status']);
      expect(pool.busy, isTrue);
      gates[0].complete(_reply({'name': 'Old'}));
      await looking;
      gates[1].complete(_reply({'name': 'New'}));
      await renaming;
      expect(seen, ['status', 'rename']);
      expect(pool.snapshot.name, 'New');
      expect(pool.busy, isFalse);
    });

    test('还没开始的刷新合成一次，进行中的变化会再看一次', () async {
      var asked = 0;
      final first = Completer<String>();
      final pool = _controller((_) {
        asked++;
        return asked == 1 ? first.future : _reply({'name': 'Second'});
      });
      final one = pool.refresh();
      final two = pool.refresh();
      expect(identical(one, two), isTrue);
      await pumpEventQueue();
      expect(asked, 1);
      final three = pool.refresh();
      final four = pool.refresh();
      expect(identical(three, four), isTrue);
      first.complete(_reply({'name': 'First'}));
      await Future.wait([one, two, three, four]);
      expect(asked, 2);
      expect(pool.snapshot.name, 'Second');
    });

    test('内容没变就不惊动界面，重试时刻不算变化', () async {
      var retryAt = 1000;
      final pool = _controller(
        (_) => _reply({
          'as_of': retryAt,
          'devices': [
            {
              'id': 'b',
              'name': 'Laptop',
              'contact': 'away',
              'retry_at': retryAt,
            },
          ],
        }),
      );
      await pool.refresh();
      var told = 0;
      pool.addListener(() => told++);
      retryAt = 2000;
      await pool.refresh();
      expect(told, 0);
    });

    test('关库以后不再发命令，迟到的回答也不落地', () async {
      final gate = Completer<String>();
      final pool = SyncPoolController(call: (_) => gate.future);
      final looking = pool.refresh();
      await pumpEventQueue();
      pool.dispose();
      gate.complete(_reply({'name': 'Late'}));
      await looking;
      expect(pool.snapshot.name, '');
      expect((await _troubleOf(pool.reconnect)).code, SyncTrouble.closed);
    });
  });

  group('出错', () {
    test('命令失败只告诉发命令的人，不留在共享状态里', () async {
      final pool = _controller(
        (request) => _action(request) == 'status'
            ? _reply()
            : throw _envelope('no_invite_right'),
      );
      await pool.refresh();
      final trouble = await _troubleOf(() => pool.invite(allowInvite: false));
      expect(trouble.code, 'no_invite_right');
      expect(pool.trouble, isNull);
      expect(pool.busy, isFalse);
      expect(pool.snapshot.enabled, isTrue);
    });

    test('刷新失败留下原因和上次的状态，恢复后消失', () async {
      var broken = false;
      final pool = _controller(
        (_) => broken ? throw _envelope('storage') : _reply(),
      );
      await pool.refresh();
      broken = true;
      await pool.refresh();
      expect(pool.trouble, const SyncTrouble('storage'));
      expect(pool.snapshot.name, 'Desk');
      broken = false;
      await pool.refresh();
      expect(pool.trouble, isNull);
    });

    test('认不出来的失败只剩代码，原文不外传', () async {
      const secret = 'synap2:very-secret';
      for (final raw in <Object>[
        StateError('open /home/me/vault: $secret'),
        'PanicException($secret)',
        jsonEncode({
          'error': {'code': '邀请 $secret 无效'},
        }),
        jsonEncode({
          'error': {'message': secret},
        }),
      ]) {
        final pool = _controller((_) => throw raw);
        final trouble = await _troubleOf(
          () => pool.join(invitation: secret, name: 'P', directory: '/v'),
        );
        expect(trouble.code, SyncTrouble.unavailable);
        expect('$trouble ${pool.snapshot}', isNot(contains(secret)));
      }
    });

    test('不是约定形状的回答', () async {
      for (final raw in ['not json', '[]', '{"pool":[]}', '{}']) {
        final pool = _controller((_) => raw);
        await pool.refresh();
        expect(pool.trouble?.code, SyncTrouble.badData, reason: raw);
        expect(pool.loaded, isFalse);
      }
    });
  });

  group('命令', () {
    test('按约定的名字和参数发出去', () async {
      final sent = <Object?>[];
      final pool = _controller((request) {
        sent.add(jsonDecode(request));
        return _reply(const {}, 'synap2:text');
      });
      await pool.pause(true);
      await pool.rename('Desk');
      await pool.reconnect();
      await pool.invite(allowInvite: true, name: 'Desk');
      await pool.invite(allowInvite: false);
      await pool.join(invitation: 'synap2:x', name: 'Phone', directory: '/v');
      await pool.confirm('012345');
      await pool.cancel();
      await pool.dismiss('b');
      expect(sent, [
        {'action': 'pause', 'paused': true},
        {'action': 'rename', 'name': 'Desk'},
        {'action': 'reconnect'},
        {'action': 'invite', 'allow_invite': true, 'name': 'Desk'},
        {'action': 'invite', 'allow_invite': false},
        {
          'action': 'join',
          'invitation': 'synap2:x',
          'name': 'Phone',
          'directory': '/v',
        },
        {'action': 'confirm', 'code': '012345'},
        {'action': 'cancel'},
        {'action': 'dismiss', 'id': 'b'},
      ]);
    });

    test('邀请只交给要它的人，模型里没有', () async {
      const text = 'synap2:only-once';
      final pool = _controller(
        (_) => _reply({
          'pairing': {
            'state': 'inviting',
            'outgoing': true,
            'expires_at': 5000,
          },
        }, text),
      );
      expect(await pool.invite(allowInvite: false), text);
      expect(pool.snapshot.pairing!.step, PairingStep.inviting);
      expect(
        '${pool.snapshot} ${pool.snapshot.pairing}',
        isNot(contains(text)),
      );

      final silent = _controller((_) => _reply());
      final trouble = await _troubleOf(() => silent.invite(allowInvite: false));
      expect(trouble.code, SyncTrouble.badData);
    });
  });

  test('装好的新副本自动登记成工作区，不管有没有人在看', () async {
    SharedPreferences.setMockInitialValues({});
    final settings = await UiSettings.open();
    final pool = FakePool(poolWith(const []));
    final session = _Session(_WholeBackend(pool: pool), settings);
    addTearDown(session.dispose);
    await session.connect();
    expect(session.error, isNull);
    expect(session.workspaces, hasLength(1));

    pool.pairing(
      const PoolPairing(
        step: PairingStep.installing,
        outgoing: false,
        peerName: 'Desk',
      ),
    );
    await pumpEventQueue();
    expect(session.workspaces, hasLength(1));

    const done = PoolPairing(
      step: PairingStep.complete,
      outgoing: false,
      peerName: 'Desk',
      directory: '/vaults/copy',
    );
    pool.pairing(done);
    pool.pairing(done);
    await pumpEventQueue();
    final [current, copy] = session.workspaces;
    expect(session.currentWorkspace, current);
    expect(copy.location, '/vaults/copy');
    expect(copy.name, 'Desk 的资料库');

    // 重启以后还在。
    final next = _Session(_WholeBackend(), await UiSettings.open());
    addTearDown(next.dispose);
    expect(next.workspaces.map((w) => w.location), contains('/vaults/copy'));
  });

  test('这台设备邀请别人时，对方的副本不会记到这里', () async {
    SharedPreferences.setMockInitialValues({});
    final pool = FakePool(poolWith(const []));
    final session = _Session(
      _WholeBackend(pool: pool),
      await UiSettings.open(),
    );
    addTearDown(session.dispose);
    await session.connect();
    pool.pairing(
      const PoolPairing(
        step: PairingStep.complete,
        outgoing: true,
        peerName: 'Phone',
      ),
    );
    await pumpEventQueue();
    expect(session.workspaces, hasLength(1));
  });
}

class _WholeBackend extends FakeSyncBackend {
  _WholeBackend({super.pool});

  @override
  Future<Map<String, dynamic>> status() async => {'server_name': 'local'};

  @override
  Future<Map<String, dynamic>> catalog() async => {'projections': <dynamic>[]};

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'results': <String, dynamic>{},
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      const Stream.empty();
}

class _Session extends LiveSessionController {
  _Session(this._only, UiSettings settings)
    : super(
        initialNodeUrl: 'http://127.0.0.1:1',
        initialMode: BackendMode.localFfi,
        initialLocalVaultDir: '/vaults/current',
        localBackendAvailable: true,
        autoConnect: false,
        settings: settings,
      );

  final SynapBackend _only;

  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) => _only;

  @override
  Future<void> inspectLocalVault(String directory) async {}
}
