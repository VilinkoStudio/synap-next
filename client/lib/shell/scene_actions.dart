import 'package:flutter/foundation.dart' show mapEquals;
import 'package:flutter/material.dart';

import '../backend/record_actions.dart';
import '../backend/synap_backend.dart';
import '../backend/workspace_controller.dart';
import '../backend/workspace_pages.dart';
import '../design/markdown/markdown_syntax.dart' show markdownFirstLine;
import '../scene/declarative_view.dart';
import '../scene/view_matcher.dart';
import '../scene/view_types.dart';
import '../store/ui_settings.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart' show refIdOf;
import '../writing/writing.dart';
import '../writing/writing_view.dart';
import 'delete_confirmation.dart';

bool entityAllowsDeletion(Map entity) {
  final heads = entity['heads'] ?? 1;
  return entity['deleted'] != true &&
      entity['error'] == null &&
      heads == 1 &&
      entity['stale'] != true &&
      entity['writable'] != false &&
      entity['schema'] is String &&
      entity['schema'] != workspacePageSchema &&
      entity['traits'] is Map;
}

DeleteTarget deletionTargetOf(Map entity) {
  final traits = entity['traits'];
  final context = traits is Map ? traits['std/Context@1'] : null;
  if (context is Map && context['members'] is List) {
    return DeleteTarget.context;
  }
  final schema = entity['schema'];
  if (schema == 'std/record@1' || schema == 'synap.workspace/note@1') {
    return DeleteTarget.note;
  }
  if (traits is Map && traits['std/HasText@1'] is Map) {
    return DeleteTarget.note;
  }
  return DeleteTarget.record;
}

String deletionTitleOf(Map entity, String fallbackId) {
  final traits = entity['traits'];
  if (traits is Map) {
    final titled = traits['std/Titled@1'];
    final title = titled is Map ? titled['title'] : null;
    if (title is String && title.trim().isNotEmpty) return title.trim();
    final text = traits['std/HasText@1'];
    final body = text is Map ? text['body'] : null;
    if (body is String && body.trim().isNotEmpty) {
      return markdownFirstLine(body) ?? body.trim().split('\n').first;
    }
  }
  return fallbackId;
}

bool contextListsMember(Map contextEntity, String memberId) {
  if (contextEntity['deleted'] == true || contextEntity['error'] != null) {
    return false;
  }
  final traits = contextEntity['traits'];
  final context = traits is Map ? traits['std/Context@1'] : null;
  final members = context is Map ? context['members'] : null;
  if (members is! List) return false;
  for (final item in members) {
    if (refIdOf(item) == memberId || item == memberId) return true;
  }
  return false;
}

Future<bool> isIdentifiedMember({
  required SynapBackend backend,
  required String contextId,
  required String memberId,
}) async {
  if (contextId == memberId) return false;
  final context = await backend.getEntity(contextId);
  return contextListsMember(context, memberId);
}

Map<String, dynamic> _traits(Map entity) {
  if (entity['deleted'] == true ||
      entity['error'] != null ||
      entity['heads'] != 1 ||
      entity['stale'] == true ||
      entity['writable'] == false ||
      entity['traits'] is! Map) {
    throw StateError('资料已变化或只读，请重新打开');
  }
  return Map<String, dynamic>.from(entity['traits'] as Map)
    ..removeWhere((_, v) => v is! Map || v['error'] != null);
}

typedef _Option = ({
  IconData icon,
  String label,
  Future<String?> Function() run,
});

Future<String?> _choose(BuildContext context, List<_Option> options) async {
  final chosen = await showModalBottomSheet<_Option>(
    context: context,
    useSafeArea: true,
    builder: (ctx) => SafeArea(
      child: ListView(
        shrinkWrap: true,
        children: [
          for (final option in options)
            ListTile(
              leading: Icon(option.icon),
              title: Text(option.label),
              onTap: () => Navigator.pop(ctx, option),
            ),
        ],
      ),
    ),
  );
  if (!context.mounted || chosen == null) return null;
  return chosen.run();
}

