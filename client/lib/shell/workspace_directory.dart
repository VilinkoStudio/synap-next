import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/workspace_pages.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../views/generic_trait_view.dart' show shortId;

import 'delete_confirmation.dart';
part 'workspace_page_menu.dart';

typedef DirectoryItem = ({
  String id,
  String title,
  IconData icon,
  bool listed,
  bool entity,
});

// Presentation vocabulary only. An icon never determines membership or the source.
const _icons = <String, (String, IconData)>{
  'recent': ('历史', Icons.history_outlined),
  'today': ('日历', Icons.today_outlined),
  'todos': ('清单', Icons.checklist_outlined),
  'attention': ('收件箱', Icons.inbox_outlined),
  'context': ('图层', Icons.layers_outlined),
  'bookmark': ('书签', Icons.bookmark_border_rounded),
  'book': ('书本', Icons.menu_book_outlined),
  'star': ('星标', Icons.star_border_rounded),
  'chart': ('图表', Icons.bar_chart_rounded),
  'folder': ('文件夹', Icons.folder_outlined),
  'flag': ('旗帜', Icons.flag_outlined),
  'idea': ('灵感', Icons.lightbulb_outline_rounded),
};

extension on PageGroup {
  String get label => switch (this) {
    PageGroup.views => '视图',
    PageGroup.contexts => '情景',
    PageGroup.pinned => '资料',
  };
}

IconData workspacePageIcon(WorkspacePage page, PageGroup group) =>
    _icons[page.icon]?.$2 ??
    switch (group) {
      PageGroup.views => Icons.view_stream_outlined,
      PageGroup.contexts => Icons.layers_outlined,
      PageGroup.pinned => Icons.bookmark_border_rounded,
    };

DirectoryItem _directoryItem(
  WorkspaceController workspace,
  WorkspacePage page,
) => (
  id: page.id,
  title: page.title,
  icon: workspacePageIcon(page, workspace.groupOf(page)),
  listed: page.listed,
  entity: page.entityId != null,
);

/// Search and the visual directory share the same Page IDs and group order.
List<DirectoryItem> workspaceDirectory(
  WorkspaceController workspace, {
  bool includeHidden = false,
}) => [
  for (final group in PageGroup.values)
    for (final page in workspace.pages)
      if (workspace.groupOf(page) == group) _directoryItem(workspace, page),
  if (includeHidden)
    for (final page in workspace.allPages)
      if (!page.listed) _directoryItem(workspace, page),
];

/// 新建情景：只收标题和可选正文，并登记为页面。
Future<void> createWorkspaceContext(
  BuildContext context,
  WorkspaceViewport viewport, {
  VoidCallback? onCreated,
}) async {
  final origin = viewport.origin;
  final drafted = await showDialog<({String title, String body})>(
    context: context,
    builder: (_) => const _CreateContextDialog(),
  );
  if (drafted == null || !context.mounted || !origin.isCurrent) {
    return;
  }
  try {
    final active = await viewport.createContext(
      title: drafted.title,
      body: drafted.body,
    );
    if (active && context.mounted) onCreated?.call();
  } catch (error) {
    if (context.mounted) {
      _report(context, '新建情景失败：$error');
    }
  }
}

/// 把当前详情栈顶部的实体固定成页面。没有详情时不做任何事。
Future<void> pinWorkspaceEntity(
  BuildContext context,
  WorkspaceViewport viewport, {
  String? title,
}) async {
  final id = viewport.currentEntityId;
  if (id == null) return;
  final name = title?.trim();
  try {
    await viewport.workspace.pinEntity(
      id,
      name == null || name.isEmpty ? '记录 ${shortId(id)}' : name,
    );
    if (context.mounted) _report(context, '已添加到侧栏');
  } catch (error) {
    if (context.mounted) _report(context, '添加到侧栏失败：$error');
  }
}

void _report(BuildContext context, String message) {
  ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(message)));
}

/// Desktop and mobile present the same page directory.
class WorkspacePageDirectory extends StatefulWidget {
  const WorkspacePageDirectory({
    super.key,
    required this.viewport,
    required this.onOpen,
    this.onCreated,
  });

  final WorkspaceViewport viewport;
  final ValueChanged<String> onOpen;
  final VoidCallback? onCreated;

  @override
  State<WorkspacePageDirectory> createState() => _WorkspacePageDirectoryState();
}

class _WorkspacePageDirectoryState extends State<WorkspacePageDirectory> {
  final _collapsed = <PageGroup>{};
  bool _revealed = false;
  int? _generation;

