import 'dart:async';
import 'dart:convert';

import '../bridge_generated/api.dart' as bridge;
import 'synap_backend.dart';

/// `SynapBackend` 的本地实现：经 `synap-bridge`（FFI）用本机内核（007 §一）。
///
/// 与 `HttpBackend` 同颗粒度（对照表见 `crates/synap-bridge/src/api.rs` 头注释）：
/// 进出全是 JSON 字符串，与 HTTP body 同形；watch 帧与 WS 逐字节同形，
/// Dart 侧同一个解析器。`synap-bridge` 只做翻译，零业务逻辑；
/// 新语义只在 `synap-engine::EngineLibrary` 落一次。
/// Web 构建永不 import 本文件（见 `backend_factory.dart` 的条件导出）。
class FfiBackend extends SynapBackend {
  int _lastSubId = 0;

  /// 打开（没有就建）本机库。`dataDir` 如 app support 目录下的 `synap-vault`。
  Future<Map<String, dynamic>> openVault({
    required String dataDir,
    required String serverName,
  }) async {
    final out = await bridge.bridgeOpenVault(dataDir: dataDir, serverName: serverName);
    return _ok(out);
  }

  Map<String, dynamic> _ok(String raw) {
    final decoded = jsonDecode(raw);
    if (decoded is Map<String, dynamic> && decoded.containsKey('error')) {
      throw StateError('bridge: ${decoded['error']}');
    }
    return decoded as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> status() async => _ok(await bridge.bridgeStatus());

  @override
  Future<Map<String, dynamic>> catalog() async =>
      _ok(await bridge.bridgeMetadata(kind: 'catalog'));

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      _ok(await bridge.bridgeRead(queriesJson: jsonEncode(queries)));

  /// 单订阅流：取消时发 `bridge_watch_cancel`（对标 WS `unsubscribe`），
  /// 即释放该区间的 GC Root（007 §一末）。
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final subId = ++_lastSubId;
    final src = bridge.bridgeWatchStart(
      subId: BigInt.from(subId),
      queriesJson: jsonEncode(queries),
    );
    final ctrl = StreamController<WatchFrame>();
    late final StreamSubscription<String> sub;
    ctrl.onListen = () {
      sub = src.listen(
        (text) {
          try {
            final msg = jsonDecode(text);
            if (msg is Map) ctrl.add(msg.cast<String, dynamic>());
          } catch (_) {
            // 坏帧直接丢，不污染窗口。
          }
        },
        onError: ctrl.addError,
        onDone: ctrl.close,
        cancelOnError: false,
      );
    };
    ctrl.onCancel = () async {
      try {
        await sub.cancel();
      } catch (_) {}
      try {
        await bridge.bridgeWatchCancel(subId: BigInt.from(subId));
      } catch (_) {}
    };
    return ctrl.stream;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async =>
      _ok(await bridge.bridgeGetEntity(id: id));

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    await bridge.bridgeCallEntity(
      id: id,
      traitName: trait,
      method: method,
      argsJson: jsonEncode(args),
    );
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    final out = _ok(await bridge.bridgeCreateEntity(
      schema: schema,
      argsJson: jsonEncode(args),
    ));
    final id = out['id'];
    if (id is String) return id;
    throw StateError('bridge: create did not return an id: $out');
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async =>
      _ok(await bridge.bridgeMetadata(kind: 'schema', id: id));

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async =>
      _ok(await bridge.bridgeMetadata(kind: 'trait', id: id));

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async =>
      _ok(await bridge.bridgeMetadata(kind: 'projection', id: id));

  Future<Map<String, dynamic>> describe() async =>
      _ok(await bridge.bridgeMetadata(kind: 'describe'));

  Future<Map<String, dynamic>> draft({
    required String action,
    String? id,
    int? n,
    bool rebase = false,
    int limit = 20,
    Map<String, dynamic>? ops,
  }) async =>
      _ok(await bridge.bridgeDraft(
        action: action,
        id: id,
        n: n,
        rebase: rebase,
        limit: BigInt.from(limit),
        opsJson: ops == null ? null : jsonEncode(ops),
      ));

  @override
  Future<void> close() async {
    try {
      await bridge.bridgeCloseVault();
    } catch (_) {}
  }
}
