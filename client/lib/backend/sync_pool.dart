import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';

import 'live_session.dart';
import 'sync_trouble.dart';

export 'sync_trouble.dart';

/// A backend that can own the local vault's device-to-device trust pool.
///
/// Only the local FFI backend implements this; remote nodes and web clients do
/// not expose the pool directly.
abstract interface class SyncPoolHost {
  SyncPool get syncPool;

  /// The network may be back or the app has been brought to the front: look
  /// for absent devices and relays now. Never fails and shows nothing.
  void wakeSync();
}

/// The trust pool of the currently opened local vault, or `null` when the
/// session is not a ready local connection offering a pool.
SyncPool? syncPoolOf(LiveSessionController session) {
  if (session.mode != BackendMode.localFfi || session.connecting) return null;
  if (session.backend case final SyncPoolHost host) {
    try {
      return host.syncPool;
    } on StateError {
      return null;
    }
  }
  return null;
}

/// Is that device around? Says nothing about what it holds.
enum PoolContact {
  /// A member this device has never met.
  never,
  away,
  dialing,
  present,

  /// Admitted, but nobody has seen it open the library yet.
  granted,
}

enum ExchangeStage { checking, receiving, sending, settled }

/// Counted in changes. Only present when both numbers are really known.
typedef Progress = ({int done, int total});

typedef PoolExchange = ({ExchangeStage stage, Progress? progress});

/// The last time a device proved what it holds: everything this device had,
/// except for [behind] changes. [exact] is false when there may be more.
typedef PoolReceipt = ({DateTime at, int behind, bool exact});

/// Another device of the pool, as this device knows it.
@immutable
class PoolDevice {
  const PoolDevice({
    required this.id,
    required this.name,
    required this.contact,
    this.canInvite = false,
    this.lastSeen,
    this.retryAt,
    this.exchange,
    this.receipt,
    this.trouble,
    this.grantedAt,
  });

  final String id;
  final String name;
  final PoolContact contact;
  final bool canInvite;
  final DateTime? lastSeen;
  final DateTime? retryAt;
  final PoolExchange? exchange;
  final PoolReceipt? receipt;
  final String? trouble;
  final DateTime? grantedAt;

  // [retryAt] moves with every attempt and is only a detail for reports.
  Object get _facts => (
    id,
    name,
    contact,
    canInvite,
    lastSeen,
    exchange,
    receipt,
    trouble,
    grantedAt,
  );

  @override
  bool operator ==(Object other) =>
      other is PoolDevice && other._facts == _facts;

  @override
  int get hashCode => _facts.hashCode;
}

enum PairingStep {
  inviting,
  joining,
  confirm,
  waiting,
  copying,
  installing,
  complete,
  error,
}

/// The pairing in progress or just finished, if any.
@immutable
class PoolPairing {
  const PoolPairing({
    required this.step,
    required this.outgoing,
    this.peerName = '',
    this.code,
    this.directory,
    this.expiresAt,
    this.progress,
    this.trouble,
  });

  final PairingStep step;

  /// True when this device generated the invitation.
  final bool outgoing;
  final String peerName;

  /// Six digits, only while they have to be compared.
  final String? code;

  /// Where the new copy is, on the device that joins.
  final String? directory;
  final DateTime? expiresAt;
  final Progress? progress;
  final String? trouble;

  Object get _facts =>
      (step, outgoing, peerName, code, directory, expiresAt, progress, trouble);

  @override
  bool operator ==(Object other) =>
      other is PoolPairing && other._facts == _facts;

  @override
  int get hashCode => _facts.hashCode;
}

enum PoolNetwork { off, starting, listening, failed }

/// Immutable view of the pool exposed by the native host.
@immutable
class PoolSnapshot {
  const PoolSnapshot({
    this.asOf,
    this.enabled = false,
    this.paused = false,
    this.canInvite = false,
    this.name = '',
    this.id = '',
    this.deviceId = '',
    this.network = PoolNetwork.off,
    this.trouble,
    this.devices = const <PoolDevice>[],
    this.pairing,
  });

  /// When the kernel said this. Not part of equality.
  final DateTime? asOf;

  /// Whether this library has device sync at all.
  final bool enabled;
  final bool paused;
  final bool canInvite;

  /// What the others call this device.
  final String name;

  /// Stable pool fingerprint.
  final String id;

  /// Identity of this device inside the pool.
  final String deviceId;
  final PoolNetwork network;
  final String? trouble;
  final List<PoolDevice> devices;
  final PoolPairing? pairing;

