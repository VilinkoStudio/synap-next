part of '../live_host_views.dart';

/// 流式行的外框：回链、记录操作，以及直接挂在它上面的记录。
class _StreamRowChrome extends StatelessWidget {
  const _StreamRowChrome({
    required this.host,
    required this.row,
    required this.attachments,
    required this.overlayMenu,
    required this.child,
  });

  final bool overlayMenu;

  final _ViewHost host;
  final _Evidence row;
  final List<WindowRow> attachments;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    // 回链和挂载接在正文下面，与标题左缘对齐。
    const indent = EdgeInsets.only(left: SynapLayout.inset + SynapLayout.lead);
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
        _MemberRowChrome(
          host: host,
          row: row,
          overlay: overlayMenu,
          child: child,
        ),
        if (links.isNotEmpty) ...[
          Padding(
            padding: indent.copyWith(left: indent.left - 10, bottom: 8),
            child: Wrap(spacing: 2, runSpacing: 4, children: links),
          ),
        ],
        if (attachments.isNotEmpty) ...[
          Padding(
            padding: indent.copyWith(left: indent.left - 6, bottom: 8),
            child: DecoratedBox(
              decoration: BoxDecoration(
                border: Border(
                  left: BorderSide(color: t.borderStrong, width: 2),
                ),
              ),
              child: Padding(
                padding: const EdgeInsets.only(left: 4),
                child: HostContainer(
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
              ),
            ),
          ),
        ],
        if (attachments.length >= _attachments.limit)
          Padding(
            padding: indent.copyWith(bottom: 8),
            child: Text('还有更多挂载', style: t.textStyle(SynapTextRole.caption)),
          ),
      ],
    );
  }
}

/// 在情景里的一行：内容加一个针对「这条记录在这个情景里」的操作菜单。
class _MemberRowChrome extends StatefulWidget {
  const _MemberRowChrome({
    required this.host,
    required this.row,
    required this.overlay,
    required this.child,
  });

  final _ViewHost host;
  final _Evidence row;

  /// 默认卡框的行尾只有一个箭头，菜单浮出时可以盖住它，行宽不用让。
  /// 插件自己画的行尾可能有控件，菜单另占一列。
  final bool overlay;
  final Widget child;

  @override
  State<_MemberRowChrome> createState() => _MemberRowChromeState();
}

class _MemberRowChromeState extends State<_MemberRowChrome> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final row = widget.row;
    final entityId = row.id;
    final contextId = row.context;
    final backend = widget.host.backend;
    if (backend == null || entityId == null || contextId == null) {
      return widget.child;
    }
    final t = SynapTokens.of(context);
    final overlay = widget.overlay && !SynapReveal.touch;
    final top = row.isStream ? 10.0 : 7.0;
    final menu = SynapHoverScope(
      active: _hovered,
      child: SynapReveal(
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: overlay ? Color.alphaBlend(t.hoverBg, t.canvasBg) : null,
          ),
          child: SynapIconButton(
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
        ),
      ),
    );
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: overlay
          ? Stack(
              children: [
                widget.child,
                Positioned(top: top, right: 3, child: menu),
              ],
            )
          : Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(child: widget.child),
                Padding(
                  padding: EdgeInsets.only(top: top),
                  child: menu,
                ),
              ],
            ),
    );
  }
}
