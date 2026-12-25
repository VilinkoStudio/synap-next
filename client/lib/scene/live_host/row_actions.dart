part of '../live_host_views.dart';

/// 一页上的操作属于打开时的那份库或草稿；换掉以后，等待中的不再发出。
///
/// 重建、行滚出窗口、同库换页都不作废。工作区里的页面看工作区还连不连这份库；
/// 草稿和独立页面没有工作区，看页面还在不在、显示的还是不是它（[shown]）。
bool Function() _bindingOf(
  WorkspaceViewport? viewport,
  SynapBackend backend,
  bool Function() shown,
) {
  final workspace = viewport?.workspace;
  if (workspace == null) return shown;
  final generation = workspace.generation;
  return () =>
      workspace.generation == generation && workspace.isBoundTo(backend);
}

/// 实体的状态不允许写入。能不能做某个具体动作，由各入口另外核对。
bool _writeBlocked(Map entity) =>
    entity['deleted'] == true ||
    entity['error'] != null ||
    entity['writable'] == false ||
    entity['stale'] == true ||
    (entity['heads'] ?? 1) != 1;

/// 详情页要求节点明确报告只有一个 Head，缺席不算。
bool _canWriteRecord(Map entity) =>
    entity['heads'] == 1 && !_writeBlocked(entity);

/// 宿主快捷控件改行上的一个字段。没有证据就没有动作。
///
/// 流式行自带轻量能力，勾选直接写；其他行写前核对能力和原值，
/// 新值已相同不重复写，原值过时不覆盖。两者都不看预览。
HostRowAction? _rowAction(_ViewHost host, _Evidence row, String field) {
  final backend = host.backend;
  final id = row.id;
  if (backend == null || id == null || host.ancestors.contains(id)) return null;
  final direct = row.isStream && field == 'done';
  final value = (direct ? row.traits[_checkable] : row.fields)?[field];
  final trait = switch (field) {
    'done' when value is bool => _checkable,
    'reason' when value is String => 'std/Attention@1',
    'title' when value is String => 'std/Titled@1',
    'body' when value is String => 'std/HasText@1',
    _ => null,
  };
  if (trait == null || !row.capabilities.contains(trait)) return null;
  return (
    entityId: id,
    quickLabel: value is bool ? (value ? '重新打开' : '标记完成') : null,
    moveTo: (next) async {
      if (!host.isCurrent() || (direct && next is! bool)) return;
      try {
        if (!direct) {
          final entity = await backend.getEntity(id);
          if (!host.isCurrent()) return;
          if (entity['deleted'] == true || (entity['heads'] ?? 1) != 1) {
            throw StateError('记录已删除或有冲突');
          }
          final traits = entity['traits'];
          final current = traits is Map ? traits[trait] : null;
          if (current is! Map || !current.containsKey(field)) {
            throw StateError('记录不支持修改该字段');
          }
          if (current[field] == next) return;
          if (current[field] != value) throw StateError('字段已更新，请刷新窗口后重试');
        }
        await backend.callEntity(id, trait, 'set_$field', {field: next});
      } catch (_) {
        if (host.isCurrent()) rethrow;
      }
    },
  );
}

/// 声明式动作写入前，核对行上的证据在最新实体上仍然成立。
///
/// 流式行不核对，避免逐行水合；没有类型化目标的行没有可写的对象。
Future<void> Function(String trait, String method)? _rowGuard(
  _ViewHost host,
  _Evidence row,
) {
  final backend = host.backend;
  final id = row.id;
  if (backend == null || id == null || row.isStream) return null;
  return (trait, _) async {
    if (_changedSince(row, await backend.getEntity(id), trait)
        case final why?) {
      throw StateError(why);
    }
  };
}

/// [row] 显示之后，[current] 上与 [trait] 有关的证据是否变了；没变返回 null。
String? _changedSince(_Evidence row, Map current, String trait) {
  final traits = _traitValues(current['traits']);
  final done = row.fields?['done'];
  if (_writeBlocked(current) ||
      !traits.containsKey(trait) ||
      (trait == _checkable && done is bool && traits[trait]['done'] != done)) {
    return '记录已变化或不可写';
  }
  if (row.projection == _attachmentsProjection &&
      refIdOf(traits[_attachedTo]?['subject']) != row.subject) {
    return '挂载关系已变化';
  }
  return null;
}
