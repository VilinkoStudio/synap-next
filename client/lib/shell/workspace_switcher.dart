import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../design/synap_logo.dart';
import '../design/synap_tokens.dart';

/// The choices are device preferences. Switching uses the same connection
/// transaction (including rollback) as opening a vault from settings.
class WorkspaceSwitcher extends StatelessWidget {
  const WorkspaceSwitcher({
    super.key,
    required this.session,
    required this.onManage,
  });

  final LiveSessionController session;
  final VoidCallback onManage;

  Future<void> _switch(BuildContext context, DeviceWorkspace entry) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await session.switchWorkspace(entry);
    } catch (error) {
      if (messenger.mounted) {
        messenger.showSnackBar(SnackBar(content: Text('$error')));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final current = session.currentWorkspace;
    final local = current.mode == BackendMode.localFfi;
    final name = current.name;
    return MenuAnchor(
      key: ValueKey((session, session.generation)),
      menuChildren: [
        for (final entry in session.workspaces)
          if (session.localBackendAvailable ||
              entry.mode == BackendMode.remoteHttp)
            MenuItemButton(
              leadingIcon: Icon(
                entry.mode == BackendMode.localFfi
                    ? Icons.folder_outlined
                    : Icons.dns_outlined,
              ),
              trailingIcon: entry.id == current.id
                  ? const Icon(Icons.check_rounded)
                  : null,
              onPressed: session.connecting || entry.id == current.id
                  ? null
                  : () => _switch(context, entry),
              child: ConstrainedBox(
                constraints: BoxConstraints(
                  maxWidth: (MediaQuery.sizeOf(context).width * .56).clamp(
                    120.0,
                    300.0,
                  ),
                ),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      entry.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    Text(
                      entry.location,
                      style: t.textStyle(SynapTextRole.caption),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ],
                ),
              ),
            ),
        const Divider(height: 9),
        MenuItemButton(
          leadingIcon: const Icon(Icons.tune_rounded),
          onPressed: onManage,
          child: const Text('管理工作区'),
        ),
      ],
      builder: (context, menu, child) => Tooltip(
        message: '切换工作区',
        child: Material(
          color: Colors.transparent,
          child: InkWell(
            borderRadius: BorderRadius.circular(t.controlRadius),
            onTap: () => menu.isOpen ? menu.close() : menu.open(),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 6, horizontal: 6),
              child: Row(
                children: [
                  const SynapLogoMark(size: 26),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Text(
                          name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: t
                              .textStyle(SynapTextRole.body)
                              .copyWith(fontWeight: FontWeight.w600),
                        ),
                        Text(
                          session.connecting
                              ? '连接中…'
                              : session.error != null || session.backend == null
                              ? '未连接'
                              : local
                              ? '本地工作区'
                              : '远端工作区',
                          style: t.textStyle(SynapTextRole.caption),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ],
                    ),
                  ),
                  Icon(Icons.unfold_more_rounded, size: 18, color: t.textMuted),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
