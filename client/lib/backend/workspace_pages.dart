import 'package:flutter/foundation.dart';

import '../store/projection_rows.dart';
import '../store/range_store.dart';
import 'synap_backend.dart';

const workspacePages = 'synap.workspace/pages';
const workspaceAllPages = 'synap.workspace/all_pages';
const workspaceContexts = 'synap.workspace/contexts';
const workspaceContextPages = 'synap.workspace/context_pages';
const workspaceTodos = 'synap.workspace/todos';
const workspaceContextSchema = 'std/context@1';
const workspacePageSchema = 'synap.workspace/page@2';
const workspacePageTrait = 'synap.workspace/Page@2';

enum PageGroup { views, contexts, pinned }

/// Context@1 targets have their own names; Page titles are only aliases.
MapEntry<String, String> contextNameFromRow(Map<String, dynamic> row) {
  final ref = row['entity'] ?? row['id'];
  final id = (ref is Map ? ref[r'$ref'] : ref) as String;
  final title = row['entity'] == null ? row['title'] : row['context_title'];
  return MapEntry(id, (title as String?)?.trim() ?? '');
}

/// An entry has its own identity. Neither the target nor its tags own navigation.
@immutable
class WorkspacePage {
  const WorkspacePage({
    required this.id,
    required this.title,
    this.projection,
    this.entityId,
    this.prefix,
    this.window,
    this.viewId,
    this.icon,
    this.position = 0,
    this.listed = true,
  }) : assert((projection == null) != (entityId == null));

  final String id, title;
  final String? projection, entityId, window, viewId, icon;
  final List<Object?>? prefix;
  final int position;
  final bool listed;

  RangeStore? openStore(SynapBackend backend) {
    final name = projection;
    if (name == null) return null;
    return RangeStore(
      backend: backend,
      projection: name,
      prefix: prefix,
      range: window == 'today' ? timelineToday : null,
    )..start();
  }

  bool sameSource(WorkspacePage other) =>
      projection == other.projection &&
      entityId == other.entityId &&
      window == other.window &&
      sameKeyPrefix(prefix, other.prefix);

  @override
  bool operator ==(Object other) =>
      other is WorkspacePage &&
      id == other.id &&
      title == other.title &&
      icon == other.icon &&
      position == other.position &&
      listed == other.listed &&
      viewId == other.viewId &&
      sameSource(other);

  @override
  int get hashCode => Object.hash(
    id,
    title,
    projection,
    entityId,
    window,
    viewId,
    icon,
    position,
    listed,
  );
}

// A key component is a scalar or a tagged scalar such as {$ref: ...}.
bool sameKeyPrefix(List<Object?>? a, List<Object?>? b) {
  if (identical(a, b)) return true;
  if (a == null || b == null || a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    final x = a[i], y = b[i];
    if (x != y && !(x is Map && y is Map && mapEquals(x, y))) return false;
  }
  return true;
}

/// Timeline keys start with -HLC.physical_ms. Use local calendar boundaries,
/// not 24-hour offsets (DST); negating reverses both endpoint inclusions.
KeyRange timelineToday(DateTime now) {
  final start = DateTime(now.year, now.month, now.day);
  final end = DateTime(now.year, now.month, now.day + 1);
  return (
    start: 1 - end.millisecondsSinceEpoch,
    end: 1 - start.millisecondsSinceEpoch,
    expires: end,
  );
}

WorkspacePage pageFromRow(Map row) {
  final id = row['id'];
  final target = row['entity'];
  final name = row['projection'];
  final prefix = row['prefix'];
  final window = row['window'];
  if ((target == null) == (name == null) ||
      (name != null && (name is! String || name.trim().isEmpty)) ||
      (prefix != null && prefix is! List) ||
      (target != null &&
          (target is! Map || target[r'$ref'] is! String || prefix != null)) ||
      (window != null &&
          (window != 'today' || name != 'sys/timeline' || prefix != null))) {
    throw FormatException('页面「${row['title']}」的数据来源无效');
  }
  return WorkspacePage(
    id: id[r'$ref'] as String,
    title: row['title'] as String,
    projection: name,
    entityId: target?[r'$ref'] as String?,
    prefix: prefix,
    window: window,
    viewId: row['view_id'] as String?,
    icon: row['icon'] as String?,
    position: row['position'] as int? ?? 0,
    listed: row['listed'] as bool? ?? true,
  );
}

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
