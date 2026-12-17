part of '../live_host_views.dart';

/// ============================================================================
/// 012 §三.1 「切换视角 Lens」候选菜单：默认八槽卡框 + 全部命中候选。
/// ============================================================================
class _LensMenu extends StatelessWidget {
  const _LensMenu({
    required this.matches,
    required this.pinnedViewId,
    required this.onPick,
  });

  final List<ViewMatch> matches;
  final String? pinnedViewId;
  final ValueChanged<String?> onPick;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    String currentLabel;
    if (pinnedViewId == kDefaultFrameLens) {
      currentLabel = '默认八槽卡框';
    } else if (pinnedViewId == null) {
      currentLabel = '自动匹配';
    } else {
      currentLabel = matches
          .firstWhere(
            (match) => match.meta.id == pinnedViewId,
            orElse: () => matches.first,
          )
          .meta
          .displayLabel;
    }

    return PopupMenuButton<String>(
      tooltip: '切换视角 Lens',
      onSelected: onPick,
      itemBuilder: (context) => [
        const PopupMenuItem<String>(
          value: kDefaultFrameLens,
          child: Text('默认八槽卡框'),
        ),
        for (final match in matches)
          PopupMenuItem<String>(
            value: match.meta.id,
            child: Text(match.meta.displayLabel),
          ),
      ],
      child: SynapSurface(
        subtle: true,
        padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 6),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.visibility_outlined, size: 15, color: t.textSecondary),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                currentLabel,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: t.textStyle(SynapTextRole.caption),
              ),
            ),
            const SizedBox(width: 2),
            Icon(Icons.expand_more_rounded, size: 15, color: t.textMuted),
          ],
        ),
      ),
    );
  }
}