  @override
  void didUpdateWidget(WorkspacePageDirectory oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.viewport != widget.viewport ||
        _generation != widget.viewport.workspace.generation) {
      _collapsed.clear();
      _revealed = false;
    }
  }

  Widget _group(
    PageGroup group,
    List<WorkspacePage> pages, {
    VoidCallback? onAdd,
  }) {
    final expanded = !_collapsed.contains(group);
    final workspace = widget.viewport.workspace;
    final generation = workspace.generation;
    final canDrag = workspace.canReorderPages && pages.length > 1;
    final t = SynapTokens.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 10),
        Row(
          children: [
            Expanded(
              child: Semantics(
                expanded: expanded,
                button: true,
                child: InkWell(
                  borderRadius: BorderRadius.circular(t.navRadius),
                  onTap: () => setState(() {
                    if (!_collapsed.remove(group)) _collapsed.add(group);
                  }),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 10,
                      vertical: 7,
                    ),
                    child: Row(
                      children: [
                        Text(group.label, style: t.sectionLabelStyle),
                        const SizedBox(width: 3),
                        Icon(
                          expanded
                              ? Icons.keyboard_arrow_down_rounded
                              : Icons.chevron_right_rounded,
                          size: 14,
                          color: t.textMuted,
                        ),
                        const Spacer(),
                        if (!expanded)
                          Text(
                            '${pages.length}',
                            style: t.textStyle(SynapTextRole.caption),
                          ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
            if (onAdd != null)
              SynapIconButton(
                tooltip: group == PageGroup.views ? '添加视图' : '新建情景',
                icon: Icons.add_rounded,
                size: 16,
                onPressed: onAdd,
              ),
          ],
        ),
        if (expanded && !canDrag)
          for (final page in pages) _tile(page)
        else if (expanded)
          ReorderableListView.builder(
            key: ValueKey((generation, group)),
            primary: false,
            shrinkWrap: true,
            padding: EdgeInsets.zero,
            physics: const NeverScrollableScrollPhysics(),
            buildDefaultDragHandles: false,
            itemCount: pages.length,
            itemBuilder: (_, index) =>
                _tile(pages[index], index: index, group: pages),
            onReorderItem: (from, to) {
              if (generation != workspace.generation || from == to) return;
              _change(
                context,
                () => workspace.moveWithinGroup(pages[from].id, pages[to].id),
              );
            },
          ),
      ],
    );
  }

  Widget _tile(WorkspacePage page, {int? index, List<WorkspacePage>? group}) =>
      _DirectoryRow(
        key: ValueKey(page.id),
        viewport: widget.viewport,
        page: page,
        onOpen: () => widget.onOpen(page.id),
        index: index,
        group: group,
      );

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.viewport,
      builder: (context, _) => _directory(context),
    );
  }

  Widget _directory(BuildContext context) {
    final viewport = widget.viewport;
    final workspace = viewport.workspace;
    _generation = workspace.generation;
    final groups = <PageGroup, List<WorkspacePage>>{};
    for (final page in workspace.pages) {
      (groups[workspace.groupOf(page)] ??= []).add(page);
    }
    final hidden = [
      for (final page in workspace.allPages)
        if (!page.listed) page,
    ];
    final available = hidden.where((page) => page.projection != null);
    final canAddView = available.isNotEmpty;
    void addView() => _addView(context, workspace, available);
    void create() =>
        createWorkspaceContext(context, viewport, onCreated: widget.onCreated);
    final reveal = _revealed;
    final caption = SynapTokens.of(context).textStyle(SynapTextRole.caption);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (groups[PageGroup.views] case final views?)
          _group(PageGroup.views, views, onAdd: canAddView ? addView : null)
        else if (canAddView)
          SynapNavTile(
            icon: Icons.add_rounded,
            label: '添加视图',
            selected: false,
            compact: true,
            onTap: addView,
          ),
        if (groups[PageGroup.contexts] case final contexts?)
          _group(PageGroup.contexts, contexts, onAdd: create)
        else
          SynapNavTile(
            icon: Icons.add_rounded,
            label: '新建情景',
            selected: false,
            compact: true,
            onTap: create,
          ),
        if (groups[PageGroup.pinned] case final records?)
          _group(PageGroup.pinned, records),
        if (groups.isEmpty && hidden.isEmpty)
          Padding(
            padding: const EdgeInsets.all(10),
            child: Text('当前库还没有页面。新建情景后会出现在这里。', style: caption),
          ),
        if (groups.isEmpty && hidden.isNotEmpty && !reveal) ...[
          Padding(
            padding: const EdgeInsets.all(10),
            child: Text('侧栏里的页面都已隐藏。可以打开或恢复它们。', style: caption),
          ),
          SynapButton(
            label: '显示隐藏页面',
            icon: Icons.visibility_outlined,
            compact: true,
            onPressed: () => setState(() => _revealed = true),
          ),
        ],
        if (hidden.isNotEmpty && (groups.isNotEmpty || reveal)) ...[
          const SizedBox(height: 12),
          SynapNavTile(
            icon: reveal
                ? Icons.visibility_outlined
                : Icons.visibility_off_outlined,
            label: reveal ? '收起隐藏页面' : '隐藏的页面',
            selected: false,
            compact: true,
            onTap: () => setState(() => _revealed = !_revealed),
          ),
        ],
        for (final page in hidden)
          if (reveal || page.id == viewport.currentPage?.id) _tile(page),
      ],
    );
  }
}

class _CreateContextDialog extends StatefulWidget {
  const _CreateContextDialog();

  @override
  State<_CreateContextDialog> createState() => _CreateContextDialogState();
}

class _CreateContextDialogState extends State<_CreateContextDialog> {
  final _title = TextEditingController();
  final _body = TextEditingController();

  @override
  void dispose() {
    _title.dispose();
    _body.dispose();
    super.dispose();
  }

  void _submit() {
    final title = _title.text.trim();
    if (title.isEmpty) return;
    Navigator.pop(context, (title: title, body: _body.text.trim()));
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('新建情景'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          SynapTextField(
            controller: _title,
            autofocus: true,
            hintText: '情景名称',
            onSubmitted: (_) => _submit(),
          ),
          const SizedBox(height: 10),
          SynapTextField(controller: _body, hintText: '补充说明，可选', maxLines: 3),
        ],
      ),
      actions: [
        SynapButton(
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: () => Navigator.pop(context),
        ),
        SynapButton(
          label: '创建',
          kind: SynapButtonKind.primary,
          onPressed: _submit,
        ),
      ],
    );
  }
}
