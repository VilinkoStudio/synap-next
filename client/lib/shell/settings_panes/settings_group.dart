import 'package:flutter/material.dart';

import '../../design/platform_style.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 设置页卡片内输入框的微凹陷底色，避免深色模式下与卡片表面糊成一片。
Color settingsFieldFill(SynapTokens t) {
  if (t.isDark && t.style != PlatformStyle.material) return t.canvasBg;
  return t.surfaceSubtleBg;
}

/// 卡片底部微着色栏背景色。
Color settingsFooterBg(SynapTokens t) => t.isDark
    ? Colors.black.withValues(alpha: 0.14)
    : t.surfaceSubtleBg.withValues(alpha: 0.55);

/// 轻量语义提示条（用于只读、失败、操作结果、警告等）。
class SettingsNoticeBanner extends StatelessWidget {
  const SettingsNoticeBanner({
    super.key,
    required this.icon,
    required this.text,
    this.tone = SynapTone.neutral,
    this.selectable = false,
  });

  final IconData icon;
  final String text;
  final SynapTone tone;
  final bool selectable;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (fg, bg) = t.tone(tone);
    final style = t
        .textStyle(SynapTextRole.caption)
        .copyWith(color: t.textPrimary, height: 1.4);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(
          color: tone == SynapTone.neutral
              ? t.border
              : fg.withValues(alpha: 0.24),
          width: t.borderWidth,
        ),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 1),
            child: Icon(icon, size: 15, color: fg),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: selectable
                ? SelectableText(text, style: style)
                : Text(text, style: style),
          ),
        ],
      ),
    );
  }
}

/// 图标圆角徽章（用于设置分组卡片头部）。
class SettingsIconBox extends StatelessWidget {
  const SettingsIconBox({
    super.key,
    required this.icon,
    this.active = false,
    this.tone,
    this.size = 34,
    this.iconSize = 18,
  });

  final IconData icon;
  final bool active;
  final SynapTone? tone;
  final double size;
  final double iconSize;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final Color fg;
    final Color bg;
    final Color border;
    if (tone != null) {
      final (tfg, tbg) = t.tone(tone!);
      fg = tfg;
      bg = tbg;
      border = tone == SynapTone.neutral
          ? t.border
          : tfg.withValues(alpha: 0.25);
    } else if (active) {
      fg = t.accent;
      bg = t.accentSoft;
      border = t.accent.withValues(alpha: 0.25);
    } else {
      fg = t.textSecondary;
      bg = t.surfaceSubtleBg;
      border = t.border;
    }
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: border, width: t.borderWidth),
      ),
      child: Icon(icon, size: iconSize, color: fg),
    );
  }
}

/// 分组列表/属性卡片（可选 Header、内缩细分割线列表项、可选 Footer）。
class SettingsGroupCard extends StatelessWidget {
  const SettingsGroupCard({
    super.key,
    this.header,
    required this.children,
    this.footer,
    this.insetDividers = true,
    this.showProgress = false,
  });

  final Widget? header;
  final List<Widget> children;
  final Widget? footer;
  final bool insetDividers;
  final bool showProgress;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      padding: EdgeInsets.zero,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(
          (t.cardRadius - t.borderWidth).clamp(0.0, t.cardRadius),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (header != null) ...[
              header!,
              if (children.isNotEmpty || showProgress) const SynapDivider(),
            ],
            if (showProgress)
              LinearProgressIndicator(
                minHeight: 2,
                color: t.accent,
                backgroundColor: t.accentSoft,
              ),
            for (var i = 0; i < children.length; i++) ...[
              if (i > 0)
                insetDividers
                    ? const Padding(
                        padding: EdgeInsets.symmetric(horizontal: 14),
                        child: SynapDivider(),
                      )
                    : const SynapDivider(),
              children[i],
            ],
            if (footer != null) ...[
              const SynapDivider(),
              Container(color: settingsFooterBg(t), child: footer),
            ],
          ],
        ),
      ),
    );
  }
}

/// 标准分组卡片头部。
class SettingsCardHeader extends StatelessWidget {
  const SettingsCardHeader({
    super.key,
    required this.icon,
    required this.title,
    this.subtitle,
    this.badge,
    this.trailing,
    this.iconActive = false,
    this.iconTone,
  });

