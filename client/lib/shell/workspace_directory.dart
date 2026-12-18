import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/workspace_pages.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../views/generic_trait_view.dart' show shortId;

typedef DirectoryItem = ({
  String id,
  String title,
  IconData icon,
  bool listed,
  bool entity,
});

/// Page icons are only these names. Anything else, including a missing icon,
/// uses the same fallback.
IconData workspacePageIcon(WorkspacePage page) => switch (page.icon) {
  'recent' => Icons.history_outlined,
  'today' => Icons.today_outlined,
  'todos' => Icons.checklist_outlined,
  'attention' => Icons.inbox_outlined,
  'context' => Icons.layers_outlined,
  _ => Icons.view_stream_outlined,
};

DirectoryItem _directoryItem(WorkspacePage page) => (
  id: page.id,
  title: page.title,
  icon: workspacePageIcon(page),
  listed: page.listed,
  entity: page.entityId != null,
);

/// Listed rows are [WorkspaceController.pages] in database order.
/// Hidden rows are only unlisted entries in [WorkspaceController.allPages].
List<DirectoryItem> workspaceDirectory(
  WorkspaceController workspace, {
  bool includeHidden = false,
}) => [
  for (final page in workspace.pages) _directoryItem(page),
  if (includeHidden)
    for (final page in workspace.allPages)
      if (!page.listed) _directoryItem(page),
];

/// 新建情景：只收标题和可选正文，并登记为页面。
Future<void> createWorkspaceContext(
  BuildContext context,
  WorkspaceController workspace, {
  VoidCallback? onCreated,
}) async {
  final drafted = await showDialog<({String title, String body})>(
    context: context,
    builder: (_) => const _CreateContextDialog(),
  );
  if (drafted == null || !context.mounted) return;
  try {
    await workspace.createContext(title: drafted.title, body: drafted.body);
    if (context.mounted) onCreated?.call();
  } catch (error) {
    if (context.mounted) {
      _report(context, '新建情景失败：$error');
    }
  }
}

/// 把当前详情栈顶部的实体固定成页面。没有详情时不做任何事。
Future<void> pinWorkspaceEntity(
  BuildContext context,
  WorkspaceController workspace, {
  String? title,
}) async {
  final id = workspace.currentEntityId;
  if (id == null) return;
  final name = title?.trim();
  try {
    await workspace.pinEntity(
      id,
      name == null || name.isEmpty ? '记录 ${shortId(id)}' : name,
    );
    if (context.mounted) _report(context, '已固定到侧栏');
  } catch (error) {
    if (context.mounted) _report(context, '固定失败：$error');
  }
}

void _report(BuildContext context, String message) {
  ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(message)));
}

/// 新建情景，以及在有详情记录时把它固定到侧栏。
class WorkspaceDirectoryActions extends StatelessWidget {
  const WorkspaceDirectoryActions({
    super.key,
    required this.workspace,
    this.entityTitle,
    this.labeled = false,
    this.onCreated,
  });

  final WorkspaceController workspace;
  final String? entityTitle;
  final bool labeled;
  final VoidCallback? onCreated;

  @override
  Widget build(BuildContext context) {
    final canPin = workspace.currentEntityId != null;
    if (!labeled) {
      return Row(
        children: [
          SynapIconButton(
            icon: Icons.add_rounded,
            tooltip: '新建情景',
            onPressed: () => createWorkspaceContext(
              context,
              workspace,
              onCreated: onCreated,
            ),
          ),
          if (canPin)
            SynapIconButton(
              icon: Icons.push_pin_outlined,
              tooltip: '固定当前记录',
              onPressed: () =>
                  pinWorkspaceEntity(context, workspace, title: entityTitle),
            ),
        ],
      );
    }
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      children: [
        SynapButton(
          label: '新建情景',
          icon: Icons.add_rounded,
          kind: SynapButtonKind.secondary,
          compact: true,
          onPressed: () =>
              createWorkspaceContext(context, workspace, onCreated: onCreated),
        ),
        if (canPin)
          SynapButton(
            label: '固定当前记录',
            icon: Icons.push_pin_outlined,
            kind: SynapButtonKind.secondary,
            compact: true,
            onPressed: () =>
                pinWorkspaceEntity(context, workspace, title: entityTitle),
          ),
      ],
    );
  }
}

/// 平铺页面目录。隐藏页默认折起；全部隐藏时留下说明和打开入口。
class WorkspacePageDirectory extends StatefulWidget {
  const WorkspacePageDirectory({
    super.key,
    required this.workspace,
    required this.onOpen,
  });

  final WorkspaceController workspace;
  final ValueChanged<String> onOpen;

  @override
  State<WorkspacePageDirectory> createState() => _WorkspacePageDirectoryState();
}

class _WorkspacePageDirectoryState extends State<WorkspacePageDirectory> {
  bool _revealed = false;

  Widget _tile(DirectoryItem item, bool selected, {bool markHidden = false}) {
    final t = SynapTokens.of(context);
    return SynapNavTile(
      icon: item.icon,
      label: item.title,
      selected: selected,
      trailing: markHidden
          ? Text('未列出', style: t.textStyle(SynapTextRole.caption))
          : null,
      onTap: () => widget.onOpen(item.id),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final listed = workspaceDirectory(widget.workspace);
    final hidden = [
      for (final page in widget.workspace.allPages)
        if (!page.listed) _directoryItem(page),
    ];
    final selected = widget.workspace.currentPage?.id;
    final currentHidden = hidden
        .where((item) => item.id == selected)
        .firstOrNull;
    final caption = t.textStyle(SynapTextRole.caption).copyWith(height: 1.5);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final item in listed) _tile(item, item.id == selected),
        if (!_revealed && currentHidden != null)
          _tile(currentHidden, true, markHidden: true),
        if (listed.isEmpty && hidden.isNotEmpty && !_revealed)
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 12, 10, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('侧栏里的页面都已隐藏。\n可以打开隐藏页面，或到设置里重新列出。', style: caption),
                const SizedBox(height: 8),
                SynapButton(
                  label: '显示隐藏页面',
                  icon: Icons.visibility_outlined,
                  kind: SynapButtonKind.secondary,
                  compact: true,
                  onPressed: () => setState(() => _revealed = true),
                ),
              ],
            ),
          ),
        if (listed.isEmpty && hidden.isEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 12, 10, 8),
            child: Text('当前库还没有页面。\n可以新建情景，或在设置里切换库。', style: caption),
          ),
        if (hidden.isNotEmpty && (listed.isNotEmpty || _revealed))
          SynapNavTile(
            icon: _revealed
                ? Icons.visibility_outlined
                : Icons.visibility_off_outlined,
            label: _revealed ? '收起隐藏页面' : '隐藏的页面',
            selected: false,
            compact: true,
            onTap: () => setState(() => _revealed = !_revealed),
          ),
        if (_revealed)
          for (final item in hidden) _tile(item, item.id == selected),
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
