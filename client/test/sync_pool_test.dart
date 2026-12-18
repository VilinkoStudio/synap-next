import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/backend/sync_peers.dart';

String _response({
  Map<String, Object?> pool = const <String, Object?>{},
  String? invitation,
}) => jsonEncode(<String, Object?>{
  'pool': <String, Object?>{
    'enabled': true,
    'paused': false,
    'can_invite': true,
    'name': 'Home',
    'id': 'pool-fingerprint',
    'device_id': 'device-local',
    'error': null,
    'devices': const <Object?>[],
    'pairing': null,
    ...pool,
  },
  'invitation': ?invitation,
});

Map<String, Object?> _request(String raw) =>
    (jsonDecode(raw) as Map).cast<String, Object?>();

SyncPeerError _peerError(Object? error) {
  expect(error, isA<SyncPeerError>());
  return error as SyncPeerError;
}

void main() {
  group('SyncPool models', () {
    test('defaults are const and disabled with no devices or pairing', () {
      const snapshot = PoolSnapshot();
      expect(snapshot.enabled, false);
      expect(snapshot.paused, false);
      expect(snapshot.canInvite, false);
      expect(snapshot.name, '');
      expect(snapshot.id, '');
      expect(snapshot.deviceId, '');
      expect(snapshot.error, isNull);
      expect(snapshot.devices, isEmpty);
      expect(snapshot.pairing, isNull);

      const device = PoolDevice(id: 'd', name: 'Laptop', state: 'live');
      expect(device.canInvite, false);
      expect(device.lastSync, isNull);

      const pairing = PoolPairing(state: 'confirm', outgoing: true);
      expect(pairing.code, isNull);
      expect(pairing.peerName, '');
      expect(pairing.message, '');
      expect(pairing.directory, isNull);
      expect(pairing.expiresAt, isNull);
    });

    test(
      'refresh parses snake_case snapshot, timestamps and pairing code',
      () async {
        final lastSyncMs = DateTime.utc(
          2026,
          12,
          1,
          8,
          30,
        ).millisecondsSinceEpoch;
        final expiresAtMs = DateTime.utc(2026, 12, 1, 9).millisecondsSinceEpoch;
        final lastSync = DateTime.fromMillisecondsSinceEpoch(lastSyncMs);
        final expiresAt = DateTime.fromMillisecondsSinceEpoch(expiresAtMs);
        final pool = SyncPoolController(
          call: (_) async => _response(
            pool: <String, Object?>{
              'name': 'Family',
              'id': 'fingerprint-1',
              'device_id': 'device-a',
              'devices': <Object?>[
                <String, Object?>{
                  'id': 'device-b',
                  'name': 'Phone',
                  'state': 'syncing',
                  'can_invite': true,
                  'last_sync': lastSyncMs,
                },
                <String, Object?>{
                  'id': 'device-c',
                  'name': 'Old',
                  'state': 'unexpected-state',
                },
                <String, Object?>{'name': 'missing id'},
              ],
              'pairing': <String, Object?>{
                'state': 'confirm',
                'outgoing': true,
                'code': '042817',
                'peer_name': 'Phone',
                'message': '请核对验证码',
                'directory': ' /vaults/phone ',
                'expires_at': expiresAtMs,
              },
            },
          ),
        );
        addTearDown(pool.dispose);

        await pool.refresh();

        final snapshot = pool.snapshot;
        expect(snapshot.enabled, true);
        expect(snapshot.paused, false);
        expect(snapshot.canInvite, true);
        expect(snapshot.name, 'Family');
        expect(snapshot.id, 'fingerprint-1');
        expect(snapshot.deviceId, 'device-a');
        expect(snapshot.devices, hasLength(2));
        expect(
          snapshot.devices.first,
          PoolDevice(
            id: 'device-b',
            name: 'Phone',
            state: 'syncing',
            canInvite: true,
            lastSync: lastSync,
          ),
        );
        expect(snapshot.devices[1].id, 'device-c');
        expect(snapshot.devices[1].state, PoolDevice.offline);
        expect(
          snapshot.pairing,
          PoolPairing(
            state: 'confirm',
            outgoing: true,
            code: '042817',
            peerName: 'Phone',
            message: '请核对验证码',
            directory: '/vaults/phone',
            expiresAt: expiresAt,
          ),
        );
      },
    );

    test(
      'safe parse rejects malformed code, timestamps and pairing state',
      () async {
        final pool = SyncPoolController(
          call: (_) async => _response(
            pool: <String, Object?>{
              'devices': <Object?>[
                <String, Object?>{
                  'id': 'device-b',
                  'name': 'Phone',
                  'state': 'live',
                  'last_sync': 'not-a-number',
                },
              ],
              'pairing': <String, Object?>{
                'state': 'confirm',
                'outgoing': true,
                'code': '12ab56',
                'expires_at': 'later',
                'message': const <String, Object?>{},
              },
            },
          ),
        );
        addTearDown(pool.dispose);

        await pool.refresh();

        expect(pool.snapshot.devices.single.lastSync, isNull);
        expect(pool.snapshot.pairing, isNotNull);
        expect(pool.snapshot.pairing!.code, isNull);
        expect(pool.snapshot.pairing!.expiresAt, isNull);
        expect(pool.snapshot.pairing!.message, '');

        final badPairing = SyncPoolController(
          call: (_) async => _response(
            pool: <String, Object?>{
              'pairing': <String, Object?>{
                'state': 'unknown',
                'outgoing': false,
              },
            },
          ),
        );
        addTearDown(badPairing.dispose);
        await badPairing.refresh();
        expect(badPairing.snapshot.pairing, isNull);
      },
    );
  });

  group('SyncPoolController commands', () {
    test('sends documented actions and updates snapshot on success', () async {
      final requests = <Map<String, Object?>>[];
      final pool = SyncPoolController(
        call: (request) async {
          final decoded = _request(request);
          requests.add(decoded);
          switch (decoded['action']) {
            case 'enable':
              return _response(
                pool: <String, Object?>{'name': decoded['name']},
              );
            case 'pause':
              return _response(
                pool: <String, Object?>{'paused': decoded['paused']},
              );
            case 'rename':
              return _response(
                pool: <String, Object?>{'name': decoded['name']},
              );
            case 'invite':
              return _response(
                invitation: 'one-time-ticket',
                pool: <String, Object?>{
                  'pairing': <String, Object?>{
                    'state': 'inviting',
                    'outgoing': true,
                    'expires_at': 1700000000000,
                  },
                },
              );
            case 'join':
              return _response(
                pool: <String, Object?>{
                  'pairing': <String, Object?>{
                    'state': 'joining',
                    'outgoing': false,
                    'directory': decoded['directory'],
                  },
                },
              );
            case 'confirm':
              return _response(
                pool: <String, Object?>{
                  'pairing': <String, Object?>{
                    'state': 'waiting',
                    'outgoing': true,
                  },
                },
              );
            case 'cancel':
              return _response();
            case 'reconnect':
              return _response(pool: <String, Object?>{'paused': false});
            default:
              throw StateError('unexpected action');
          }
        },
      );
      addTearDown(pool.dispose);

      await pool.enable('My Pool');
      expect(pool.snapshot.name, 'My Pool');
      await pool.pause(true);
      expect(pool.snapshot.paused, true);
      await pool.rename('Renamed');
      expect(pool.snapshot.name, 'Renamed');
      await pool.reconnect();
      expect(pool.snapshot.paused, false);

      final invitation = await pool.invite(true);
      expect(invitation, 'one-time-ticket');
      expect(pool.snapshot.pairing!.state, PoolPairing.inviting);

      await pool.join(
        invitation: 'one-time-ticket',
        name: 'Phone',
        directory: '/vaults/phone',
      );
      expect(pool.snapshot.pairing!.directory, '/vaults/phone');

      await pool.confirm('123456');
      expect(pool.snapshot.pairing!.state, PoolPairing.waiting);
      await pool.confirm('654321');
      await pool.cancel();
      expect(pool.snapshot.pairing, isNull);

      expect(requests.map((r) => r['action']).toList(), <String>[
        'enable',
        'pause',
        'rename',
        'reconnect',
        'invite',
        'join',
        'confirm',
        'confirm',
        'cancel',
      ]);
      expect(requests[0], <String, Object?>{
        'action': 'enable',
        'name': 'My Pool',
      });
      expect(requests[1], <String, Object?>{'action': 'pause', 'paused': true});
      expect(requests[2], <String, Object?>{
        'action': 'rename',
        'name': 'Renamed',
      });
      expect(requests[3], <String, Object?>{'action': 'reconnect'});
      expect(requests[4], <String, Object?>{
        'action': 'invite',
        'allow_invite': true,
      });
      expect(requests[5], <String, Object?>{
        'action': 'join',
        'invitation': 'one-time-ticket',
        'name': 'Phone',
        'directory': '/vaults/phone',
      });
      expect(requests[6], <String, Object?>{
        'action': 'confirm',
        'code': '123456',
      });
      expect(requests[8], <String, Object?>{'action': 'cancel'});
    });

    test('invite rejects a response without invitation text', () async {
      final pool = SyncPoolController(call: (_) async => _response());
      addTearDown(pool.dispose);

      final error = await pool
          .invite(false)
          .then<Object?>((_) => null, onError: (Object error) => error);
      expect(error, isA<SyncPeerError>());
      expect((error as SyncPeerError).message, contains('无法识别'));
      expect(pool.snapshot, const PoolSnapshot());
    });
  });

  group('SyncPoolController refresh and concurrency', () {
    test(
      'coalesces concurrent refreshes and suppresses duplicate notifications',
      () async {
        final gate = Completer<String>();
        var calls = 0;
        final pool = SyncPoolController(
          call: (_) {
            calls++;
            return gate.future;
          },
        );
        addTearDown(pool.dispose);
        var notifications = 0;
        pool.addListener(() => notifications++);

        final first = pool.refresh();
        final second = pool.refresh();
        expect(identical(first, second), true);
        expect(calls, 1);
        gate.complete(_response(pool: <String, Object?>{'name': 'Home'}));
        await Future.wait(<Future<void>>[first, second]);
        expect(notifications, 1);

        await pool.refresh();
        expect(notifications, 1);

        final after = pool.refresh();
        expect(identical(after, second), false);
        await after;
        expect(notifications, 1);
      },
    );

    test('a slow refresh never overwrites a newer command snapshot', () async {
      final statusGate = Completer<String>();
      final requests = <String>[];
      final pool = SyncPoolController(
        call: (request) {
          final action = _request(request)['action'];
          requests.add(action as String);
          if (action == 'status') return statusGate.future;
          return Future<String>.value(
            _response(pool: <String, Object?>{'name': 'New name'}),
          );
        },
      );
      addTearDown(pool.dispose);
      var notifications = 0;
      pool.addListener(() => notifications++);

      final refreshFuture = pool.refresh();
      await pool.enable('New name');
      expect(requests, <String>['status', 'enable']);
      expect(pool.snapshot.name, 'New name');

      final beforeStale = notifications;
      statusGate.complete(
        _response(pool: <String, Object?>{'name': 'Old name'}),
      );
      await refreshFuture;

      expect(pool.snapshot.name, 'New name');
      expect(notifications, beforeStale);
    });

    test('refresh completing while a command is active is discarded', () async {
      final enableGate = Completer<String>();
      final pool = SyncPoolController(
        call: (request) {
          final action = _request(request)['action'];
          if (action == 'enable') return enableGate.future;
          return Future<String>.value(
            _response(pool: <String, Object?>{'name': 'Stale status'}),
          );
        },
      );
      addTearDown(pool.dispose);

      final enableFuture = pool.enable('Final name');
      expect(pool.busy, true);
      await pool.refresh();
      expect(pool.snapshot, const PoolSnapshot());

      enableGate.complete(
        _response(pool: <String, Object?>{'name': 'Final name'}),
      );
      await enableFuture;
      expect(pool.snapshot.name, 'Final name');
      expect(pool.busy, false);
    });

    test(
      'dispose ignores late refresh results and rejects later commands',
      () async {
        final gate = Completer<String>();
        final pool = SyncPoolController(call: (_) => gate.future);
        var notifications = 0;
        pool.addListener(() => notifications++);

        final refreshFuture = pool.refresh();
        pool.dispose();
        gate.complete(_response(pool: <String, Object?>{'name': 'Late'}));
        await refreshFuture;

        expect(notifications, 0);
        expect(pool.snapshot, const PoolSnapshot());

        final error = await pool
            .enable('After dispose')
            .then<Object?>((_) => null, onError: (Object error) => error);
        expect(error, isA<SyncPeerError>());
        expect(pool.snapshot, const PoolSnapshot());
      },
    );
  });

  group('SyncPoolController errors and secrets', () {
    test(
      'bridge JSON error envelope shows its safe message and keeps snapshot',
      () async {
        final pool = SyncPoolController(
          call: (_) async => throw jsonEncode(<String, Object?>{
            'error': <String, Object?>{'message': '邀请已过期，请重新生成'},
          }),
        );
        addTearDown(pool.dispose);

        final error = await pool
            .enable('Home')
            .then<Object?>((_) => null, onError: (Object error) => error);
        final peerError = _peerError(error);
        expect(peerError.message, '邀请已过期，请重新生成');
        expect('$peerError', '邀请已过期，请重新生成');
        expect(pool.error, '邀请已过期，请重新生成');
        expect(pool.snapshot, const PoolSnapshot());
        expect(pool.busy, false);

        await pool.refresh();
        expect(pool.error, '邀请已过期，请重新生成');
        expect(pool.snapshot, const PoolSnapshot());
      },
    );

    test('refresh never throws for raw errors or malformed payloads', () async {
      final rawPool = SyncPoolController(
        call: (_) async =>
            throw StateError('raw secret ticket=SECRET-0123456789'),
      );
      addTearDown(rawPool.dispose);
      await rawPool.refresh();
      expect(rawPool.error, isNotNull);
      expect(rawPool.error, isNot(contains('SECRET')));
      expect(rawPool.error, isNot(contains('Bad state')));

      final malformed = SyncPoolController(call: (_) async => '{"pool":[]}');
      addTearDown(malformed.dispose);
      await malformed.refresh();
      expect(malformed.error, contains('无法识别'));

      final nonJson = SyncPoolController(call: (_) async => 'not json');
      addTearDown(nonJson.dispose);
      await nonJson.refresh();
      expect(nonJson.error, contains('无法识别'));
      expect(nonJson.snapshot, const PoolSnapshot());
    });

    test('join never exposes the invitation ticket through errors', () async {
      const ticket = 'synap-ticket-abcdef0123456789abcdef';
      final pool = SyncPoolController(
        call: (_) async => throw jsonEncode(<String, Object?>{
          'error': <String, Object?>{'message': '加入失败，邀请 $ticket 无效'},
        }),
      );
      addTearDown(pool.dispose);

      final error = await pool
          .join(invitation: ticket, name: 'Phone', directory: '/vaults/phone')
          .then<Object?>((_) => null, onError: (Object error) => error);
      final peerError = _peerError(error);
      expect(peerError.message, isNot(contains(ticket)));
      expect(pool.error, isNot(contains(ticket)));
      expect('$peerError', isNot(contains(ticket)));
      expect(pool.snapshot, const PoolSnapshot());
    });

    test(
      'raw snapshot errors and unsafe pairing messages are sanitized',
      () async {
        const ticket = 'ticket-secret-0123456789abcdef';
        final pool = SyncPoolController(
          call: (_) async => _response(
            pool: <String, Object?>{
              'error': 'bridge failed: $ticket',
              'pairing': <String, Object?>{
                'state': 'error',
                'outgoing': false,
                'message': 'raw error $ticket',
                'expires_at': 'invalid',
              },
            },
          ),
        );
        addTearDown(pool.dispose);

        await pool.refresh();

        expect(pool.snapshot.error, isNotNull);
        expect(pool.snapshot.error, isNot(contains(ticket)));
        expect(pool.snapshot.error, isNot(contains('bridge failed')));
        expect(pool.snapshot.pairing!.message, isEmpty);
        expect(pool.snapshot.pairing!.expiresAt, isNull);

        final invitePool = SyncPoolController(
          call: (_) async => _response(
            invitation: ticket,
            pool: <String, Object?>{
              'pairing': <String, Object?>{
                'state': 'inviting',
                'outgoing': true,
                'expires_at': 1764576000000,
              },
            },
          ),
        );
        addTearDown(invitePool.dispose);
        final invitation = await invitePool.invite(false);
        expect(invitation, ticket);
        expect(
          invitePool.snapshot.pairing!.expiresAt,
          DateTime.fromMillisecondsSinceEpoch(1764576000000),
        );
        expect('${invitePool.snapshot}', isNot(contains(ticket)));
        expect(invitePool.error, isNull);
      },
    );

    test('unexpected envelope text becomes a generic safe error', () async {
      final pool = SyncPoolController(
        call: (_) async => throw jsonEncode(<String, Object?>{
          'error': <String, Object?>{'message': 'raw english failure'},
        }),
      );
      addTearDown(pool.dispose);

      final error = await pool.cancel().then<Object?>(
        (_) => null,
        onError: (Object error) => error,
      );
      final peerError = _peerError(error);
      expect(peerError.message, isNot(contains('raw english')));
      expect(peerError.message, contains('设备直连'));
    });
  });
}
