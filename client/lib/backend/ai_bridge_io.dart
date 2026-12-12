import 'dart:async';
import "dart:convert";
import "synap_backend.dart";
import '../bridge_generated/api.dart' as bridge;

Future<String> aiConfigure({
  required String dataDir,
  required bool enabled,
  required String baseUrl,
  required String apiKey,
  required String model,
}) => bridge.bridgeAiConfigure(
  dataDir: dataDir,
  enabled: enabled,
  baseUrl: baseUrl,
  apiKey: apiKey,
  model: model,
);

Future<String> aiStatus() => bridge.bridgeAiStatus();

Future<String> aiEnqueue({
  required String sceneId,
  String? sceneTitle,
  required String text,
  String? intentHint,
}) => bridge.bridgeAiEnqueue(
  sceneId: sceneId,
  sceneTitle: sceneTitle,
  text: text,
  intentHint: intentHint,
);

Stream<String> aiWatchStart(BigInt subId) =>
    bridge.bridgeAiWatchStart(subId: subId);

Future<void> aiWatchCancel(BigInt subId) =>
    bridge.bridgeAiWatchCancel(subId: subId);

Future<String> aiDraftAction({
  required String itemId,
  required String action,
  String? followUp,
}) => bridge.bridgeAiDraftAction(
  itemId: itemId,
  action: action,
  followUp: followUp,
);

Future<SynapBackend> aiDraftBackend(String id) async => _DraftBackend(id);

/// All sample reads and edits stay on the selected draft root.
class _DraftBackend extends SynapBackend {
  _DraftBackend(this.id);
  final _writes = StreamController<void>.broadcast();
  final String id;
  Future<Map<String, dynamic>> _map(Future<String> raw) async =>
      jsonDecode(await raw) as Map<String, dynamic>;
  Future<Map<String, dynamic>> _metadata(String kind, [String? key]) =>
      _map(bridge.bridgeMetadata(kind: kind, id: key, draft: id));
  @override
  Future<Map<String, dynamic>> catalog() => _metadata('catalog');
  @override
  Future<Map<String, dynamic>> schemaInfo(String key) =>
      _metadata('schema', key);
  @override
  Future<Map<String, dynamic>> traitInfo(String key) => _metadata('trait', key);
  @override
  Future<Map<String, dynamic>> projectionInfo(String key) =>
      _metadata('projection', key);
  @override
  Future<Map<String, dynamic>> viewInfo(String key, {String? draft}) =>
      _metadata('view', key);
  @override
  Future<Map<String, dynamic>> getEntity(String key) =>
      _map(bridge.bridgeGetEntity(id: key, draft: id));
  @override
  Future<void> callEntity(
    String key,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    await bridge.bridgeCallEntity(
      id: key,
      traitName: trait,
      method: method,
      argsJson: jsonEncode(args),
      draft: id,
    );
    if (!_writes.isClosed) _writes.add(null);
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    final result = await _map(
      bridge.bridgeCreateEntity(
        schema: schema,
        argsJson: jsonEncode(args),
        draft: id,
      ),
    );
    if (!_writes.isClosed) _writes.add(null);
    return result['id'] as String;
  }

  @override
  Future<Map<String, dynamic>> status() => _map(bridge.bridgeStatus());
  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) =>
      _map(bridge.bridgeRead(
        bodyJson: jsonEncode({'queries': queries, 'draft': id}),
      ));

  /// 草稿没有远端 watch。本地写入只触发“重新读一遍当前窗口”，发 `local`
  /// 帧：它带这一窗口的最新结果，但**不是**根快照，不能被当成远端订阅的
  /// 首帧/推送。连续写入合并成一次重读，晚到的结果不会覆盖新状态。
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    late final StreamController<WatchFrame> out;
    StreamSubscription<void>? writes;
    var closed = false;
    var reading = false;
    var dirty = false;

    Future<void> refresh() async {
      if (reading) {
        dirty = true;
        return;
      }
      reading = true;
      try {
        do {
          dirty = false;
          final result = await read(queries);
          if (closed) return;
          out.add(<String, dynamic>{
            'type': 'local',
            'results': result['results'],
          });
        } while (dirty && !closed);
      } catch (error, stack) {
        if (!closed) out.addError(error, stack);
      } finally {
        reading = false;
      }
    }

    out = StreamController<WatchFrame>(
      onListen: () {
        writes = _writes.stream.listen(
          (_) => unawaited(refresh()),
          onError: (Object error, StackTrace stack) {
            if (!closed) out.addError(error, stack);
          },
          onDone: () {
            if (!closed) {
              closed = true;
              out.close();
            }
          },
        );
        unawaited(refresh());
      },
      onCancel: () async {
        closed = true;
        await writes?.cancel();
      },
    );
    return out.stream;
  }

  @override
  Future<void> close() => _writes.close();
}