  Object get _facts => (
    enabled,
    paused,
    canInvite,
    name,
    id,
    deviceId,
    network,
    trouble,
    pairing,
  );

  @override
  bool operator ==(Object other) =>
      other is PoolSnapshot &&
      other._facts == _facts &&
      listEquals(other.devices, devices);

  @override
  int get hashCode => Object.hash(_facts, Object.hashAll(devices));
}

/// The trust pool of the currently opened local vault.
///
/// Requests run one after the other. Commands throw [SyncTrouble]; a failure
/// belongs to whoever asked and is not kept here. [refresh] never throws and
/// joins a refresh that has not started yet.
abstract class SyncPool extends ChangeNotifier {
  /// A command is on its way.
  bool get busy;

  /// Whether [snapshot] was ever read.
  bool get loaded;

  /// Why the last [refresh] failed.
  SyncTrouble? get trouble;
  PoolSnapshot get snapshot;

  /// A name for this device that its owner will recognise.
  String get suggestedName;

  /// A directory next to the current library that does not exist yet.
  String suggestCopyPath();

  Future<void> refresh();
  Future<void> pause(bool paused);
  Future<void> rename(String name);
  Future<void> reconnect();

  /// Start an invitation and return its text. The invitation is only returned;
  /// it is never stored in the model or repeated in errors. [name] turns
  /// device sync on first if this library does not have it yet.
  Future<String> invite({required bool allowInvite, String? name});

  Future<void> join({
    required String invitation,
    required String name,
    required String directory,
  });
  Future<void> confirm(String code);

  /// Stop the pairing, or put a finished one away.
  Future<void> cancel();

  /// Stop listing a device that was admitted but never showed up.
  Future<void> dismiss(String id);
}

/// [SyncPool] on top of the bridge's JSON command.
class SyncPoolController extends SyncPool {
  SyncPoolController({
    required this._call,
    this.suggestedName = '',
    this._copyPath,
  });

  final Future<String> Function(String request) _call;
  final String Function()? _copyPath;

  @override
  final String suggestedName;

  PoolSnapshot _snapshot = const PoolSnapshot();
  SyncTrouble? _trouble;
  bool _loaded = false;
  int _commands = 0;
  bool _disposed = false;
  Future<void> _queue = Future<void>.value();
  Future<void>? _nextRefresh;

  @override
  bool get busy => _commands > 0;

  @override
  bool get loaded => _loaded;

  @override
  SyncTrouble? get trouble => _trouble;

  @override
  PoolSnapshot get snapshot => _snapshot;

  @override
  String suggestCopyPath() => _copyPath?.call() ?? '';

  @override
  Future<void> refresh() => _nextRefresh ??= _enqueue(() async {
    // From here on a new change needs a new look.
    _nextRefresh = null;
    if (_disposed) return;
    try {
      await _request('status', const {});
      _put(trouble: null);
    } catch (error) {
      _put(trouble: SyncTrouble.from(error));
    }
  });

  @override
  Future<void> pause(bool paused) => _command('pause', {'paused': paused});

  @override
  Future<void> rename(String name) => _command('rename', {'name': name});

  @override
  Future<void> reconnect() => _command('reconnect');

  @override
  Future<String> invite({required bool allowInvite, String? name}) async {
    final reply = await _command('invite', {
      'allow_invite': allowInvite,
      'name': ?name,
    });
    if (reply['invitation'] case final String text when text.isNotEmpty) {
      return text;
    }
    throw const SyncTrouble(SyncTrouble.badData);
  }

  @override
  Future<void> join({
    required String invitation,
    required String name,
    required String directory,
  }) => _command('join', {
    'invitation': invitation,
    'name': name,
    'directory': directory,
  });

  @override
  Future<void> confirm(String code) => _command('confirm', {'code': code});

  @override
  Future<void> cancel() => _command('cancel');

  @override
  Future<void> dismiss(String id) => _command('dismiss', {'id': id});

  Future<Map<String, Object?>> _command(
    String action, [
    Map<String, Object?> args = const {},
  ]) async {
    _commands++;
    _notify();
    try {
      return await _enqueue(() => _request(action, args));
    } catch (error) {
      throw SyncTrouble.from(error);
    } finally {
      _commands--;
      _notify();
    }
  }

  /// One at a time, so an answer can never overwrite a newer one.
  Future<T> _enqueue<T>(Future<T> Function() work) {
    final result = _queue.then((_) => work());
    _queue = result.then<void>((_) {}, onError: (Object _) {});
    return result;
  }