  final IconData icon;
  final String title;
  final String? subtitle;
  final Widget? badge;
  final Widget? trailing;
  final bool iconActive;
  final SynapTone? iconTone;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          SettingsIconBox(icon: icon, active: iconActive, tone: iconTone),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Flexible(
                      child: Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: t
                            .textStyle(SynapTextRole.title)
                            .copyWith(fontSize: 14.5),
                      ),
                    ),
                    if (badge != null) ...[const SizedBox(width: 8), badge!],
                  ],
                ),
                if (subtitle != null) ...[
                  const SizedBox(height: 2),
                  Text(
                    subtitle!,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(height: 1.35),
                  ),
                ],
              ],
            ),
          ),
          if (trailing != null) ...[const SizedBox(width: 10), trailing!],
        ],
      ),
    );
  }
}

/// 键值信息行（左标签、右对齐等宽数值），窄宽度自动堆叠。
class SettingsKvRow extends StatelessWidget {
  const SettingsKvRow({
    super.key,
    required this.label,
    required this.value,
    this.valueColor,
    this.monospace = false,
    this.trailing,
    this.padding = const EdgeInsets.symmetric(horizontal: 14, vertical: 9),
  });

  final String label;
  final String value;
  final Color? valueColor;
  final bool monospace;
  final Widget? trailing;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final valueStyle = TextStyle(
      fontFamily: monospace ? 'monospace' : null,
      fontSize: monospace ? 12.5 : 13,
      fontWeight: FontWeight.w500,
      color: valueColor ?? t.textPrimary,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    return Padding(
      padding: padding,
      child: LayoutBuilder(
        builder: (context, constraints) {
          final stacked = constraints.maxWidth < 220;
          if (stacked) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(label, style: t.textStyle(SynapTextRole.caption)),
                const SizedBox(height: 2),
                Row(
                  children: [
                    Flexible(child: Text(value, style: valueStyle)),
                    if (trailing != null) ...[
                      const SizedBox(width: 6),
                      trailing!,
                    ],
                  ],
                ),
              ],
            );
          }
          return Row(
            children: [
              Text(
                label,
                style: TextStyle(fontSize: 13, color: t.textSecondary),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Align(
                  alignment: Alignment.centerRight,
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Flexible(
                        child: Text(
                          value,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          textAlign: TextAlign.right,
                          style: valueStyle,
                        ),
                      ),
                      if (trailing != null) ...[
                        const SizedBox(width: 6),
                        trailing!,
                      ],
                    ],
                  ),
                ),
              ),
            ],
          );
        },
      ),
    );
  }
}

/// 分组卡片内的可点击列表项（带悬停态与右侧箭头）。
class SettingsTileRow extends StatelessWidget {
  const SettingsTileRow({
    super.key,
    required this.leading,
    required this.title,
    this.subtitle,
    this.meta,
    this.trailing,
    this.onTap,
    this.titleMonospace = false,
  });

  final Widget leading;
  final String title;
  final String? subtitle;
  final Widget? meta;
  final Widget? trailing;
  final VoidCallback? onTap;
  final bool titleMonospace;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final content = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          leading,
          const SizedBox(width: 11),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontFamily: titleMonospace ? 'monospace' : null,
                    fontSize: titleMonospace ? 13 : 13.5,
                    fontWeight: FontWeight.w600,
                    color: t.textPrimary,
                  ),
                ),
                if (subtitle != null && subtitle!.isNotEmpty) ...[
                  const SizedBox(height: 2),
                  Text(
                    subtitle!,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(fontSize: 12),
                  ),
                ],
                if (meta != null) ...[const SizedBox(height: 5), meta!],
              ],
            ),
          ),
          const SizedBox(width: 8),
          trailing ??
              Icon(Icons.chevron_right_rounded, size: 18, color: t.textMuted),
        ],
      ),
    );
    if (onTap == null) return content;
    return Material(
      type: MaterialType.transparency,
      child: InkWell(
        onTap: onTap,
        hoverColor: t.hoverBg,
        splashFactory: t.useSplash
            ? InkRipple.splashFactory
            : NoSplash.splashFactory,
        child: content,
      ),
    );
  }
}