/// A form is bound to the destination that offered it, even if the directory
/// or the active backend changes while the dialog is open.
Future<String?> showSceneCreateMenu(
  BuildContext context, {
  required SynapBackend backend,
  required WorkspaceViewport viewport,
  required String initialText,
  required Writing writing,
  ({String? id})? destination,
}) async {
  final workspace = viewport.workspace;
  final origin = viewport.origin;
  final page = viewport.currentPage?.id;
  final detail = viewport.currentEntityId;
  final pageView = viewport.currentPage?.viewId;
  final pageEntity = viewport.currentPage?.entityId;
  final target = destination == null
      ? await viewport.resolveCaptureContext()
      : destination.id;
  void guard() {
    if (!context.mounted ||
        !workspace.isBoundTo(backend) ||
        !origin.isCurrent ||
        viewport.currentPage?.id != page ||
        viewport.currentPage?.viewId != pageView ||
        viewport.currentEntityId != detail ||
        (destination == null &&
            target != null &&
            viewport.currentPage?.entityId != target)) {
      throw StateError('记录位置已变化，请重新打开');
    }
  }

  guard();
  final source = target == null ? null : await backend.getEntity(target);
  Future<PageTabs?> resolve(Map entity, Map<String, dynamic> catalog) async {
    final traits = _traits(entity);
    if (traits['std/Context@1']?['members'] is! List) {
      throw StateError('选择的情景已不可用');
    }
    final matcher = ViewMatcher.fromCatalog(catalog);
    if (matcher.views.isEmpty) return null;
    final saved = await SavedViewChoice.readEntity(backend, catalog, target!);
    final pinned =
        saved ?? (target == pageEntity && detail == null ? pageView : null);
    final matches = matcher.match(
      slot: 'root',
      density: Density.page,
      schema: entity['schema'] as String?,
      traits: traits.keys,
      pinnedViewId: pinned,
    );
    final root = PageTabs.root(matches, pinned);
    if (root == null) return null;
    final ast = await matcher.loadAst(backend, root);
    return PageTabs.bind(ast, ViewData(entityId: target, traits: traits));
  }

  final catalog = await backend.catalog();
  final group = source == null ? null : await resolve(source, catalog);
  guard();
  final schemas = (catalog['schemas'] as List? ?? const []).whereType<Map>();
  final available = schemas.map((s) => s['id']).toSet();
  final choices = <_Option>[];
  for (final spec in group?.actions ?? const <PageCreate>[]) {
    final (:label, :schema, :primary, :presets) = spec;
    if (!available.contains(schema)) continue;
    choices.add((
      icon: Icons.add_circle_outline,
      label: label,
      run: () async {
        final schemaInfo = await backend.schemaInfo(schema);
        final signature = schemaInfo['construct']?['args'];
        if (signature is! Map ||
            !presets.keys.every(signature.containsKey) ||
            presets.containsKey(primary) ||
            !signature.containsKey(primary)) {
          throw StateError('创建入口已变化，请刷新后重试');
        }
        final fields = Map<String, dynamic>.from(signature)
          ..removeWhere((k, _) => presets.containsKey(k));
        guard();
        if (!context.mounted) return null;
        return openEntryForm(
          context,
          backend,
          label: label,
          schema: schema,
          parameters: fields,
          prefill: primary,
          selection: initialText,
          create: (values) async {
            guard();
            final refreshed = await backend.getEntity(target!);
            // Reuse the catalog, not the AST cache. A changed view revision
            // rejects the open form without a second full catalog scan.
            final active = await resolve(refreshed, catalog);
            if (refreshed['schema'] != source?['schema'] ||
                active == null ||
                !active.actions.any(
                  (a) =>
                      a.schema == schema &&
                      a.primary == primary &&
                      a.label == label &&
                      mapEquals(a.presets, presets),
                )) {
              throw StateError('创建入口已变化，请重新打开');
            }
            guard();
            return createInScene(backend, schema, {
              ...values,
              ...presets,
            }, target);
          },
        );
      },
    ));
  }
  if (group == null && available.contains('synap.workspace/todo@1')) {
    choices.add((
      icon: Icons.check_box_outlined,
      label: '新建待办',
      run: () => openEntryForm(
        context,
        backend,
        label: '新建待办',
        schema: 'synap.workspace/todo@1',
        parameters: const {'title': 'text'},
        prefill: 'title',
        selection: initialText,
        create: (values) {
          guard();
          return createInScene(
            backend,
            'synap.workspace/todo@1',
            values,
            target,
          );
        },
      ),
    ));
  }
  if (initialText.trim().isNotEmpty && available.contains('std/record@1')) {
    choices.add((
      icon: Icons.link,
      label: '关联资料',
      run: () async {
        final id = await _pickRecord(context, backend);
        if (id == null) return null;
        guard();
        final receipt = await writing.submit(
          to: () async => switch (writing.target) {
            NewRecord(:final place, :final into) => NewRecord(
              place: place,
              context: target,
              into: into,
              attributes: {
                'source': {r'$ref': id},
              },
            ),
            BodyEdit() => throw StateError('正在改的正文不能再关联来源'),
          },
        );
        if (receipt == null) throw StateError(writing.trouble ?? '没有保存');
        return receipt.entity;
      },
    ));
  } else if (target != null && initialText.trim().isEmpty) {
    choices.add((
      icon: Icons.library_add_outlined,
      label: '收录已有资料',
      run: () async {
        final id = await _pickRecord(context, backend);
        if (id == null) return null;
        if (id == target) throw StateError('不能把情景收录到自身');
        guard();
        await backend.callEntity(target, 'std/Context@1', 'add_member', {
          'member': {r'$ref': id},
        });
        return id;
      },
    ));
  }
  if (choices.isEmpty) throw StateError('当前页面没有其他创建入口');
  if (!context.mounted) return null;
  return _choose(context, choices);
}

