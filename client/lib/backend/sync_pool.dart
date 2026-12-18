import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';

import 'live_session.dart';
import 'sync_peers.dart';

const String _badData = '设备直连返回了无法识别的数据';
const String _genericError = '设备直连服务暂不可用，请稍后重试';
const String _closedError = '设备直连已关闭';

/// A backend that can own the local vault's device-to-device trust pool.
///
/// Only the local FFI backend implements this; remote nodes and web clients do
/// not expose the pool directly.
abstract interface class SyncPoolHost {
  SyncPool get syncPool;
}

/// The trust pool of the currently opened local vault, or `null` when the
/// session is not a ready local connection offering a pool.
SyncPool? syncPoolOf(LiveSessionController session) {
  if (session.mode != BackendMode.localFfi || session.connecting) return null;
  final backend = session.backend;
  if (backend case final SyncPoolHost host) {
    try {
      return host.syncPool;
    } on StateError {
      return null;
    }
  }
  return null;
}

/// One paired device in the current pool.
@immutable
class PoolDevice {
  const PoolDevice({
    required this.id,
    required this.name,
    required this.state,
    this.canInvite = false,
    this.lastSync,
  });

  static const String connecting = 'connecting';
  static const String syncing = 'syncing';
  static const String live = 'live';
  static const String offline = 'offline';
  static const String error = 'error';

  final String id;
  final String name;
  final String state;
  final bool canInvite;
  final DateTime? lastSync;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is PoolDevice &&
          other.id == id &&
          other.name == name &&
          other.state == state &&
          other.canInvite == canInvite &&
          other.lastSync == lastSync;

  @override
  int get hashCode => Object.hash(id, name, state, canInvite, lastSync);
}

/// The in-flight pairing session, if any.
@immutable
class PoolPairing {
  const PoolPairing({
    required this.state,
    required this.outgoing,
    this.code,
    this.peerName = '',
    this.message = '',
    this.directory,
    this.expiresAt,
  });

  static const String inviting = 'inviting';
  static const String joining = 'joining';
  static const String confirm = 'confirm';
  static const String waiting = 'waiting';
  static const String complete = 'complete';
  static const String error = 'error';

  final String state;

  /// True when this device generated the invitation.
  final bool outgoing;

  /// Six-digit confirmation code shown during the confirm state.
  final String? code;
  final String peerName;
  final String message;
  final String? directory;
  final DateTime? expiresAt;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is PoolPairing &&
          other.state == state &&
          other.outgoing == outgoing &&
          other.code == code &&
          other.peerName == peerName &&
          other.message == message &&
          other.directory == directory &&
          other.expiresAt == expiresAt;

  @override
  int get hashCode => Object.hash(
    state,
    outgoing,
    code,
    peerName,
    message,
    directory,
    expiresAt,
  );
}

/// Immutable view of the pool exposed by the native host.
@immutable
class PoolSnapshot {
  const PoolSnapshot({
    this.enabled = false,
    this.paused = false,
    this.canInvite = false,
    this.name = '',
    this.id = '',
    this.deviceId = '',
    this.error,
    this.devices = const <PoolDevice>[],
    this.pairing,
  });

  /// Whether direct device sync was enabled and persisted for this vault.
  final bool enabled;
  final bool paused;
  final bool canInvite;
  final String name;

  /// Stable pool fingerprint.
  final String id;

  /// Identity of this device inside the pool.
  final String deviceId;
  final String? error;
  final List<PoolDevice> devices;
  final PoolPairing? pairing;

  @override
  bool operator ==(Object other) {
    if (identical(this, other)) return true;
    if (other is! PoolSnapshot ||
        other.enabled != enabled ||
        other.paused != paused ||
        other.canInvite != canInvite ||
        other.name != name ||
        other.id != id ||
        other.deviceId != deviceId ||
        other.error != error ||
        other.pairing != pairing ||
        other.devices.length != devices.length) {
      return false;
    }
    for (var i = 0; i < devices.length; i++) {
      if (other.devices[i] != devices[i]) return false;
    }
    return true;
  }

  @override
  int get hashCode => Object.hash(
    enabled,
    paused,
    canInvite,
    name,
    id,
    deviceId,
    error,
    Object.hashAll(devices),
    pairing,
  );
}

/// The trust pool of the currently opened local vault.
///
/// Commands are serialized and throw [SyncPeerError] with a user-safe message.
/// [refresh] never throws, coalesces concurrent calls and leaves [busy] alone.
abstract class SyncPool extends ChangeNotifier {
  bool get busy;
  String? get error;
  PoolSnapshot get snapshot;