  Future<Map<String, Object?>> _request(
    String action,
    Map<String, Object?> args,
  ) async {
    if (_disposed) throw const SyncTrouble(SyncTrouble.closed);
    final raw = await _call(jsonEncode({'action': action, ...args}));
    final Object? reply;
    try {
      reply = jsonDecode(raw);
    } on FormatException {
      throw const SyncTrouble(SyncTrouble.badData);
    }
    if (reply case {'pool': final Map<String, Object?> pool}) {
      _put(snapshot: _readSnapshot(pool), trouble: _trouble);
      return reply as Map<String, Object?>;
    }
    throw const SyncTrouble(SyncTrouble.badData);
  }

  void _put({PoolSnapshot? snapshot, required SyncTrouble? trouble}) {
    if (_disposed) return;
    final next = snapshot ?? _snapshot;
    final changed =
        next != _snapshot ||
        trouble != _trouble ||
        (snapshot != null && !_loaded);
    _snapshot = next;
    _trouble = trouble;
    _loaded = _loaded || snapshot != null;
    if (changed) _notify();
  }

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    if (_disposed) return;
    _disposed = true;
    super.dispose();
  }
}

PoolSnapshot _readSnapshot(Map<String, Object?> raw) => PoolSnapshot(
  asOf: _time(raw['as_of']),
  enabled: raw['enabled'] == true,
  paused: raw['paused'] == true,
  canInvite: raw['can_invite'] == true,
  name: _text(raw['name']) ?? '',
  id: _text(raw['id']) ?? '',
  deviceId: _text(raw['device_id']) ?? '',
  network: _oneOf(PoolNetwork.values, raw['network']) ?? PoolNetwork.off,
  trouble: _text(raw['trouble']),
  devices: List.unmodifiable([
    if (raw['devices'] case final List<Object?> devices)
      for (final device in devices)
        if (device is Map<String, Object?>) ?_readDevice(device),
  ]),
  pairing: switch (raw['pairing']) {
    final Map<String, Object?> pairing => _readPairing(pairing),
    _ => null,
  },
);

PoolDevice? _readDevice(Map<String, Object?> raw) {
  final id = _text(raw['id']);
  final contact = _oneOf(PoolContact.values, raw['contact']);
  if (id == null || contact == null) return null;
  return PoolDevice(
    id: id,
    name: _text(raw['name']) ?? '',
    contact: contact,
    canInvite: raw['can_invite'] == true,
    lastSeen: _time(raw['last_seen']),
    retryAt: _time(raw['retry_at']),
    exchange: _readExchange(raw['exchange']),
    receipt: _readReceipt(raw['receipt']),
    trouble: _text(raw['trouble']),
    grantedAt: _time(raw['granted_at']),
  );
}

PoolExchange? _readExchange(Object? raw) {
  if (raw is! Map<String, Object?>) return null;
  final stage = _oneOf(ExchangeStage.values, raw['stage']);
  return stage == null ? null : (stage: stage, progress: _readProgress(raw));
}

PoolReceipt? _readReceipt(Object? raw) => switch (raw) {
  {'at': final int at, 'behind': final int behind, 'exact': final bool exact} =>
    (at: _time(at)!, behind: behind, exact: exact),
  _ => null,
};

Progress? _readProgress(Object? raw) => switch (raw) {
  {'done': final int done, 'total': final int total}
      when total > 0 && done >= 0 && done <= total =>
    (done: done, total: total),
  _ => null,
};

PoolPairing? _readPairing(Map<String, Object?> raw) {
  final step = _oneOf(PairingStep.values, raw['state']);
  if (step == null) return null;
  return PoolPairing(
    step: step,
    outgoing: raw['outgoing'] == true,
    peerName: _text(raw['peer_name']) ?? '',
    code: _text(raw['code']),
    directory: _text(raw['directory']),
    expiresAt: _time(raw['expires_at']),
    progress: _readProgress(raw['progress']),
    trouble: _text(raw['trouble']),
  );
}

String? _text(Object? value) =>
    value is String && value.isNotEmpty ? value : null;

DateTime? _time(Object? value) =>
    value is int ? DateTime.fromMillisecondsSinceEpoch(value) : null;

T? _oneOf<T extends Enum>(List<T> values, Object? name) {
  for (final value in values) {
    if (value.name == name) return value;
  }
  return null;
}