Future<void> showSceneRowActions(
  BuildContext context, {
  required SynapBackend backend,
  required String contextId,
  required String entityId,
  WorkspaceViewport? viewport,
}) async {
  try {
    final workspace = viewport?.workspace;
    final origin = viewport?.origin;
    final generation = workspace?.generation;
    final source = await backend.getEntity(entityId);
    final traits = _traits(source);
    final catalog = await backend.catalog();
    final member = await isIdentifiedMember(
      backend: backend,
      contextId: contextId,
      memberId: entityId,
    );
    bool bound() =>
        viewport == null ||
        (origin!.isCurrent &&
            workspace!.isBoundTo(backend) &&
            workspace.generation == generation);

    Future<Map<String, dynamic>> check([RecordEntry? entry]) async {
      final current = await backend.getEntity(entityId);
      final now = _traits(current);
      if (!context.mounted ||
          current['schema'] != source['schema'] ||
          !bound() ||
          (entry != null &&
              !recordEntries(
                catalog,
                now,
              ).any((v) => v.schema == entry.schema))) {
        throw StateError('原文已变化，请重新打开');
      }
      return current;
    }

    if (!context.mounted || !bound()) return;
    final title = deletionTitleOf(source, entityId);
    final canDelete =
        workspace != null &&
        workspace.canDelete(entityId) &&
        entityAllowsDeletion(source);
    final id = await _choose(context, [
      if (QuickRecord.fromCatalog(catalog) == QuickRecord.record)
        (
          icon: Icons.reply_outlined,
          label: '接着写',
          run: () async {
            final target = NewRecord(
              place: 'previous:$entityId',
              context: contextId,
              into: workspace?.contextTitle(contextId),
              attributes: {
                'previous': {r'$ref': entityId},
              },
            );
            final writing = WritingShelf.of(backend).begin(target);
            final receipt = await openWritingPage(
              context,
              writing,
              title: '接着「$title」写',
              onSubmit: () => writing.submit(
                to: writing.isEdit
                    ? null
                    : () async {
                        await check();
                        return target;
                      },
              ),
            );
            return receipt?.entity;
          },
        ),
      for (final entry in recordEntries(catalog, traits))
        (
          icon: Icons.add_task,
          label: entry.label,
          run: () async {
            final args = await entry.parameters(backend);
            Future<String> submit(Map<String, dynamic> values) async {
              await check(entry);
              return entry.create(backend, entityId, values);
            }

            if (!context.mounted) return null;
            if (args.isEmpty) return submit({});
            return openEntryForm(
              context,
              backend,
              label: entry.label,
              schema: entry.schema,
              parameters: args,
              prefill: entry.prefill,
              selection: '',
              create: submit,
            );
          },
        ),
      if (member)
        (
          icon: Icons.playlist_remove,
          label: DeleteTarget.membership.label,
          run: () async {
            await check();
            if (!context.mounted) return null;
            if (!await isIdentifiedMember(
              backend: backend,
              contextId: contextId,
              memberId: entityId,
            )) {
              throw StateError('成员关系已变化，请重新打开');
            }
            if (!context.mounted || !bound()) return null;
            final confirmed = await confirmDeletion(
              context,
              DeleteTarget.membership,
              title: title,
            );
            if (!confirmed) return null;
            await check();
            if (!await isIdentifiedMember(
              backend: backend,
              contextId: contextId,
              memberId: entityId,
            )) {
              throw StateError('成员关系已变化，请重新打开');
            }
            if (!context.mounted || !bound()) return null;
            if (workspace != null) {
              await workspace.removeFromContext(contextId, entityId);
            } else {
              await backend.callEntity(
                contextId,
                'std/Context@1',
                'remove_member',
                {
                  'member': {r'$ref': entityId},
                },
              );
            }
            if (context.mounted) {
              ScaffoldMessenger.of(
                context,
              ).showSnackBar(const SnackBar(content: Text('已移出情景')));
            }
            return null;
          },
        ),
      if (canDelete)
        (
          icon: Icons.delete_outline,
          label: deletionTargetOf(source).label,
          run: () async {
            final current = await check();
            if (!bound() ||
                !entityAllowsDeletion(current) ||
                !workspace.canDelete(entityId)) {
              throw StateError('当前记录不能删除');
            }
            if (!context.mounted) return null;
            final target = deletionTargetOf(current);
            final confirmed = await confirmDeletion(
              context,
              target,
              title: deletionTitleOf(current, entityId),
            );
            if (!confirmed) return null;
            final latest = await check();
            if (!context.mounted ||
                !bound() ||
                !entityAllowsDeletion(latest) ||
                deletionTargetOf(latest) != target ||
                !workspace.canDelete(entityId)) {
              throw StateError('当前记录不能删除');
            }
            await workspace.deleteEntity(entityId);
            if (context.mounted) {
              ScaffoldMessenger.of(
                context,
              ).showSnackBar(const SnackBar(content: Text('已删除')));
            }
            return null;
          },
        ),
    ]);
    if (id != null && context.mounted) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('已保存')));
    }
  } catch (e) {
    if (context.mounted) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text('操作失败：$e')));
    }
  }
}

