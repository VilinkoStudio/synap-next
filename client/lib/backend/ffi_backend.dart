import 'dart:async';
import 'dart:convert';
import 'dart:io';

import '../bridge_generated/api.dart' as bridge;
import 'sync_peers.dart';
import 'sync_peers_io.dart';
import 'sync_pool.dart';
import 'synap_backend.dart';
import 'vault_security_io.dart';
import 'writing_host.dart';

/// `SynapBackend` 的本地实现：经 `synap-bridge`（FFI）直连本机 Rust 内核（007 §一）。
///
/// 所有入出载荷与 `HttpBackend` 逐字节同形（JSON 字符串），视图、`RangeStore` 与宿主
/// 完全无感底层是本地 FFI 还是远端 HTTP。
/// Web 构建永不 import 本文件（见 `backend_factory.dart` 条件导出）。
class FfiBackend extends SynapBackend
    with DraftWrites
    implements PluginManagement, SyncPeerHost, SyncPoolHost, WritingHost {
  FfiBackend({String? dataDir, this.serverName = 'synap-local'})
    : dataDir = dataDir ?? defaultLocalVaultDir();

  final String dataDir;
  final String serverName;

  static int _nextSubId = 1;
  Future<void>? _openFuture;
  bool _opened = false;
  bool _closed = false;
  SyncPeersController? _syncPeers;
  SyncPoolController? _pool;
  StreamSubscription<void>? _poolChanges;
  String? _syncSession;

  @override
  SyncPool get syncPool => _pool ?? (throw StateError('资料库尚未打开'));

  @override
  void wakeSync() {
    final session = _syncSession;
    if (session == null || _closed) return;
    // 没开同步或已暂停时内核会拒绝，那正是不需要做什么的时候。
    // 有变化会从状态订阅里出来，这里不等结果。
    bridge
        .bridgePool(session: session, request: '{"action":"reconnect"}')
        .ignore();
    bridge.bridgeSync(session: session, action: 'nudge').ignore();
  }

  /// 本实例开出的 watch 订阅；`close()` 逐个取消，不依赖关库顺带清理。
  final Set<BigInt> _subs = <BigInt>{};

  Future<void> _ensureOpen() {
    if (_closed) return Future.error(StateError('本地库连接已关闭'));
    if (_opened) return Future<void>.value();
    return _openFuture ??= _openNow();
  }

  Future<void> _openNow() async {
    try {
      final protection = await vaultProtection(dataDir);
      final String opened;
      if (protection['custody'] == 'external') {
        final master = await vaultMaster(protection['device_id'] as String);
        if (master == null) {
          throw StateError('库已锁定。请在设置的「安全与恢复」中输入恢复码');
        }
        opened = await bridge.bridgeOpenProtectedVault(
          dataDir: dataDir,
          serverName: serverName,
          masterKey: master,
        );
      } else {
        opened = await bridge.bridgeOpenVault(
          dataDir: dataDir,
          serverName: serverName,
        );
      }
      _opened = true;
      // Sync is an optional companion of the vault. A relay/prefs/keychain
      // problem must never turn a successful open into a failed one.
      await _openSync(opened);
    } catch (e) {
      _openFuture = null;
      throw StateError('打开本地库失败（$dataDir）：$e');
    }
  }

  Future<void> _openSync(String openedJson) async {
    try {
      final opened = _decodeMap(openedJson);
      final session = opened['sync_session'];
      final deviceId = opened['device_id'];
      if (session is! String ||
          session.isEmpty ||
          deviceId is! String ||
          deviceId.isEmpty) {
        return;
      }
      _syncSession = session;
      final pool = _pool = SyncPoolController(
        call: (request) =>
            bridge.bridgePool(session: session, request: request),
        suggestedName: _deviceName(),
        copyPath: () => _siblingOf(dataDir),
      );
      final subId = BigInt.from(_nextSubId++);
      _subs.add(subId);
      _poolChanges = bridge
          .bridgePoolWatch(session: session, subId: subId)
          .asyncMap((source) async {
            if (source == 'relay') {
              await _syncPeers?.refresh();
            } else {
              await pool.refresh();
            }
          })
          .listen(null, onError: (Object _) => pool.refresh());
      await pool.refresh();
      final peers = await SyncPeersController.open(
        vaultPath: dataDir,
        deviceId: deviceId,
        session: session,
      );
      _syncPeers = peers;
      await peers.restoreEnabled();
    } catch (_) {
      // Keep the local vault usable even when sync settings cannot load.
    }
  }

  /// Relay peers configured for this vault. Available once [open] succeeded.
  @override
  SyncPeers get syncPeers {
    final peers = _syncPeers;
    if (peers == null) {
      throw StateError('本地库尚未打开，同步设置不可用');
    }
    return peers;
  }

  Map<String, dynamic> _decodeMap(String raw) {
    final decoded = jsonDecode(raw);
    if (decoded is Map<String, dynamic>) return decoded;
    if (decoded is Map) return decoded.cast<String, dynamic>();
    throw StateError('synap-bridge 返回了非对象 JSON：$raw');
  }

  @override
  Future<Map<String, dynamic>> writing(Map<String, dynamic> command) async {
    await _ensureOpen();
    try {
      return _decodeMap(
        await bridge.bridgeWriting(commandJson: jsonEncode(command)),
      );
    } on String catch (raw) {
      throw WritingRefused.parse(raw) ?? StateError(raw);
    }
  }

  @override
  Future<Map<String, dynamic>> status() async {
    await _ensureOpen();
    final raw = await bridge.bridgeStatus();
    return _decodeMap(raw);
  }

  @override
  Future<Map<String, dynamic>> catalog() async {
    await _ensureOpen();
    final raw = await bridge.bridgeMetadata(kind: 'catalog');
    return _decodeMap(raw);
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) =>
      _readGroup(queries, null);

  @override
  Future<Map<String, dynamic>> readIn(
    Map<String, dynamic> queries,
    String draft,
  ) => _readGroup(queries, draft);

  Future<Map<String, dynamic>> _readGroup(
    Map<String, dynamic> queries,
    String? draft,
  ) async {
    await _ensureOpen();
    // Same request body as `POST /v1/read`: draft lives next to the queries.
    final raw = await bridge.bridgeRead(
      bodyJson: jsonEncode({'queries': queries, 'draft': ?draft}),
    );
    return _decodeMap(raw);
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    if (_closed) {
      return Stream<WatchFrame>.error(StateError('本地库连接已关闭'));
    }
    final subId = BigInt.from(_nextSubId++);
    late final StreamController<WatchFrame> frames;
    StreamSubscription<String>? subscription;
    var cancelled = false;
    frames = StreamController<WatchFrame>(
      onListen: () async {
        try {
          await _ensureOpen();
          if (cancelled) return;
          if (_closed) {
            frames.addError(StateError('本地库连接已关闭'));
            await frames.close();
            return;
          }
          _subs.add(subId);
          subscription = bridge
              .bridgeWatchStart(subId: subId, queriesJson: jsonEncode(queries))
              .listen(
                (frame) {
                  try {
                    final value = jsonDecode(frame);
                    if (value is Map) frames.add(value.cast<String, dynamic>());
                  } on FormatException {
                    // Ignore malformed frames from the transport.
                  }
                },
                onError: (Object error, StackTrace stack) {
                  _subs.remove(subId);
                  frames.addError(error, stack);
                },
                onDone: () {
                  _subs.remove(subId);
                  frames.close();
                },
              );
        } catch (error, stack) {
          if (!cancelled) {
            frames.addError(error, stack);
            await frames.close();
          }
        }
      },
      onCancel: () async {
        cancelled = true;
        _subs.remove(subId);
        try {
          await bridge.bridgeWatchCancel(subId: subId);
        } finally {
          await subscription?.cancel();
        }
      },
    );
    return frames.stream;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    await _ensureOpen();
    final raw = await bridge.bridgeGetEntity(id: id);
    return _decodeMap(raw);
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    await _ensureOpen();
    await bridge.bridgeCallEntity(
      id: id,
      traitName: trait,
      method: method,
      argsJson: jsonEncode(args),
      draft: draft,
    );
  }

  @override
  Future<List<dynamic>> search(
    String query, {
    int? limit,
    String? draft,
  }) async {
    await _ensureOpen();
    final raw = await bridge.bridgeSearch(
      query: query,
      limit: limit == null ? null : BigInt.from(limit),
      draft: draft,
    );
    final results = _decodeMap(raw)['results'];
    if (results is List) return results;
    throw StateError('synap-bridge search returned no results array: $raw');
  }

  @override
  Future<void> deleteEntity(String id, {String? draft}) async {
    await _ensureOpen();
    await bridge.bridgeDeleteEntity(id: id, draft: draft);
  }

  @override
  Future<Map<String, dynamic>> capabilities() async {
    await _ensureOpen();
    return _decodeMap(await bridge.bridgeCapabilities());
  }

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    await _ensureOpen();
    final raw = await bridge.bridgeCreateEntity(
      schema: schema,
      argsJson: jsonEncode(args),
      draft: draft,
    );
    final map = _decodeMap(raw);
    final id = map['id'];
    if (id is String) return id;
    return raw;
  }

  @override
  Future<Map<String, dynamic>> captureDraft(String action, [String? id]) async {
    if (action == 'apply') {
      // Publishing needs the root from the review, not just the draft id.
      throw ArgumentError.value(action, 'action', 'use applyReviewedDraft');
    }
    await _ensureOpen();
    return _decodeMap(
      await bridge.bridgeDraft(
        action: action,
        id: id,
        rebase: false,
        limit: BigInt.from(20),
      ),
    );
  }

  @override
  Future<Map<String, dynamic>> componentInfo(String id) async {
    await _ensureOpen();
    return _decodeMap(await bridge.bridgeMetadata(kind: 'component', id: id));
  }

  @override
  Future<String> pluginSource(String plugin) async {
    await _ensureOpen();
    return _decodeMap(
          await bridge.bridgeMetadata(kind: 'plugin_source', id: plugin),
        )['source']
        as String;
  }

  @override
  Future<Map<String, dynamic>> stagePlugin(String draft, String source) async {
    await _ensureOpen();
    return _decodeMap(
      await bridge.bridgePlugin(source: source, install: true, draft: draft),
    );
  }

  @override
  Future<Map<String, dynamic>> stageRemoveView(
    String draft,
    String view,
  ) async {
    await _ensureOpen();
    return _decodeMap(
      await bridge.bridgeStageRemoveView(draft: draft, view: view),
    );
  }

  @override
  Future<Map<String, dynamic>> applyReviewedDraft(
    String draft,
    String root,
  ) async {
    await _ensureOpen();
    return _decodeMap(
      await bridge.bridgeDraft(
        action: 'apply',
        id: draft,
        rebase: false,
        limit: BigInt.from(20),
        expectedRoot: root,
      ),
    );
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async {
    await _ensureOpen();
    final raw = await bridge.bridgeMetadata(kind: 'schema', id: id);
    return _decodeMap(raw);
  }

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async {
    await _ensureOpen();
    final raw = await bridge.bridgeMetadata(kind: 'trait', id: id);
    return _decodeMap(raw);
  }

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async {
    await _ensureOpen();
    final raw = await bridge.bridgeMetadata(kind: 'projection', id: id);
    return _decodeMap(raw);
  }

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    await _ensureOpen();
    final raw = await bridge.bridgeMetadata(kind: 'view', id: id, draft: draft);
    return _decodeMap(raw);
  }

  /// 关掉本实例的全部独立连接：先取消自己开的订阅，再关本地库。
  /// 可重复调用；关后新 `watch`/请求都直接报错。
  @override
  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    try {
      await _openFuture;
    } catch (_) {}
    _syncPeers?.dispose();
    _syncPeers = null;
    _pool?.dispose();
    _pool = null;
    final subs = _subs.toList(growable: false);
    _subs.clear();
    for (final id in subs) {
      try {
        await bridge.bridgeWatchCancel(subId: id);
      } catch (_) {}
    }
    if (_opened) {
      try {
        await bridge.bridgeCloseVault();
      } catch (_) {}
    }
    // FRB completes cancellation only after the Rust sink has been dropped.
    await _poolChanges?.cancel();
    _poolChanges = null;
  }
}

