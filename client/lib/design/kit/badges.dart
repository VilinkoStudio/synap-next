part of '../synap_kit.dart';

/// 语义徽章 / 标签胶囊（对应 012 `ui.badge`）。
class SynapBadge extends StatelessWidget {
  const SynapBadge({
    super.key,
    required this.label,
    this.tone = SynapTone.neutral,
    this.icon,
    this.onTap,
    this.plain = false,
  });

  /// 只有文字，不画底色。同一行里第二个以后的标签用它，避免一排胶囊。
  final bool plain;

  final String label;
  final SynapTone tone;
  final IconData? icon;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (hue, bg) = t.tone(tone);
    // 小字压在同色相的浅底上，往正文色靠一些才读得清。
    final fg = Color.lerp(hue, t.textPrimary, 0.3)!;
    final corner = t.style == PlatformStyle.windows ? 4.0 : 999.0;

    final content = Container(
      padding: EdgeInsets.symmetric(horizontal: plain ? 2 : 8, vertical: 2.5),
      decoration: BoxDecoration(
        color: plain ? null : bg,
        borderRadius: BorderRadius.circular(corner),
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
                fontWeight: plain ? FontWeight.w400 : FontWeight.w500,
                color: plain ? t.textMuted : fg,
              ),
            ),
          ),
        ],
      ),
    );

    if (onTap == null) return content;
    return Semantics(
      button: true,
      child: Material(
        type: MaterialType.transparency,
        child: InkWell(
          onTap: onTap,
          mouseCursor: SystemMouseCursors.click,
          borderRadius: BorderRadius.circular(corner),
          splashFactory: t.useSplash
              ? InkRipple.splashFactory
              : NoSplash.splashFactory,
          hoverColor: t.hoverBg,
          focusColor: t.hoverBg,
          child: content,
        ),
      ),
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
    this.color,
  });

  final bool vertical;
  final double indent;
  final bool pane;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final color = this.color ?? (pane ? t.paneDivider : t.border);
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
