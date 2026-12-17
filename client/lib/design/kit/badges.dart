part of '../synap_kit.dart';

/// 语义徽章 / 标签胶囊（对应 012 `ui.badge`）。
class SynapBadge extends StatelessWidget {
  const SynapBadge({
    super.key,
    required this.label,
    this.tone = SynapTone.neutral,
    this.icon,
    this.onTap,
  });

  final String label;
  final SynapTone tone;
  final IconData? icon;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (fg, bg) = t.tone(tone);
    final radius = t.style == PlatformStyle.windows ? 4.0 : 999.0;

    final content = Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(radius),
        border: Border.all(color: fg.withValues(alpha: 0.14), width: 0.75),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[
            Icon(icon, size: 12, color: fg),
            const SizedBox(width: 4),
          ],
          Flexible(
            child: Text(
              label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 11.5,
                fontWeight: FontWeight.w500,
                color: fg,
              ),
            ),
          ),
        ],
      ),
    );

    if (onTap == null) return content;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(onTap: onTap, child: content),
    );
  }
}

/// 交互评分星级（对应 012 `ui.stars`）。
class SynapStarRating extends StatelessWidget {
  const SynapStarRating({
    super.key,
    required this.value,
    this.max = 5,
    this.onChanged,
  });

  final int value;
  final int max;
  final ValueChanged<int>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (var i = 1; i <= max; i++)
          MouseRegion(
            cursor: onChanged == null
                ? SystemMouseCursors.basic
                : SystemMouseCursors.click,
            child: GestureDetector(
              onTap: onChanged == null ? null : () => onChanged!(i),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 1),
                child: Icon(
                  i <= value ? Icons.star_rounded : Icons.star_outline_rounded,
                  size: 16,
                  color: i <= value ? t.warn : t.borderStrong,
                ),
              ),
            ),
          ),
      ],
    );
  }
}

/// 平台感知分割线：`pane: true` 用于侧栏与主画布接缝（Libadwaita 为柔和深色接缝）。
class SynapDivider extends StatelessWidget {
  const SynapDivider({
    super.key,
    this.vertical = false,
    this.indent = 0,
    this.pane = false,
  });

  final bool vertical;
  final double indent;
  final bool pane;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final color = pane ? t.paneDivider : t.border;
    if (vertical) {
      return Container(
        width: t.borderWidth,
        margin: EdgeInsets.symmetric(vertical: indent),
        color: color,
      );
    }
    return Container(
      height: t.borderWidth,
      margin: EdgeInsets.symmetric(horizontal: indent),
      color: color,
    );
  }
}