  Future<void> refresh();
  Future<void> enable(String name);
  Future<void> pause(bool paused);
  Future<void> rename(String name);
  Future<void> reconnect();

  /// Start an invitation and return its text. The invitation is only returned;
  /// it is never stored in the model or repeated in errors.
  Future<String> invite(bool allowInvite);

  Future<void> join({
    required String invitation,
    required String name,
    required String directory,
  });
  Future<void> confirm(String code);
  Future<void> cancel();
}

class _PoolResponse {
  const _PoolResponse(this.snapshot, this.invitation);

  final PoolSnapshot snapshot;
  final String? invitation;
}

class _PoolDataException implements Exception {
  const _PoolDataException(this.message);

  final String message;
}

/// Injected-request implementation of [SyncPool].
///
/// The native host owns timers and lifecycle; this controller performs only
/// the requests it is asked to perform.
class SyncPoolController extends SyncPool {
  SyncPoolController({required this._call});

  final Future<String> Function(String request) _call;

  PoolSnapshot _snapshot = const PoolSnapshot();
  PoolSnapshot _lastSnapshot = const PoolSnapshot();
  String? _error;
  String? _lastError;
  bool _lastBusy = false;
  int _busyCount = 0;
  bool _disposed = false;
  Future<void> _queue = Future<void>.value();
  Future<void>? _refreshFuture;
  int? _refreshEpoch;

  /// Incremented whenever a command starts, succeeds or fails. A refresh only
  /// applies its result if no command raced with it.
  int _commandEpoch = 0;

  @override
  bool get busy => _busyCount > 0;

  @override
  String? get error => _error;

  @override
  PoolSnapshot get snapshot => _snapshot;

  // Native revisions arriving during a command must not be lost to its older
  // response. Drain the command queue before reading the latest snapshot.
  Future<void> invalidated() async {
    while (busy && !_disposed) {
      await _queue;
    }
    await refresh();
  }

  @override
  Future<void> refresh() {
    if (_disposed) return Future<void>.value();
    final running = _refreshFuture;
    final epoch = _commandEpoch;
    if (running != null && _refreshEpoch == epoch) return running;
    late final Future<void> tracked;
    tracked = _refreshNow(epoch).whenComplete(() {
      if (identical(_refreshFuture, tracked)) {
        _refreshFuture = null;
        _refreshEpoch = null;
      }
    });
    _refreshFuture = tracked;
    _refreshEpoch = epoch;
    return tracked;
  }

  Future<void> _refreshNow(int epoch) async {
    try {
      final raw = await _call(
        jsonEncode(<String, Object?>{'action': 'status'}),
      );
      if (_disposed || epoch != _commandEpoch || _busyCount > 0) return;
      final response = _decodeResponse(raw);
      if (_disposed || epoch != _commandEpoch || _busyCount > 0) return;
      _snapshot = response.snapshot;
      _error = null;
      _notifyIfChanged();
    } catch (error) {
      if (_disposed || epoch != _commandEpoch || _busyCount > 0) return;
      _error = _safeError(error);
      _notifyIfChanged();
    }
  }

  @override
  Future<void> enable(String name) =>
      _command<void>('enable', <String, Object?>{'name': name}, (_) {});

  @override
  Future<void> pause(bool paused) =>
      _command<void>('pause', <String, Object?>{'paused': paused}, (_) {});

  @override
  Future<void> rename(String name) =>
      _command<void>('rename', <String, Object?>{'name': name}, (_) {});

  @override
  Future<void> reconnect() =>
      _command<void>('reconnect', const <String, Object?>{}, (_) {});

  @override
  Future<String> invite(bool allowInvite) => _command<String>(
    'invite',
    <String, Object?>{'allow_invite': allowInvite},
    (response) => response.invitation!,
    requireInvitation: true,
  );

  @override
  Future<void> join({
    required String invitation,
    required String name,
    required String directory,
  }) => _command<void>(
    'join',
    <String, Object?>{
      'invitation': invitation,
      'name': name,
      'directory': directory,
    },
    (_) {},
    secret: invitation,
  );

  @override
  Future<void> confirm(String code) =>
      _command<void>('confirm', <String, Object?>{'code': code}, (_) {});

  @override
  Future<void> cancel() =>
      _command<void>('cancel', const <String, Object?>{}, (_) {});

