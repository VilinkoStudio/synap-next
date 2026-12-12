/// `SynapBackend`：007 §一的窄腰，视图 / RangeStore / 宿主只依赖它。
///
/// 方法与 002 架构的窄腰一一对应，只有 6 类：
/// open/close、读取原语（get/range/watch）、dispatch 写入口、
/// inspect_entity、元数据目录、sync/export 触发。
/// 本文件只收敛 UI 真正用到的子集；新能力先进契约，再同时出现在两种传输上。
library;

/// 订阅帧：`watch` 产出的已解码消息，与 `read` 的结果同形（006 §10.4）。
/// `type` 为 `snapshot`（整窗快照）或 `error`（`{code, message}`，如
/// `stale_cursor` / `query_too_large`），未知类型由调用方丢掉。
typedef WatchFrame = Map<String, dynamic>;

abstract class SynapBackend {
  /// 节点状态（`/v1/status`）：server 名、root 缩写等；FFI 侧为本地库状态。
  Future<Map<String, dynamic>> status();

  /// 元数据目录：插件 / Schema / Trait / 投影的一行清单（007 §一.5）。
  /// UI 启动清单，不带 AI 的写作指南。
  Future<Map<String, dynamic>> catalog();

  /// 一次性整组快照读：`{"queries": {...}}` → `{"snapshot", "results"}`。
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries);

  /// 同一整组快照读，落在 `draft` 指向的根上（HTTP `POST /v1/read` 的
  /// `draft` 字段；FFI 同一请求体）。缺省读 main 由 [read] 承担；显式空串
  /// 与纯空白是调用错误，绝不是 main。不能读草稿的宿主明确抛错，不悄悄回落。
  Future<Map<String, dynamic>> readIn(Map<String, dynamic> queries, String draft) =>
      throw UnsupportedError('this backend cannot read a draft group');

  /// 订阅推送：首帧是整窗快照，后续帧同形。
  /// 取消订阅即释放该区间的 GC Root（007 §一末）；本地 Drop 流发送端，
  /// 远端关闭 WebSocket。调用方必须在滚走 / 切投影 / dispose 时取消。
  Stream<WatchFrame> watch(Map<String, dynamic> queries);

  /// 实体详情：当前实际具备的 Trait、状态与 history（007 §一.4）。
  Future<Map<String, dynamic>> getEntity(String id);

  /// 唯一写入口：Trait 写方法调用。
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  );

  /// 唯一写入口：按 Schema 构造。
  Future<String> createEntity(String schema, Map<String, dynamic> args);

  /// Search user text on main or one explicit draft. An error (unknown draft,
  /// bad limit) is thrown, never returned as an empty list.
  Future<List<dynamic>> search(String query, {int? limit, String? draft}) =>
      throw UnsupportedError('this backend cannot search');

  /// Append a tombstone on main or one explicit draft.
  Future<void> deleteEntity(String id, {String? draft}) =>
      throw UnsupportedError('this backend cannot delete');

  /// The operations this host really implements (`/v1/capabilities`, FFI
  /// mirror). Same table on both transports; a missing host means it rejects
  /// the operation instead of narrowing it.
  Future<Map<String, dynamic>> capabilities() =>
      throw UnsupportedError('this backend does not declare capabilities');

  /// 按需元数据详情；可带草稿 ID 看未发布的定义（007 §一.5）。
  Future<Map<String, dynamic>> schemaInfo(String id);
  Future<Map<String, dynamic>> traitInfo(String id);
  Future<Map<String, dynamic>> projectionInfo(String id);

  /// 单条声明式 `view` 详情（012 §五.3）：元数据 + 规范化 `render` AST。
  /// 可带草稿 ID 预览未发布的定义；客户端按 `(id, revision)` 缓存。
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft});

  Future<void> close();
}

/// Plugin changes are staged on an explicit draft. Applying a reviewed draft
/// must fail if main has moved since that preview.
abstract interface class PluginManagement {
  Future<Map<String, dynamic>> componentInfo(String id);
  Future<String> pluginSource(String plugin);
  Future<Map<String, dynamic>> stagePlugin(String draft, String source);
  Future<Map<String, dynamic>> stageRemoveView(String draft, String view);
  Future<Map<String, dynamic>> captureDraft(String action, [String? id]);
  // The root comes from the same review response as [draft]; a caller without
  // one must not publish the draft's current contents.
  Future<Map<String, dynamic>> applyReviewedDraft(String draft, String root);
}

/// Commit the record and its context membership as a single draft.
mixin ContextCapture on SynapBackend {
  Future<Map<String, dynamic>> captureDraft(String action, [String? id]);
  Future<Map<String, dynamic>> applyReviewedDraft(String draft, String root);
  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  });
  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  });

  Future<String> captureInContext(
    String schema,
    Map<String, dynamic> args,
    String contextId,
  ) async {
    final draft = (await captureDraft('open'))['id'] as String;
    try {
      final id = await createEntity(schema, args, draft: draft);
      await callEntity(contextId, 'std/Context@1', 'add_member', {
        'member': {r'$ref': id},
      }, draft: draft);
      final review = await captureDraft('changeset', draft);
      final root = review['root'];
      if (root is! String || root.isEmpty) {
        throw StateError('草稿缺少可发布的根，请重新保存');
      }
      final result = await applyReviewedDraft(draft, root);
      if (result['applied'] != true) throw StateError('情景已修改，请重新保存');
      return id;
    } catch (_) {
      try {
        await captureDraft('discard', draft);
      } catch (_) {}
      rethrow;
    }
  }
}
