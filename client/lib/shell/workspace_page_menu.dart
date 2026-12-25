part of 'workspace_directory.dart';

Future<void> _change(
  BuildContext context,
  Future<void> Function() write, {
  String failure = '整理侧栏失败',
}) async {
  try {
    await write();
  } catch (error) {
    if (context.mounted) _report(context, '$failure：$error');
  }
}

/// Deletion target is the page for views and pins, the context entity otherwise.
({String id, DeleteTarget target, String title})? _deletionOf(
  WorkspaceController workspace,
  WorkspacePage page,
) {
  if (workspace.groupOf(page) == PageGroup.contexts) {
    final entityId = page.entityId;
    if (entityId == null ||
        !workspace.canDelete(page.id) ||
        !workspace.canDelete(entityId)) {
      return null;
    }
    final real = workspace.contextTitle(entityId)?.trim();
    final name = (real == null || real.isEmpty) ? page.title : real;
    return (
      id: entityId,
      target: DeleteTarget.context,
      title: name == page.title ? name : '$name（入口「${page.title}」）',
    );
  }
  if (!workspace.canDelete(page.id)) return null;
  return (
    id: page.id,
    target: page.projection != null ? DeleteTarget.view : DeleteTarget.page,
    title: page.title,
  );
}

/// Only registered projection pages have the window and prefix needed to open a view.
Future<void> _addView(
  BuildContext context,
  WorkspaceController workspace,
  Iterable<WorkspacePage> views,
) async {
  final generation = workspace.generation;
  final id = await showDialog<String>(
    context: context,
    builder: (dialog) => SimpleDialog(
      title: const Text('添加视图'),
      children: [
        for (final page in views)
          SimpleDialogOption(
            onPressed: () => Navigator.pop(dialog, page.id),
            child: Row(
              children: [
                Icon(workspacePageIcon(page, PageGroup.views), size: 20),
                const SizedBox(width: 12),
                Expanded(child: Text(page.title)),
              ],
            ),
          ),
        Align(
          alignment: Alignment.centerRight,
          child: TextButton(
            onPressed: () => Navigator.pop(dialog),
            child: const Text('取消'),
          ),
        ),
      ],
    ),
  );
  if (id == null || !context.mounted || generation != workspace.generation) {
    return;
  }
  await _change(context, () => workspace.setPageListed(id, true));
}

Future<String?> _rename(BuildContext context, WorkspacePage page) {
  var name = page.title;
  return showDialog<String>(
    context: context,
    builder: (dialog) {
      void submit() {
        if (name.trim().isNotEmpty) Navigator.pop(dialog, name.trim());
      }

      return AlertDialog(
        title: const Text('重命名入口'),
        content: TextFormField(
          initialValue: page.title,
          autofocus: true,
          decoration: const InputDecoration(
            labelText: '入口名称',
            helperText: '只改侧栏里的名称',
          ),
          onChanged: (value) => name = value,
          onFieldSubmitted: (_) => submit(),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialog),
            child: const Text('取消'),
          ),
          FilledButton(onPressed: submit, child: const Text('保存')),
        ],
      );
    },
  );
}

