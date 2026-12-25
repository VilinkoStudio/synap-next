import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../bridge_generated/api.dart' as bridge;
import 'sync_peers.dart';

/// The generated bridge entry point used by [SyncPeersController].
///
/// Injectable so the controller can be tested without a running native
/// library. Production always passes `bridge.bridgeSync`.
typedef SyncBridgeCall =
    Future<String> Function({
      required String session,
      required String action,
      String? id,
      String? url,
      String? apiKey,
    });

const FlutterSecureStorage _defaultSecureStorage = FlutterSecureStorage(
  iOptions: IOSOptions(
    accessibility: KeychainAccessibility.unlocked_this_device,
  ),
  mOptions: MacOsOptions(
    accessibility: KeychainAccessibility.unlocked_this_device,
  ),
);

/// Native implementation of [SyncPeers] for one opened vault.
///
/// Preferences are namespaced by the absolute vault path and the device id
/// reported by `bridgeOpenVault`; a copied/restored backup therefore never
/// inherits another directory's peer list. API keys live only in
/// `flutter_secure_storage` and are addressed by the same namespace plus peer
/// id and normalized relay URL. A peer without a key never touches the secure
/// store.
class SyncPeersController extends SyncPeers {
  SyncPeersController._({
    required String vaultPath,
    required String deviceId,
    required this._session,
    required this._call,
    required this._prefs,
    required this._storage,
  }) : _prefsKey = _preferencesKey(vaultPath, deviceId),
       _securePrefix = _securePrefixFor(vaultPath, deviceId);

  /// Open and load the persisted peers for [vaultPath] + [deviceId].
  ///
  /// Loading is best-effort: a missing/corrupt preferences file leaves an empty
  /// list and reports it through [error] instead of failing vault startup.
  static Future<SyncPeersController> open({
    required String vaultPath,
    required String deviceId,
    required String session,
    SyncBridgeCall? bridgeCall,
    SharedPreferences? preferences,
    FlutterSecureStorage? storage,
  }) async {
    final controller = SyncPeersController._(
      vaultPath: vaultPath,
      deviceId: deviceId,
      session: session,
      call: bridgeCall ?? bridge.bridgeSync,
      prefs: preferences,
      storage: storage ?? _defaultSecureStorage,
    );
    await controller._loadSettings();
    return controller;
  }

  static const Set<String> _activeStates = <String>{
    SyncPeer.connecting,
    SyncPeer.syncing,
    SyncPeer.live,
    SyncPeer.retrying,
  };

  static int _peerSerial = 0;

  final String _session;
  final SyncBridgeCall _call;
  final FlutterSecureStorage _storage;
  final String _prefsKey;
  final String _securePrefix;

  SharedPreferences? _prefs;
  final List<_PeerRecord> _records = <_PeerRecord>[];
  List<SyncPeer> _view = const <SyncPeer>[];
  int _busyCount = 0;
  SyncTrouble? _error;
  SyncTrouble? _loadError;
  Future<void> _queue = Future<void>.value();
  Future<void>? _refreshFuture;
  bool _disposed = false;

  @override
  List<SyncPeer> get peers => _view;

  @override
  bool get busy => _busyCount > 0;

  @override
  SyncTrouble? get error => _loadError ?? _error;

  /// Auto-start peers that were enabled in the previous session.
  ///
  /// Failures are recorded per peer and never bubble up, so opening the vault
  /// cannot fail because a relay is offline.
  Future<void> restoreEnabled() async {
    if (_disposed) return;
    final work = _queue.then((_) async {
      if (_disposed) return;
      _error = null;
      for (final record in List<_PeerRecord>.of(_records)) {
        if (!record.enabled) continue;
        try {
          await _start(record);
        } catch (error) {
          _error = SyncTrouble.from(error);
          _publish();
        }
      }
    });
    _queue = work.catchError((Object _) {});
    try {
      await work;
    } catch (_) {
      // Each peer already handled its own failure.
    }
  }

  @override
  Future<void> save({String? id, required String url, String? apiKey}) =>
      _mutate(() async {
        // Validate and normalize before touching storage or the coordinator.
        final normalized = normalizeSyncUrl(url);
        final existing = id == null ? null : _require(id);
        for (final peer in _records) {
          if (!identical(peer, existing) && peer.url == normalized) {
            throw const SyncTrouble(SyncTrouble.duplicate);
          }
        }
        if (existing == null) {
          await _insertPeer(normalized, apiKey);
          return;
        }
        await _updatePeer(existing, normalized, apiKey);
      });