/// 这台机器的名字。手机上系统只给得出 `localhost`，换成人认得的叫法。
String _deviceName() {
  final host = Platform.localHostname.split('.').first;
  if (host.isNotEmpty && host != 'localhost') return host;
  return Platform.isAndroid || Platform.isIOS ? '我的手机' : '我的电脑';
}

/// 新副本放在当前库旁边。带上时间，不会撞上已有的目录。
String _siblingOf(String vault) {
  String two(int value) => '$value'.padLeft(2, '0');
  final now = DateTime.now();
  final name =
      'synap-${now.year}${two(now.month)}${two(now.day)}'
      '-${two(now.hour)}${two(now.minute)}${two(now.second)}';
  final parent = Directory(vault).absolute.parent.path;
  return '$parent${Platform.pathSeparator}$name';
}

/// 本地客户端默认数据目录（与 agent 记忆库 `~/.local/share/synap/memory` 隔离）。
String defaultLocalVaultDir() {
  final home =
      Platform.environment['HOME'] ?? Platform.environment['USERPROFILE'];
  if (home != null && home.isNotEmpty) {
    final sep = Platform.pathSeparator;
    return '$home$sep.local${sep}share${sep}synap${sep}client-vault';
  }
  return '${Directory.systemTemp.path}${Platform.pathSeparator}synap-client-vault';
}
