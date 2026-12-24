part of '../live_host_views.dart';

/// 流式行的外框：回链、记录操作，以及直接挂在它上面的记录。
class _StreamRowChrome extends StatelessWidget {
  const _StreamRowChrome({
    required this.host,
    required this.row,
    required this.attachments,
    required this.child,
  });

  final _ViewHost host;
  final _Evidence row;
  final List<WindowRow> attachments;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final links = <Widget>[
      for (final (key, label) in const [
        ('previous', '上一条'),
        ('source', '关联资料'),
        ('subject', '来源'),
      ])
        if (refIdOf(row.fields?[key]) case final id?)
          SynapButton(
            label: label,
            icon: Icons.link_rounded,
            kind: SynapButtonKind.ghost,
            compact: true,
            onPressed: () => host.open(id),
          ),
    ];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _MemberRowChrome(host: host, row: row, child: child),
        if (links.isNotEmpty) ...[
          const SizedBox(height: 4),
          Wrap(spacing: 6, runSpacing: 4, children: links),
        ],
        if (attachments.isNotEmpty) ...[
          const SizedBox(height: 6),
          HostContainer(
            embedded: true,
            lens: HostLens.row,
            rows: attachments,
            // 挂载画在这一行里面，指回来时只留链接。
            buildRow: (use, _) => host
                .childrenOf(row.id)
                .present(
                  _Evidence.row(_attachmentsProjection, use.value),
                  Density.row,
                ),
          ),
        ],
        if (attachments.length >= _attachments.limit)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text('还有更多挂载', style: t.textStyle(SynapTextRole.caption)),
          ),
      ],
    );
  }
}

/// 在情景里的一行：内容加一个针对「这条记录在这个情景里」的操作菜单。
class _MemberRowChrome extends StatelessWidget {
  const _MemberRowChrome({
    required this.host,
    required this.row,
    required this.child,
  });

  final _ViewHost host;
  final _Evidence row;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final entityId = row.id;
    final contextId = row.context;
    final backend = host.backend;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: child),
        if (backend != null && entityId != null && contextId != null)
          SynapIconButton(
            icon: Icons.more_horiz_rounded,
            tooltip: '记录操作',
            onPressed: () => showSceneRowActions(
              context,
              backend: backend,
              contextId: contextId,
              entityId: entityId,
              viewport: _LiveWorkspaceScope.maybeOf(context),
            ),
          ),
      ],
    );
  }
}