  Future<void> _insertPeer(String url, String? apiKey) async {
    final record = _PeerRecord(
      id: _newPeerId(),
      url: url,
      enabled: true,
      hasKey: false,
      state: SyncPeer.connecting,
    );
    String? storedKey;
    if (apiKey != null && apiKey.isNotEmpty) {
      await _writeKey(record.id, record.url, apiKey);
      record.hasKey = true;
      storedKey = apiKey;
    }
    _records.add(record);
    try {
      await _persist();
    } catch (error) {
      _records.remove(record);
      if (storedKey != null) {
        await _deleteKeyQuiet(record.id, record.url);
      }
      rethrow;
    }
    _publish();
    await _start(record, apiKey: storedKey);
  }

  Future<void> _updatePeer(
    _PeerRecord record,
    String url,
    String? apiKey,
  ) async {
    final urlChanged = record.url != url;
    final previousUrl = record.url;
    final previousHasKey = record.hasKey;
    String? keyToSend = apiKey;
    var clearKey = false;
    var wroteTargetKey = false;

    if (apiKey == null) {
      if (urlChanged) {
        // The old key is bound to the old URL. The new endpoint starts with no
        // key; a stale key can never be forwarded by changing the address.
        record.hasKey = false;
        keyToSend = '';
        clearKey = true;
      }
    } else if (apiKey.isEmpty) {
      if (!urlChanged && record.hasKey) {
        await _deleteKey(record.id, record.url);
      }
      record.hasKey = false;
      keyToSend = '';
      clearKey = true;
    } else {
      await _writeKey(record.id, url, apiKey);
      wroteTargetKey = true;
      record.hasKey = true;
      keyToSend = apiKey;
    }

    record.url = url;
    record.reset(record.enabled ? SyncPeer.connecting : SyncPeer.paused);
    try {
      await _persist();
    } catch (error) {
      record.url = previousUrl;
      record.hasKey = previousHasKey;
      if (urlChanged && wroteTargetKey) {
        await _deleteKeyQuiet(record.id, url);
      }
      _publish();
      rethrow;
    }
    if (urlChanged && previousHasKey) {
      // Best-effort cleanup of the secret that belonged to the old URL.
      await _deleteKeyQuiet(record.id, previousUrl);
    }
    _publish();
    if (record.enabled) {
      await _start(record, apiKey: keyToSend, clearKey: clearKey);
    }
  }

  @override
  Future<void> setEnabled(String id, bool enabled) => _mutate(() async {
    final record = _require(id);
    if (record.enabled == enabled) {
      if (enabled) {
        await _start(record);
      } else {
        await _stop(record);
      }
      return;
    }
    if (enabled) {
      record.enabled = true;
      try {
        await _persist();
      } catch (error) {
        record.enabled = false;
        rethrow;
      }
      record.reset(SyncPeer.connecting);
      _publish();
      await _start(record);
      return;
    }
    // Stop first: a failed stop must keep the peer visible and enabled rather
    // than persisting a paused row while the native worker is still running.
    await _stop(record);
    record.enabled = false;
    try {
      await _persist();
    } catch (error) {
      record.enabled = true;
      rethrow;
    }
    record.reset(SyncPeer.paused);
    _publish();
  });

  @override
  Future<void> remove(String id) => _mutate(() async {
    final record = _require(id);
    final index = _records.indexOf(record);
    // Stop before touching local state: if the native worker cannot be
    // stopped, the peer must stay visible instead of being silently hidden.
    await _stop(record);
    if (record.hasKey) {
      await _deleteKey(record.id, record.url);
      record.hasKey = false;
    }
    _records.removeAt(index);
    _publish();
    try {
      await _persist();
    } catch (error) {
      _records.insert(index, record);
      _publish();
      rethrow;
    }
  });

  @override
  Future<void> reconnect(String id) => _mutate(() async {
    final record = _require(id);
    if (!record.enabled) {
      throw const SyncTrouble('paused');
    }
    await _start(record);
  });

  @override
  Future<void> refresh() {
    if (_disposed) return Future<void>.value();
    final running = _refreshFuture;
    if (running != null) return running;
    late final Future<void> tracked;
    tracked = _queue.then((_) => _refreshNow()).whenComplete(() {
      if (identical(_refreshFuture, tracked)) _refreshFuture = null;
    });
    _queue = tracked.catchError((Object _) {});
    _refreshFuture = tracked;
    return tracked;
  }

