import '../store/projection_rows.dart';
import 'synap_backend.dart';

const workspacePages = 'synap.workspace/pages';
const workspaceAllPages = 'synap.workspace/all_pages';
const workspaceContexts = 'synap.workspace/contexts';
const workspaceTodos = 'synap.workspace/todos';
const workspaceContextSchema = 'std/context@1';
const workspacePageSchema = 'synap.workspace/page@1';

typedef WorkspacePage = ({
  String id,
  String title,
  String projection,
  String? viewId,
  String? window,
  List<String> tags,
  int position,
  bool listed,
});

const builtinPageTitles = {
  'sys/timeline': '时间线',
  'synap.workspace/attention': '待处理',
};

WorkspacePage pageFromRow(Map row) {
  final idRef = row['id'];
  final tags = row['tags'];
  return (
    id: idRef is Map ? idRef[r'$ref'] as String : idRef as String,
    title: row['title'] as String,
    projection: row['projection'] as String,
    viewId: row['view_id'] as String?,
    window: row['window'] as String?,
    tags: tags is List
        ? [
            for (final tag in tags)
              if (tag is String) tag,
          ]
        : const [],
    position: row['position'] is int ? row['position'] as int : 0,
    listed: row['listed'] is bool ? row['listed'] as bool : true,
  );
}

typedef WorkspaceContext = ({
  String id,
  String title,
  String body,
  List<String> tags,
  int memberCount,
});

WorkspaceContext contextFromRow(Map row) {
  final idRef = row['id'];
  final tags = row['tags'];
  final body = row['body'];
  final memberCount = row['member_count'];
  return (
    id: idRef is Map ? idRef[r'$ref'] as String : idRef as String,
    title: row['title'] is String ? row['title'] as String : '',
    body: body is String ? body : '',
    tags: tags is List
        ? [
            for (final tag in tags)
              if (tag is String) tag,
          ]
        : const [],
    memberCount: memberCount is int ? memberCount : 0,
  );
}

/// 目录行带 List 字段，记录本身按引用比较；订阅去重需要按值比较。
bool sameWorkspacePages(List<WorkspacePage> a, List<WorkspacePage> b) {
  if (identical(a, b)) return true;
  if (a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    final x = a[i], y = b[i];
    if (x.id != y.id ||
        x.title != y.title ||
        x.projection != y.projection ||
        x.viewId != y.viewId ||
        x.window != y.window ||
        x.position != y.position ||
        x.listed != y.listed ||
        x.tags.length != y.tags.length) {
      return false;
    }
    for (var t = 0; t < x.tags.length; t++) {
      if (x.tags[t] != y.tags[t]) return false;
    }
  }
  return true;
}

/// 情景行同理：标签列表按内容比较。
bool sameWorkspaceContexts(List<WorkspaceContext> a, List<WorkspaceContext> b) {
  if (identical(a, b)) return true;
  if (a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    final x = a[i], y = b[i];
    if (x.id != y.id ||
        x.title != y.title ||
        x.body != y.body ||
        x.memberCount != y.memberCount ||
        x.tags.length != y.tags.length) {
      return false;
    }
    for (var t = 0; t < x.tags.length; t++) {
      if (x.tags[t] != y.tags[t]) return false;
    }
  }
  return true;
}

/// 整份页面目录：跨页拉完 [workspacePages]。
///
/// 查询键保持历史值 `pages`（真后端忽略键名，但测试 fake 按键分发）。
Future<List<WorkspacePage>> readWorkspacePages(
  SynapBackend backend, {
  String projection = workspacePages,
  String queryKey = 'pages',
}) => readProjectionRows(
  backend,
  projection: projection,
  fromRow: pageFromRow,
  queryKey: queryKey,
);

/// 订阅页面目录：每页一个窗口订阅；页边界移动时先重锚后续窗口，
/// 再发布新目录。
Stream<List<WorkspacePage>> watchWorkspacePages(
  SynapBackend backend, {
  String projection = workspacePages,
  String queryKey = 'pages',
}) => watchProjectionRows(
  backend,
  projection: projection,
  fromRow: pageFromRow,
  queryKey: queryKey,
);
