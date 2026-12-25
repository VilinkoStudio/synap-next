part of '../synap_kit.dart';

enum SynapButtonKind { primary, secondary, ghost, danger }

/// 语义按钮：按平台规范微调圆角、实底/细边与水波纹。
class SynapButton extends StatelessWidget {
  const SynapButton({
    super.key,
    required this.label,
    required this.onPressed,
    this.icon,
    this.kind = SynapButtonKind.secondary,
    this.compact = false,
  });

  final String label;
  final VoidCallback? onPressed;
  final IconData? icon;
  final SynapButtonKind kind;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (t.style == PlatformStyle.linux) {
      final adwStyle = switch (kind) {
        SynapButtonKind.primary => adw.AdwButtonStyle.suggested,
        SynapButtonKind.secondary => adw.AdwButtonStyle.standard,
        SynapButtonKind.ghost => adw.AdwButtonStyle.flat,
        SynapButtonKind.danger => adw.AdwButtonStyle.destructive,
      };
      return adw.AdwButton(
        style: adwStyle,
        onPressed: onPressed,
        height: compact ? 30 : 34,
        padding: compact
            ? const EdgeInsets.symmetric(horizontal: 10, vertical: 4)
            : const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (icon != null) ...[
              Icon(
                icon,
                size: compact ? 15 : 16,
                color: kind == SynapButtonKind.ghost ? t.textMuted : null,
              ),
              const SizedBox(width: 6),
            ],
            Text(
              label,
              style: TextStyle(
                fontSize: compact ? 12.5 : 13.5,
                fontWeight: FontWeight.w500,
                color: kind == SynapButtonKind.ghost ? t.textSecondary : null,
              ),
            ),
          ],
        ),
      );
    }

    final (bg, fg, borderColor) = switch (kind) {
      SynapButtonKind.primary => (t.accent, t.onAccent, Colors.transparent),
      SynapButtonKind.secondary => (t.surfaceBg, t.textPrimary, t.borderStrong),
      SynapButtonKind.ghost => (Colors.transparent, t.textSecondary, Colors.transparent),
      SynapButtonKind.danger => (t.dangerSoft, t.danger, t.danger.withValues(alpha: 0.3)),
    };

    final radius = t.controlRadius;
    final padding = compact
        ? const EdgeInsets.symmetric(horizontal: 10, vertical: 6)
        : const EdgeInsets.symmetric(horizontal: 14, vertical: 8);

    return Material(
      color: onPressed == null ? bg.withValues(alpha: 0.45) : bg,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(radius),
        side: borderColor == Colors.transparent
            ? BorderSide.none
            : BorderSide(color: borderColor, width: t.borderWidth),
      ),
      child: InkWell(
        onTap: onPressed,
        borderRadius: BorderRadius.circular(radius),
        splashFactory:
            t.useSplash ? InkRipple.splashFactory : NoSplash.splashFactory,
        hoverColor: kind == SynapButtonKind.primary
            ? Colors.white.withValues(alpha: 0.1)
            : t.hoverBg,
        child: Padding(
          padding: padding,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (icon != null) ...[
                Icon(icon, size: compact ? 15 : 16, color: fg),
                const SizedBox(width: 6),
              ],
              Text(
                label,
                style: TextStyle(
                  fontSize: compact ? 12.5 : 13.5,
                  fontWeight: FontWeight.w500,
                  color: fg,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 顶栏/卡片工具图标按钮。
class SynapIconButton extends StatelessWidget {
  const SynapIconButton({
    super.key,
    required this.icon,
    required this.onPressed,
    this.tooltip,
    this.active = false,
    this.size = 18,
  });

  final IconData icon;
  final VoidCallback? onPressed;
  final String? tooltip;
  final bool active;
  final double size;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (t.style == PlatformStyle.linux) {
      final btn = adw.AdwButton.flat(
        onPressed: onPressed,
        isChecked: active,
        width: 32,
        height: 32,
        padding: EdgeInsets.zero,
        child: Icon(
          icon,
          size: size,
          color: active ? t.accent : t.textSecondary,
        ),
      );
      return tooltip == null ? btn : Tooltip(message: tooltip!, child: btn);
    }

    final btn = Material(
      color: active ? t.accentSoft : Colors.transparent,
      borderRadius: BorderRadius.circular(t.controlRadius),
      child: InkWell(
        onTap: onPressed,
        borderRadius: BorderRadius.circular(t.controlRadius),
        splashFactory:
            t.useSplash ? InkRipple.splashFactory : NoSplash.splashFactory,
        hoverColor: t.hoverBg,
        child: SizedBox(
          width: 32,
          height: 32,
          child: Icon(
            icon,
            size: size,
            color: active ? t.accent : t.textSecondary,
          ),
        ),
      ),
    );
    return tooltip == null ? btn : Tooltip(message: tooltip!, child: btn);
  }
}
