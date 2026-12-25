import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';

/// 校验远端节点地址：只要 http(s) 主机，拒绝空地址和内嵌凭据。
String? validateRemoteNodeUrl(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return '请填写远端节点地址';
  final uri = Uri.tryParse(trimmed);
  if (uri == null || uri.host.isEmpty) {
    return '请填写有效的 http 或 https 地址';
  }
  if (uri.scheme != 'http' && uri.scheme != 'https') {
    return '远端地址只支持 http 或 https';
  }
  if (uri.hasQuery || uri.hasFragment) {
    return '请填写不含查询参数和片段的节点地址';
  }
  if (uri.userInfo.isNotEmpty) {
    return '地址中不要包含用户名或密码';
  }
  return null;
}

String workspaceKindLabel(BackendMode mode) =>
    mode == BackendMode.localFfi ? '本地' : '远端';

IconData workspaceKindIcon(BackendMode mode) =>
    mode == BackendMode.localFfi ? Icons.folder_outlined : Icons.dns_outlined;

Future<String?> showRenameWorkspaceDialog(
  BuildContext context, {
  required String currentName,
}) {
  var name = currentName;
  return showDialog<String>(
    context: context,
    builder: (dialog) {
      void submit() {
        final next = name.trim();
        if (next.isNotEmpty) Navigator.pop(dialog, next);
      }

      return AlertDialog(
        title: const Text('重命名工作区'),
        content: TextFormField(
          key: const ValueKey('workspace-rename-field'),
          initialValue: currentName,
          autofocus: true,
          decoration: const InputDecoration(
            labelText: '工作区名称',
            helperText: '只改这台设备上的显示名称',
          ),
          onChanged: (value) => name = value,
          onFieldSubmitted: (_) => submit(),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialog),
            child: const Text('取消'),
          ),
          FilledButton(
            key: const ValueKey('workspace-rename-save'),
            onPressed: submit,
            child: const Text('保存'),
          ),
        ],
      );
    },
  );
}

Future<bool> showRemoveWorkspaceDialog(
  BuildContext context, {
  required DeviceWorkspace entry,
}) async {
  final confirmed = await showDialog<bool>(
    context: context,
    builder: (dialog) => AlertDialog(
      title: const Text('移除工作区'),
      content: Text('从本机列表移除「${entry.name}」？库数据和远端节点都会保留，只是这台设备不再列出它。'),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(dialog, false),
          child: const Text('取消'),
        ),
        FilledButton(
          key: const ValueKey('workspace-remove-confirm'),
          onPressed: () => Navigator.pop(dialog, true),
          child: const Text('移除'),
        ),
      ],
    ),
  );
  return confirmed ?? false;
}

class WorkspaceTile extends StatelessWidget {
  const WorkspaceTile({
    super.key,
    required this.entry,
    required this.selected,
    required this.enabled,
    required this.onSwitch,
    required this.onRename,
    this.onRemove,
    this.onReconnect,
  });

  final DeviceWorkspace entry;
  final bool selected;
  final bool enabled;
  final VoidCallback onSwitch;
  final VoidCallback onRename;
  final VoidCallback? onRemove;
  final VoidCallback? onReconnect;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: SynapSurface(
        key: ValueKey('workspace-item-${entry.id}'),
        selected: selected,
        onTap: enabled ? onSwitch : null,
        padding: const EdgeInsets.fromLTRB(12, 10, 4, 10),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Icon(
                workspaceKindIcon(entry.mode),
                size: 18,
                color: selected ? t.accent : t.textSecondary,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    entry.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 13.5,
                      fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                      color: t.textPrimary,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    entry.location,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(fontFamily: 'monospace'),
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 6,
                    runSpacing: 4,
                    children: [
                      SynapBadge(
                        label: workspaceKindLabel(entry.mode),
                        tone: entry.mode == BackendMode.localFfi
                            ? SynapTone.neutral
                            : SynapTone.accent,
                      ),
                      if (selected)
                        const SynapBadge(label: '当前', tone: SynapTone.ok),
                    ],
                  ),
                ],
              ),
            ),
            PopupMenuButton<String>(
              key: ValueKey('workspace-menu-${entry.id}'),
              enabled: enabled,
              tooltip: '工作区操作',
              icon: const Icon(Icons.more_horiz_rounded),
              onSelected: (value) {
                switch (value) {
                  case 'rename':
                    onRename();
                  case 'reconnect':
                    onReconnect?.call();
                  case 'remove':
                    onRemove?.call();
                }
              },
              itemBuilder: (context) => [
                const PopupMenuItem(value: 'rename', child: Text('改名')),
                if (selected && onReconnect != null)
                  const PopupMenuItem(value: 'reconnect', child: Text('重新连接')),
                if (!selected && onRemove != null)
                  const PopupMenuItem(value: 'remove', child: Text('移除')),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