  Future<void> _refreshNow() async {
    if (_disposed) return;
    try {
      final status = await _invoke('status');
      _applyStatus(status);
      _error = null;
    } catch (error) {
      _error = SyncTrouble.from(error);
    }
    _publish();
  }

  Future<void> _mutate(Future<void> Function() action) {
    if (_disposed) {
      return Future<void>.error(const SyncTrouble(SyncTrouble.closed));
    }
    final result = _queue.then((_) async {
      if (_disposed) throw const SyncTrouble(SyncTrouble.closed);
      _busyCount++;
      _error = null;
      _publish();
      try {
        await action();
      } catch (error) {
        throw SyncTrouble.from(error);
      } finally {
        _busyCount--;
        _publish();
      }
    });
    _queue = result.catchError((Object _) {});
    return result;
  }

  Future<void> _start(
    _PeerRecord record, {
    String? apiKey,
    bool clearKey = false,
  }) async {
    record.reset(SyncPeer.connecting);
    _publish();
    try {
      final String? secret;
      if (clearKey) {
        secret = '';
      } else if (apiKey != null) {
        secret = apiKey;
      } else if (record.hasKey) {
        secret = await _readKey(record.id, record.url);
        if (secret == null) {
          throw const SyncTrouble(SyncTrouble.keystore);
        }
      } else {
        secret = null;
      }
      final status = await _invoke(
        'start',
        id: record.id,
        url: record.url,
        apiKey: secret,
      );
      _applyStatus(status);
    } catch (error) {
      record
        ..reset(SyncPeer.error)
        ..trouble = SyncTrouble.from(error).code;
      _publish();
      rethrow;
    }
    _publish();
  }

  Future<void> _stop(_PeerRecord record) async {
    _applyStatus(await _invoke('stop', id: record.id));
    _publish();
  }

  Future<Map<String, dynamic>> _invoke(
    String action, {
    String? id,
    String? url,
    String? apiKey,
  }) async {
    final raw = await _call(
      session: _session,
      action: action,
      id: id,
      url: url,
      apiKey: apiKey,
    );
    try {
      if (jsonDecode(raw) case final Map<String, dynamic> status) return status;
    } on FormatException {
      // Falls through to the same answer as any other shape.
    }
    throw const SyncTrouble(SyncTrouble.badData);
  }

  void _applyStatus(Map<String, dynamic> status) {
    final active = status['peers'];
    if (active is! Map<String, dynamic>) {
      throw const SyncTrouble(SyncTrouble.badData);
    }
    for (final record in _records) {
      if (!record.enabled) {
        record.reset(SyncPeer.paused);
        continue;
      }
      final entry = active[record.id];
      if (entry is! Map<String, dynamic>) {
        // Not running yet. Keep the reason if it could not be started.
        if (record.state != SyncPeer.error) record.reset(SyncPeer.connecting);
        continue;
      }
      final state = entry['state'];
      if (state == SyncTrouble.stopped) {
        record
          ..reset(SyncPeer.error)
          ..trouble = SyncTrouble.stopped;
        continue;
      }
      record.state = _activeStates.contains(state)
          ? state as String
          : SyncPeer.connecting;
      record.trouble = entry['trouble'] as String?;
      record.durable = entry['durable'] as bool?;
      final aligned = entry['aligned'];
      if (aligned is Map<String, dynamic>) {
        record.alignedAt = DateTime.fromMillisecondsSinceEpoch(
          aligned['at'] as int,
        );
        record.behind = aligned['behind'] as int?;
      }
    }
  }

  Future<SharedPreferences> _preferences() async {
    try {
      return _prefs ??= await SharedPreferences.getInstance();
    } catch (_) {
      throw const SyncTrouble(SyncTrouble.preferences);
    }
  }