Future<String?> _pickRecord(BuildContext context, SynapBackend backend) =>
    showDialog<String>(
      context: context,
      useRootNavigator: false,
      builder: (_) => _RecordPicker(backend),
    );

class _RecordPicker extends StatefulWidget {
  const _RecordPicker(this.backend);
  final SynapBackend backend;
  @override
  State<_RecordPicker> createState() => _RecordPickerState();
}

class _RecordPickerState extends State<_RecordPicker> {
  List<dynamic>? _hits;
  bool _busy = false;
  String? _error;
  final _text = TextEditingController();
  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  Future<void> _search() async {
    final query = _text.text.trim();
    if (query.isEmpty || _busy) return;
    setState(() {
      _busy = true;
      _hits = null;
      _error = null;
    });
    try {
      final rows = await widget.backend.search(query, limit: 20);
      if (mounted) setState(() => _hits = rows);
    } catch (e) {
      if (mounted) setState(() => _error = '搜索失败：$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: const Text('选择资料'),
    content: SizedBox(
      width: 480,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          TextField(
            controller: _text,
            autofocus: true,
            enabled: !_busy,
            onSubmitted: (_) => _search(),
            textInputAction: TextInputAction.search,
            decoration: InputDecoration(
              labelText: '搜索库内资料',
              suffixIcon: IconButton(
                tooltip: '搜索',
                icon: const Icon(Icons.search),
                onPressed: _search,
              ),
            ),
          ),
          if (_busy) const LinearProgressIndicator(),
          if (_error != null) Text(_error!),
          if (_hits?.isEmpty == true) const Text('没有匹配的资料'),
          Flexible(
            child: SingleChildScrollView(
              child: Column(
                children: [
                  for (final hit in (_hits ?? const []).whereType<Map>())
                    if ((refIdOf(hit['id']) ??
                            (hit['id'] is String ? hit['id'] as String : null))
                        case final String id)
                      ListTile(
                        title: Text(
                          hit['title']?.toString().trim().isNotEmpty == true
                              ? hit['title'] as String
                              : '无标题记录',
                          maxLines: 1,
                        ),
                        subtitle: Text(
                          hit['excerpt']?.toString() ?? '',
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        onTap: () => Navigator.pop(context, id),
                      ),
                ],
              ),
            ),
          ),
        ],
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: const Text('取消'),
      ),
    ],
  );
}
