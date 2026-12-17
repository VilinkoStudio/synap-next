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

  static const Set<String> _knownStates = <String>{
    SyncPeer.connecting,
    SyncPeer.syncing,
    SyncPeer.live,
    SyncPeer.retrying,
    SyncPeer.paused,
    SyncPeer.error,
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
  String? _error;
  String? _loadError;
  Future<void> _queue = Future<void>.value();
  Future<void>? _refreshFuture;
  bool _disposed = false;

  @override
  List<SyncPeer> get peers => _view;

  @override
  bool get busy => _busyCount > 0;

  @override
  String? get error => _loadError ?? _error;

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
          _error = _userMessage(error);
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
            throw const SyncPeerError('该中继地址已存在');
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
    record.message = null;
    record.retrySecs = null;
    if (record.enabled) record.state = SyncPeer.connecting;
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
    final previousEnabled = record.enabled;
    final previousState = record.state;
    final previousMessage = record.message;
    final previousRetry = record.retrySecs;
    if (enabled) {
      record.enabled = true;
      record.state = SyncPeer.connecting;
      record.message = null;
      record.retrySecs = null;
      try {
        await _persist();
      } catch (error) {
        record.enabled = previousEnabled;
        record.state = previousState;
        record.message = previousMessage;
        record.retrySecs = previousRetry;
        _publish();
        rethrow;
      }
      _publish();
      await _start(record);
      return;
    }
    // Stop first: a failed stop must keep the peer visible and enabled rather
    // than persisting a paused row while the native worker is still running.
    await _stop(record);
    record.enabled = false;
    record.state = SyncPeer.paused;
    record.message = null;
    record.retrySecs = null;
    try {
      await _persist();
    } catch (error) {
      record.enabled = previousEnabled;
      record.state = previousState;
      record.message = previousMessage;
      record.retrySecs = previousRetry;
      _publish();
      rethrow;
    }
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
      throw const SyncPeerError('该同步对端已暂停，请先启用再重新连接');
    }
    await _start(record);
  });

  @override
  Future<void> refresh() {
    if (_disposed) return Future<void>.value();
    final running = _refreshFuture;
    if (running != null) return running;
    late final Future<void> tracked;
    tracked = _queue
        .then((_) => _refreshNow())
        .whenComplete(() {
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
      _error = _userMessage(error);
    }
    _publish();
  }

  Future<void> _mutate(Future<void> Function() action) {
    if (_disposed) {
      return Future<void>.error(const SyncPeerError('同步设置已关闭'));
    }
    final result = _queue.then((_) async {
      if (_disposed) throw const SyncPeerError('同步设置已关闭');
      _busyCount++;
      _error = null;
      _publish();
      try {
        await action();
      } catch (error) {
        final message = _userMessage(error);
        _error = message;
        _publish();
        throw SyncPeerError(message);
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
    record.state = SyncPeer.connecting;
    record.message = null;
    record.retrySecs = null;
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
          throw const SyncPeerError('无法从系统密钥库读取 API 密钥，请重新保存同步对端');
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
      _markPeerError(record, error);
      rethrow;
    }
    _publish();
  }

  Future<void> _stop(_PeerRecord record) async {
    try {
      final status = await _invoke('stop', id: record.id);
      _applyStatus(status);
    } catch (error) {
      _error = _userMessage(error);
      _publish();
      throw SyncPeerError(_error!);
    }
    _publish();
  }

  void _markPeerError(_PeerRecord record, Object error) {
    record.state = SyncPeer.error;
    record.message = _userMessage(error);
    record.retrySecs = null;
    _publish();
  }

  Future<Map<String, dynamic>> _invoke(
    String action, {
    String? id,
    String? url,
    String? apiKey,
  }) async {
    try {
      final raw = await _call(
        session: _session,
        action: action,
        id: id,
        url: url,
        apiKey: apiKey,
      );
      return _decode(raw);
    } catch (error) {
      throw SyncPeerError(_scrub(_userMessage(error), apiKey));
    }
  }

  Map<String, dynamic> _decode(String raw) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      throw const SyncPeerError('同步服务返回了无法识别的数据');
    }
    if (decoded is Map<String, dynamic>) return decoded;
    if (decoded is Map) return decoded.cast<String, dynamic>();
    throw const SyncPeerError('同步服务返回了无法识别的数据');
  }

  void _applyStatus(Map<String, dynamic> status) {
    final rawPeers = status['peers'];
    if (rawPeers == null) return;
    if (rawPeers is! Map) {
      throw const SyncPeerError('同步服务返回了无法识别的状态');
    }
    final active = <String, Map<dynamic, dynamic>>{};
    rawPeers.forEach((key, value) {
      if (key is String && value is Map) active[key] = value;
    });
    for (final record in _records) {
      if (!record.enabled) {
        record.state = SyncPeer.paused;
        record.message = null;
        record.retrySecs = null;
        continue;
      }
      final entry = active[record.id];
      if (entry == null) {
        if (record.state == SyncPeer.error) continue;
        record.state = SyncPeer.connecting;
        record.message = null;
        record.retrySecs = null;
        continue;
      }
      final state = entry['state'];
      record.state = state is String && _knownStates.contains(state)
          ? state
          : SyncPeer.connecting;
      final message = entry['message'];
      record.message = message is String && message.trim().isNotEmpty
          ? _clip(message.trim())
          : null;
      final retry = entry['retry_secs'];
      record.retrySecs = retry is int
          ? (retry < 0 ? null : retry)
          : retry is num
          ? (retry < 0 ? null : retry.toInt())
          : null;
    }
  }

  Future<SharedPreferences> _preferences() async {
    try {
      return _prefs ??= await SharedPreferences.getInstance();
    } catch (_) {
      throw const SyncPeerError('无法访问本机偏好存储');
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
        } on SyncPeerError {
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
    } catch (error) {
      _loadError = '无法读取同步设置：${_userMessage(error)}';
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
    try {
      final ok = await prefs.setString(_prefsKey, payload);
      if (!ok) throw const SyncPeerError('保存同步设置失败');
    } on SyncPeerError {
      rethrow;
    } catch (_) {
      throw const SyncPeerError('保存同步设置失败');
    }
    _loadError = null;
  }

  String _secureKey(String id, String url) =>
      '$_securePrefix${_token(id)}.${_token(url)}';

  Future<void> _writeKey(String id, String url, String value) async {
    final key = _secureKey(id, url);
    try {
      await _storage.write(key: key, value: value);
      final stored = await _storage.read(key: key);
      if (stored != value) {
        throw const SyncPeerError('系统密钥库写入校验失败，请重试');
      }
    } on SyncPeerError {
      rethrow;
    } catch (_) {
      throw const SyncPeerError('无法写入系统密钥库中的 API 密钥');
    }
  }

  Future<String?> _readKey(String id, String url) async {
    try {
      final value = await _storage.read(key: _secureKey(id, url));
      return value == null || value.isEmpty ? null : value;
    } catch (_) {
      throw const SyncPeerError('无法读取系统密钥库中的 API 密钥');
    }
  }

  Future<void> _deleteKey(String id, String url) async {
    final key = _secureKey(id, url);
    try {
      await _storage.delete(key: key);
      final stored = await _storage.read(key: key);
      if (stored != null && stored.isNotEmpty) {
        throw const SyncPeerError('系统密钥库删除校验失败，请重试');
      }
    } on SyncPeerError {
      rethrow;
    } catch (_) {
      throw const SyncPeerError('无法删除系统密钥库中的 API 密钥');
    }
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
    throw const SyncPeerError('同步对端不存在，请刷新后重试');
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
          message: record.message,
          retrySecs: record.retrySecs,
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

  static String _scrub(String message, String? secret) {
    if (secret == null || secret.isEmpty) return message;
    return message.replaceAll(secret, '••••••');
  }

  static String _userMessage(Object error) {
    var message = error is SyncPeerError
        ? error.message
        : error is FormatException
        ? error.message.toString()
        : error.toString();
    if (message.startsWith('Bad state: ')) {
      message = message.substring('Bad state: '.length);
    } else if (message.startsWith('Exception: ')) {
      message = message.substring('Exception: '.length);
    }
    try {
      final decoded = jsonDecode(message);
      if (decoded is Map) {
        final inner = decoded['error'];
        if (inner is Map && inner['message'] is String) {
          message = inner['message'] as String;
        }
      }
    } catch (_) {
      // Not a JSON error envelope; keep the plain message.
    }
    return _clip(message);
  }

  static String _clip(String value) {
    final text = value.replaceAll(RegExp(r'\s+'), ' ').trim();
    if (text.isEmpty) return '同步服务暂不可用，请稍后重试';
    return text.length <= 240 ? text : '${text.substring(0, 240)}…';
  }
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
  String? message;
  int? retrySecs;
}
