import 'package:flutter/foundation.dart';

/// A backend that can own relay sync peers (currently the local FFI vault).
///
/// The settings pane checks `backend is SyncPeerHost`; remote HTTP backends do
/// not implement it because relay credentials never leave the native host.
abstract interface class SyncPeerHost {
  SyncPeers get syncPeers;
}

/// One configured relay endpoint.
///
/// [state] is one of [connecting], [syncing], [live], [retrying], [paused] or
/// [error]. [paused] and [error] are local states; the three active states plus
/// [retrying] come from the native coordinator.
@immutable
class SyncPeer {
  const SyncPeer({
    required this.id,
    required this.url,
    this.state = SyncPeer.paused,
    this.enabled = false,
    this.hasKey = false,
    this.message,
    this.retrySecs,
  });

  static const String connecting = 'connecting';
  static const String syncing = 'syncing';
  static const String live = 'live';
  static const String retrying = 'retrying';
  static const String paused = 'paused';
  static const String error = 'error';

  final String id;
  final String url;
  final String state;
  final bool enabled;

  /// True when an API key exists in the native secure store. The key itself is
  /// never part of this model or of the preferences file.
  final bool hasKey;
  final String? message;
  final int? retrySecs;
}

/// User-facing sync failure. [toString] is already safe to show; it never
/// contains an API key or a raw bridge payload.
class SyncPeerError implements Exception {
  const SyncPeerError(this.message);

  final String message;

  @override
  String toString() => message;
}

/// Normalize a relay endpoint without ever accepting embedded credentials.
///
/// Bare hosts get `ws://` and the standard `/v1/sync/ws` path:
/// `relay.example.com` -> `ws://relay.example.com/v1/sync/ws`.
/// Explicit `ws://` / `wss://` URLs keep their path (an empty path defaults to
/// `/v1/sync/ws`). Query strings, fragments, user info and any other scheme are
/// rejected.
String normalizeSyncUrl(String input) {
  final raw = input.trim();
  if (raw.isEmpty) throw const SyncPeerError('请输入中继地址');
  if (raw.contains(RegExp(r'\s'))) {
    throw const SyncPeerError('中继地址不能包含空格');
  }
  final hasScheme = raw.contains('://');
  final candidate = hasScheme
      ? raw
      : raw.startsWith('//')
      ? 'ws:$raw'
      : 'ws://$raw';
  final uri = Uri.tryParse(candidate);
  if (uri == null) throw const SyncPeerError('中继地址格式不正确');
  final scheme = uri.scheme.toLowerCase();
  if (scheme != 'ws' && scheme != 'wss') {
    throw const SyncPeerError('只支持 ws:// 或 wss:// 中继地址');
  }
  if (uri.host.isEmpty) throw const SyncPeerError('中继地址缺少主机名');
  if (uri.userInfo.isNotEmpty) {
    throw const SyncPeerError('中继地址不能包含用户名或密码');
  }
  if (uri.hasQuery) throw const SyncPeerError('中继地址不能包含查询参数');
  if (uri.hasFragment) throw const SyncPeerError('中继地址不能包含片段');
  if (uri.hasPort && (uri.port <= 0 || uri.port > 65535)) {
    throw const SyncPeerError('中继端口无效');
  }
  final path = uri.path.isEmpty || uri.path == '/' ? '/v1/sync/ws' : uri.path;
  return uri
      .replace(
        scheme: scheme,
        path: path,
        query: null,
        fragment: null,
        userInfo: '',
      )
      .toString();
}

/// Relay peers of the currently opened local vault.
///
/// Mutations are serialized, persist before returning, and throw
/// [SyncPeerError] with a message suitable for direct display. [refresh] is
/// safe to call from a timer; it never throws, coalesces concurrent calls and
/// leaves [busy] alone.
abstract class SyncPeers extends ChangeNotifier {
  List<SyncPeer> get peers;
  bool get busy;
  String? get error;

  /// Add a peer or update an existing one.
  ///
  /// [apiKey] `null` keeps the current key, `''` clears it and any other value
  /// replaces it. Changing [url] on an existing peer always clears the old key
  /// unless a non-empty [apiKey] is supplied with the same call; a credential
  /// is never silently forwarded to a different address.
  Future<void> save({String? id, required String url, String? apiKey});

  Future<void> setEnabled(String id, bool enabled);
  Future<void> remove(String id);

  /// Restart one peer. Throws for a disabled peer; use [setEnabled] first.
  Future<void> reconnect(String id);

  /// Ask the native coordinator for the active states. UI owns the timer.
  Future<void> refresh();
}