  Future<T> _command<T>(
    String action,
    Map<String, Object?> args,
    T Function(_PoolResponse response) parse, {
    bool requireInvitation = false,
    String? secret,
  }) {
    if (_disposed) return Future<T>.error(const SyncPeerError(_closedError));
    _busyCount++;
    _commandEpoch++;
    _notifyIfChanged();

    final result = _queue.then<T>((_) async {
      try {
        if (_disposed) throw const SyncPeerError(_closedError);
        _error = null;
        _notifyIfChanged();
        try {
          final request = jsonEncode(<String, Object?>{
            'action': action,
            ...args,
          });
          final raw = await _call(request);
          final response = _decodeResponse(
            raw,
            requireInvitation: requireInvitation,
          );
          final value = parse(response);
          if (!_disposed) {
            _snapshot = response.snapshot;
            _error = null;
            _commandEpoch++;
            _notifyIfChanged();
          }
          return value;
        } catch (error) {
          final message = _safeError(error, secret: secret);
          if (!_disposed) {
            _error = message;
            _commandEpoch++;
            _notifyIfChanged();
          }
          throw SyncPeerError(message);
        }
      } finally {
        _busyCount--;
        _notifyIfChanged();
      }
    });
    _queue = result.then<void>((_) {}, onError: (Object _) {});
    return result;
  }

