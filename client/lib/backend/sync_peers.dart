import 'package:flutter/foundation.dart';

import 'sync_trouble.dart';

export 'sync_trouble.dart';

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
/// [error]. [paused] and [error] (it could not even be started) are local; the
/// others come from the native coordinator.
///
/// A relay is not a device: [alignedAt] says that it holds this library's
/// ciphertext, not that anyone has read it.
@immutable
class SyncPeer {
  const SyncPeer({
    required this.id,
    required this.url,
    this.state = SyncPeer.paused,
    this.enabled = false,
    this.hasKey = false,
    this.trouble,
    this.durable,
    this.alignedAt,
    this.behind,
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

  /// [SyncTrouble.code] while [retrying] or in [error].
  final String? trouble;

  /// Whether the relay keeps its data across a restart; null if it won't say.
  final bool? durable;

  /// When the relay last held exactly what this device holds.
  final DateTime? alignedAt;

  /// Changes made here since then, if they can be counted.
  final int? behind;
}

/// Normalize a relay endpoint without ever accepting embedded credentials.
///
/// Bare hosts get `ws://` and the standard `/v1/sync/ws` path:
/// `relay.example.com` -> `ws://relay.example.com/v1/sync/ws`.
/// Explicit `ws://` / `wss://` URLs keep their path (an empty path defaults to
/// `/v1/sync/ws`). Query strings, fragments, user info and any other scheme are
/// rejected with a [SyncTrouble].
String normalizeSyncUrl(String input) {
  final raw = input.trim();
  if (raw.isEmpty) throw const SyncTrouble(SyncTrouble.addressEmpty);
  final hasScheme = raw.contains('://');
  final candidate = hasScheme
      ? raw
      : raw.startsWith('//')
      ? 'ws:$raw'
      : 'ws://$raw';
  final uri = raw.contains(RegExp(r'\s')) ? null : Uri.tryParse(candidate);
  if (uri == null) throw const SyncTrouble(SyncTrouble.address);
  final scheme = uri.scheme.toLowerCase();
  if (scheme != 'ws' && scheme != 'wss') {
    throw const SyncTrouble(SyncTrouble.addressScheme);
  }
  if (uri.userInfo.isNotEmpty || uri.hasQuery || uri.hasFragment) {
    throw const SyncTrouble(SyncTrouble.addressExtra);
  }
  if (uri.host.isEmpty || uri.hasPort && (uri.port <= 0 || uri.port > 65535)) {
    throw const SyncTrouble(SyncTrouble.address);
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
/// [SyncTrouble]. [refresh] never throws, coalesces concurrent calls and
/// leaves [busy] alone.
abstract class SyncPeers extends ChangeNotifier {
  List<SyncPeer> get peers;
  bool get busy;

  /// Stored settings or their native side could not be read.
  SyncTrouble? get error;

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