Future<String?> _chooseIcon(BuildContext context, WorkspacePage page) =>
    showDialog<String>(
      context: context,
      builder: (dialog) => AlertDialog(
        title: const Text('更换图标'),
        content: SizedBox(
          width: 240,
          child: Wrap(
            children: [
              for (final entry in _icons.entries)
                IconButton(
                  tooltip: entry.value.$1,
                  isSelected: page.icon == entry.key,
                  icon: Icon(entry.value.$2),
                  onPressed: () => Navigator.pop(dialog, entry.key),
                ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialog, ''),
            child: const Text('恢复默认'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(dialog),
            child: const Text('取消'),
          ),
        ],
      ),
    );

class _DirectoryRow extends StatelessWidget {
  const _DirectoryRow({
    super.key,
    required this.viewport,
    required this.page,
    required this.onOpen,
    this.index,
    this.group,
  });

  final WorkspaceViewport viewport;
  final WorkspacePage page;
  final VoidCallback onOpen;
  final int? index;
  final List<WorkspacePage>? group;

  @override
  Widget build(BuildContext context) {
    final workspace = viewport.workspace;
    final generation = workspace.generation;
    final id = page.id;
    final at = index;
    final peers = group;
    final icon = workspacePageIcon(page, workspace.groupOf(page));
    void apply(Future<void> Function() change) {
      if (context.mounted && generation == workspace.generation) {
        _change(context, change);
      }
    }

    Future<void> rename() async {
      final value = await _rename(context, page);
      if (value != null && value != page.title) {
        apply(() => workspace.renamePage(id, value));
      }
    }

    Future<void> changeIcon() async {
      final value = await _chooseIcon(context, page);
      if (value != null && value != page.icon) {
        apply(() => workspace.setPageIcon(id, value));
      }
    }

    void toggle() => apply(() => workspace.setPageListed(id, !page.listed));
    final deletion = _deletionOf(workspace, page);
    Future<void> remove() async {
      final plan = deletion;
      if (plan == null ||
          !context.mounted ||
          generation != workspace.generation) {
        return;
      }
      final confirmed = await confirmDeletion(
        context,
        plan.target,
        title: plan.title,
      );
      if (!confirmed ||
          !context.mounted ||
          generation != workspace.generation) {
        return;
      }
      final latest = workspace.pageById(id);
      if (latest == null) return;
      final next = _deletionOf(workspace, latest);
      if (next == null || next.id != plan.id || next.target != plan.target) {
        return;
      }
      await _change(
        context,
        () => workspace.deleteEntity(plan.id),
        failure: '删除失败',
      );
    }

    final menuHeight = MediaQuery.sizeOf(context).height - 48;
    return MenuAnchor(
      key: ValueKey((workspace, generation, id)),
      consumeOutsideTap: true,
      style: MenuStyle(
        maximumSize: WidgetStatePropertyAll(Size(320, menuHeight)),
      ),
      menuChildren: [
        MenuItemButton(
          onPressed: rename,
          leadingIcon: const Icon(Icons.edit_outlined),
          child: const Text('重命名'),
        ),
        Builder(
          builder: (_) => FutureBuilder<bool>(
            future: workspace.supportsPageIcons(),
            builder: (_, state) => state.data == true
                ? MenuItemButton(
                    onPressed: changeIcon,
                    leadingIcon: const Icon(Icons.palette_outlined),
                    child: const Text('更换图标'),
                  )
                : const SizedBox.shrink(),
          ),
        ),
        if (at != null && peers != null) ...[
          if (at > 0)
            MenuItemButton(
              onPressed: () =>
                  apply(() => workspace.moveWithinGroup(id, peers[at - 1].id)),
              leadingIcon: const Icon(Icons.arrow_upward),
              child: const Text('上移'),
            ),
          if (at + 1 < peers.length)
            MenuItemButton(
              onPressed: () =>
                  apply(() => workspace.moveWithinGroup(id, peers[at + 1].id)),
              leadingIcon: const Icon(Icons.arrow_downward),
              child: const Text('下移'),
            ),
        ],
        MenuItemButton(
          onPressed: toggle,
          leadingIcon: Icon(
            page.listed
                ? Icons.visibility_off_outlined
                : Icons.visibility_outlined,
          ),
          child: Text(page.listed ? '从侧栏移除' : '恢复到侧栏'),
        ),
        if (deletion != null)
          MenuItemButton(
            onPressed: remove,
            leadingIcon: Icon(
              Icons.delete_outline,
              color: Theme.of(context).colorScheme.error,
            ),
            child: Text(
              deletion.target.label,
              style: TextStyle(color: Theme.of(context).colorScheme.error),
            ),
          ),
      ],
      builder: (_, controller, child) => GestureDetector(
        onSecondaryTapUp: (details) =>
            controller.open(position: details.localPosition),
        onLongPressStart: (details) =>
            controller.open(position: details.localPosition),
        child: SynapNavTile(
          icon: icon,
          label: page.title,
          selected: viewport.currentPage?.id == id,
          onTap: onOpen,
          actionsPinned: controller.isOpen,
          actions: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (at != null)
                ReorderableDragStartListener(
                  index: at,
                  child: MouseRegion(
                    cursor: SystemMouseCursors.grab,
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 4,
                        vertical: 8,
                      ),
                      child: Icon(
                        Icons.drag_indicator_rounded,
                        size: 16,
                        color: SynapTokens.of(context).textMuted,
                      ),
                    ),
                  ),
                ),
              if (!page.listed)
                SynapIconButton(
                  tooltip: '恢复到侧栏',
                  icon: Icons.visibility_off_outlined,
                  size: 16,
                  onPressed: toggle,
                ),
              SynapIconButton(
                icon: Icons.more_horiz_rounded,
                tooltip: '整理「${page.title}」',
                size: 17,
                onPressed: () =>
                    controller.isOpen ? controller.close() : controller.open(),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