  _PoolResponse _decodeResponse(String raw, {bool requireInvitation = false}) {
    Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } catch (_) {
      throw const _PoolDataException(_badData);
    }
    final response = _asMap(decoded);
    final poolRaw = response?['pool'];
    if (poolRaw is! Map) throw const _PoolDataException(_badData);
    final snapshot = _parseSnapshot(poolRaw);
    String? invitation;
    if (requireInvitation) {
      final rawInvitation = response?['invitation'];
      if (rawInvitation is! String || rawInvitation.trim().isEmpty) {
        throw const _PoolDataException(_badData);
      }
      invitation = rawInvitation;
    }
    return _PoolResponse(snapshot, invitation);
  }

  PoolSnapshot _parseSnapshot(Map<Object?, Object?> raw) {
    final devicesRaw = raw['devices'];
    final devices = <PoolDevice>[];
    if (devicesRaw is List) {
      for (final entry in devicesRaw) {
        final device = _parseDevice(entry);
        if (device != null) devices.add(device);
      }
    }
    final pairingRaw = raw['pairing'];
    return PoolSnapshot(
      enabled: raw['enabled'] == true,
      paused: raw['paused'] == true,
      canInvite: raw['can_invite'] == true,
      name: _wireString(raw['name']),
      id: _wireString(raw['id']),
      deviceId: _wireString(raw['device_id']),
      error: _snapshotError(raw['error']),
      devices: List<PoolDevice>.unmodifiable(devices),
      pairing: pairingRaw is Map ? _parsePairing(pairingRaw) : null,
    );
  }

  PoolDevice? _parseDevice(Object? raw) {
    if (raw is! Map) return null;
    final id = raw['id'];
    if (id is! String || id.isEmpty) return null;
    final name = raw['name'];
    final rawState = raw['state'];
    final state = rawState is String && _deviceStates.contains(rawState)
        ? rawState
        : PoolDevice.offline;
    return PoolDevice(
      id: id,
      name: name is String ? name : '',
      state: state,
      canInvite: raw['can_invite'] == true,
      lastSync: _parseMillis(raw['last_sync']),
    );
  }

  PoolPairing? _parsePairing(Map<Object?, Object?> raw) {
    final rawState = raw['state'];
    if (rawState is! String || !_pairingStates.contains(rawState)) return null;
    final rawCode = raw['code'];
    final code = rawCode is String && _sixDigits.hasMatch(rawCode)
        ? rawCode
        : null;
    final rawPeerName = raw['peer_name'];
    final rawDirectory = raw['directory'];
    String? directory;
    if (rawDirectory is String) {
      final trimmed = rawDirectory.trim();
      if (trimmed.isNotEmpty) directory = trimmed;
    }
    return PoolPairing(
      state: rawState,
      outgoing: raw['outgoing'] == true,
      code: code,
      peerName: rawPeerName is String ? rawPeerName.trim() : '',
      message: _safeOptionalText(raw['message']),
      directory: directory,
      expiresAt: _parseMillis(raw['expires_at']),
    );
  }

  static const Set<String> _deviceStates = <String>{
    PoolDevice.connecting,
    PoolDevice.syncing,
    PoolDevice.live,
    PoolDevice.offline,
    PoolDevice.error,
  };

  static const Set<String> _pairingStates = <String>{
    PoolPairing.inviting,
    PoolPairing.joining,
    PoolPairing.confirm,
    PoolPairing.waiting,
    PoolPairing.complete,
    PoolPairing.error,
  };

  static final RegExp _sixDigits = RegExp(r'^\d{6}$');
  static final RegExp _cjk = RegExp(r'[\u3400-\u4dbf\u4e00-\u9fff]');
  static final RegExp _controlChars = RegExp(
    r'[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]',
  );
  static final RegExp _longToken = RegExp(r'[A-Za-z0-9+/=_-]{20,}');
  static final RegExp _secretAssignment = RegExp(
    r'(ticket|secret|token|bearer|password)\s*[:=]',
    caseSensitive: false,
  );

  static Map<Object?, Object?>? _asMap(Object? value) {
    if (value is Map) return value;
    return null;
  }

  static String _wireString(Object? value) => value is String ? value : '';

  static DateTime? _parseMillis(Object? value) {
    final int millis;
    if (value is int) {
      millis = value;
    } else if (value is num && value.isFinite) {
      millis = value.round();
    } else {
      return null;
    }
    try {
      return DateTime.fromMillisecondsSinceEpoch(millis);
    } catch (_) {
      return null;
    }
  }

  static String? _snapshotError(Object? value) {
    if (value is! String) return null;
    final raw = _normalize(value);
    if (raw.isEmpty) return null;
    return _sanitizeModelText(raw) ?? _genericError;
  }

  static String _safeOptionalText(Object? value) {
    if (value is! String) return '';
    final raw = _normalize(value);
    if (raw.isEmpty) return '';
    return _sanitizeModelText(raw) ?? '';
  }

  static String _normalize(String value) => value
      .replaceAll(_controlChars, ' ')
      .replaceAll(RegExp(r'\s+'), ' ')
      .trim();

  static String? _sanitizeModelText(String raw) {
    final text = _normalize(raw);
    if (text.isEmpty) return null;
    if (_secretAssignment.hasMatch(text)) return null;
    if (_longToken.hasMatch(text)) return null;
    return _clip(text);
  }

  static String? _sanitizeMessage(String raw, {String? secret}) {
    var text = raw;
    if (secret != null && secret.isNotEmpty) {
      text = text.replaceAll(secret, '••••••');
    }
    text = _normalize(text);
    if (text.isEmpty) return null;
    // The native bridge only forwards safe Chinese user messages. Reject
    // anything that looks like a raw exception, credential assignment or
    // long opaque ticket.
    if (!_cjk.hasMatch(text)) return null;
    if (_secretAssignment.hasMatch(text)) return null;
    if (_longToken.hasMatch(text)) return null;
    return _clip(text);
  }

  static String _clip(String text) =>
      text.length <= 240 ? text : '${text.substring(0, 240)}…';

  static String _safeError(Object error, {String? secret}) {
    if (error is _PoolDataException) return error.message;
    final source = error is String ? error : error.toString();
    final message = _extractEnvelopeMessage(source);
    if (message == null) return _genericError;
    return _sanitizeMessage(message, secret: secret) ?? _genericError;
  }

  static String? _extractEnvelopeMessage(String source) {
    var text = source;
    if (text.startsWith('Bad state: ')) {
      text = text.substring('Bad state: '.length);
    } else if (text.startsWith('Exception: ')) {
      text = text.substring('Exception: '.length);
    }
    Object? decoded;
    try {
      decoded = jsonDecode(text);
    } catch (_) {
      final start = text.indexOf('{');
      if (start <= 0) return null;
      try {
        decoded = jsonDecode(text.substring(start));
      } catch (_) {
        return null;
      }
    }
    final map = _asMap(decoded);
    if (map == null) return null;
    final inner = _asMap(map['error']);
    if (inner == null) return null;
    final message = inner['message'];
    return message is String ? message : null;
  }

  void _notifyIfChanged() {
    if (_disposed) return;
    final currentBusy = _busyCount > 0;
    if (_snapshot == _lastSnapshot &&
        _error == _lastError &&
        currentBusy == _lastBusy) {
      return;
    }
    _lastSnapshot = _snapshot;
    _lastError = _error;
    _lastBusy = currentBusy;
    notifyListeners();
  }

  @override
  void dispose() {
    if (_disposed) return;
    _disposed = true;
    _refreshFuture = null;
    _refreshEpoch = null;
    super.dispose();
  }
}