  Future<void> _loadSettings() async {
    try {
      final prefs = await _preferences();
      final raw = prefs.getString(_prefsKey);
      if (raw == null || raw.isEmpty) return;
      final decoded = jsonDecode(raw);
      if (decoded is! List) throw const FormatException('not a list');
      final loaded = <_PeerRecord>[];
      final ids = <String>{};
      final urls = <String>{};
      for (final item in decoded) {
        if (item is! Map) continue;
        final id = item['id'];
        final url = item['url'];
        if (id is! String || id.isEmpty || url is! String) continue;
        final String normalized;
        try {
          normalized = normalizeSyncUrl(url);
        } on SyncTrouble {
          continue;
        }
        if (!ids.add(id) || !urls.add(normalized)) continue;
        final enabled = item['enabled'] == true;
        loaded.add(
          _PeerRecord(
            id: id,
            url: normalized,
            enabled: enabled,
            hasKey: item['has_key'] == true,
            state: enabled ? SyncPeer.connecting : SyncPeer.paused,
          ),
        );
      }
      _records
        ..clear()
        ..addAll(loaded);
      _publish();
    } catch (_) {
      _loadError = const SyncTrouble(SyncTrouble.preferences);
      _publish();
    }
  }

  Future<void> _persist() async {
    final prefs = await _preferences();
    final payload = jsonEncode([
      for (final record in _records)
        {
          'id': record.id,
          'url': record.url,
          'enabled': record.enabled,
          'has_key': record.hasKey,
        },
    ]);
    var saved = false;
    try {
      saved = await prefs.setString(_prefsKey, payload);
    } catch (_) {
      // Same answer as a refused write.
    }
    if (!saved) throw const SyncTrouble(SyncTrouble.preferences);
    _loadError = null;
  }

  String _secureKey(String id, String url) =>
      '$_securePrefix${_token(id)}.${_token(url)}';

  Future<void> _writeKey(String id, String url, String value) =>
      _keystore(() async {
        final key = _secureKey(id, url);
        await _storage.write(key: key, value: value);
        return await _storage.read(key: key) == value;
      });

  Future<String?> _readKey(String id, String url) async {
    String? value;
    await _keystore(() async {
      value = await _storage.read(key: _secureKey(id, url));
      return true;
    });
    return value == null || value!.isEmpty ? null : value;
  }

  Future<void> _deleteKey(String id, String url) => _keystore(() async {
    final key = _secureKey(id, url);
    await _storage.delete(key: key);
    final left = await _storage.read(key: key);
    return left == null || left.isEmpty;
  });

  /// [work] says whether the key store really did what it was asked to do.
  static Future<void> _keystore(Future<bool> Function() work) async {
    var done = false;
    try {
      done = await work();
    } catch (_) {
      // The platform's message may name the key; only the fact is passed on.
    }
    if (!done) throw const SyncTrouble(SyncTrouble.keystore);
  }

  Future<void> _deleteKeyQuiet(String id, String url) async {
    try {
      await _deleteKey(id, url);
    } catch (_) {}
  }

  _PeerRecord _require(String id) {
    for (final record in _records) {
      if (record.id == id) return record;
    }
    throw const SyncTrouble(SyncTrouble.missing);
  }

  void _publish() {
    _view = List<SyncPeer>.unmodifiable([
      for (final record in _records)
        SyncPeer(
          id: record.id,
          url: record.url,
          state: record.state,
          enabled: record.enabled,
          hasKey: record.hasKey,
          trouble: record.trouble,
          durable: record.durable,
          alignedAt: record.alignedAt,
          behind: record.behind,
        ),
    ]);
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    if (_disposed) return;
    _disposed = true;
    super.dispose();
  }

  static String _newPeerId() {
    final time = DateTime.now().microsecondsSinceEpoch.toRadixString(36);
    return 'peer-$time-${(_peerSerial++).toRadixString(36)}';
  }

  static String _preferencesKey(String vaultPath, String deviceId) =>
      'synap.sync.peers.v1.${_token(_canonicalPath(vaultPath))}.${_token(deviceId)}';

  static String _securePrefixFor(String vaultPath, String deviceId) =>
      'synap.sync.key.v1.${_token(_canonicalPath(vaultPath))}.${_token(deviceId)}.';

  static String _canonicalPath(String path) {
    try {
      return Directory(path).absolute.path;
    } catch (_) {
      return path;
    }
  }

  static String _token(String value) =>
      base64Url.encode(utf8.encode(value)).replaceAll('=', '');
}

class _PeerRecord {
  _PeerRecord({
    required this.id,
    required this.url,
    required this.enabled,
    required this.hasKey,
    required this.state,
  });

  final String id;
  String url;
  bool enabled;
  bool hasKey;
  String state;
  String? trouble;
  bool? durable;
  DateTime? alignedAt;
  int? behind;

  /// Nothing the native side said before still holds.
  void reset(String next) {
    state = next;
    trouble = null;
    durable = null;
    alignedAt = null;
    behind = null;
  }
}
