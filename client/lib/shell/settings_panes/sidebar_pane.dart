import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../backend/workspace_pages.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import '../workspace_directory.dart';

/// 分页：侧栏（完整页面目录、列出、排序、打开隐藏页）。
class SidebarPane extends StatelessWidget {
  const SidebarPane({super.key, required this.session, this.entityTitle});

  final LiveSessionController session;
  final String? entityTitle;

  Future<void> _listed(BuildContext context, String id, bool listed) async {
    try {
      await session.workspace.setPageListed(id, listed);
    } catch (error) {
      if (context.mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('更新侧栏失败：$error')));
      }
    }
  }

  Future<void> _move(BuildContext context, String id, int delta) async {
    try {
      await session.workspace.movePage(id, delta);
    } catch (error) {
      if (context.mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('调整顺序失败：$error')));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        final workspace = session.workspace;
        final listed = workspace.pages;
        final hidden = [
          for (final page in workspace.allPages)
            if (!page.listed) page,
        ];
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('侧栏入口', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            Text(
              '列出的页面按顺序出现在侧栏。隐藏后仍可从这里打开。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            const SizedBox(height: 12),
            WorkspaceDirectoryActions(
              workspace: workspace,
              entityTitle: entityTitle,
              labeled: true,
            ),
            const SizedBox(height: 12),
            if (listed.isEmpty && hidden.isEmpty)
              Text(
                '当前库还没有页面。新建情景后会出现在这里。',
                style: t.textStyle(SynapTextRole.body),
              )
            else ...[
              for (final page in listed)
                _PageRow(
                  page: page,
                  listedIndex: listed.indexWhere((item) => item.id == page.id),
                  listedCount: listed.length,
                  onListed: (value) => _listed(context, page.id, value),
                  onMove: (delta) => _move(context, page.id, delta),
                  onOpen: () => workspace.selectPage(page.id),
                ),
              for (final page in hidden)
                _PageRow(
                  page: page,
                  listedIndex: -1,
                  listedCount: listed.length,
                  onListed: (value) => _listed(context, page.id, value),
                  onMove: (delta) => _move(context, page.id, delta),
                  onOpen: () => workspace.selectPage(page.id),
                ),
            ],
          ],
        );
      },
    );
  }
}

class _PageRow extends StatelessWidget {
  const _PageRow({
    required this.page,
    required this.listedIndex,
    required this.listedCount,
    required this.onListed,
    required this.onMove,
    required this.onOpen,
  });

  final WorkspacePage page;
  final int listedIndex;
  final int listedCount;
  final ValueChanged<bool> onListed;
  final ValueChanged<int> onMove;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final canUp = listedIndex > 0;
    final canDown = listedIndex >= 0 && listedIndex < listedCount - 1;
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: SynapSurface(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        child: Row(
          children: [
            Icon(
              workspacePageIcon(page),
              size: 18,
              color: page.listed ? t.textSecondary : t.textMuted,
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(page.title, style: t.textStyle(SynapTextRole.body)),
                  Text(
                    page.listed ? '已列出' : '已隐藏',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ],
              ),
            ),
            SynapIconButton(
              icon: Icons.keyboard_arrow_up,
              tooltip: '上移',
              onPressed: canUp ? () => onMove(-1) : null,
            ),
            SynapIconButton(
              icon: Icons.keyboard_arrow_down,
              tooltip: '下移',
              onPressed: canDown ? () => onMove(1) : null,
            ),
            SynapIconButton(
              icon: Icons.arrow_outward,
              tooltip: '打开',
              onPressed: onOpen,
            ),
            SynapSwitch(value: page.listed, onChanged: onListed),
          ],
        ),
      ),
    );
  }
}
