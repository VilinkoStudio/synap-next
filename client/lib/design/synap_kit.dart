import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import 'platform_style.dart';
import 'synap_tokens.dart';

/// 宿主原子控件库（012 §七 的薄门面层）。
///
/// 所有内部场景、卡片、插件视图只依赖本文件和 `SynapTokens`：
/// - 业务页面零平台判断，写一份代码自动适配五端设计规范；
/// - 平台差异全部收敛在这里（Apple Cupertino / Windows Fluent / M3 / Yaru / Web）。

enum SynapButtonKind { primary, secondary, ghost, danger }

/// 语义表面容器：卡片、磁贴、内嵌聚合块的唯一底座。
class SynapSurface extends StatefulWidget {
  const SynapSurface({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(14),
    this.onTap,
    this.selected = false,
    this.subtle = false,
    this.embedded = false,
    this.radius,
  });

  final Widget child;
  final EdgeInsetsGeometry padding;
  final VoidCallback? onTap;
  final bool selected;
  final bool subtle;

  /// 嵌套在父卡片/磁贴内部的行：不画独立外边框与阴影（贴合 GTK4 `AdwPreferencesGroup` 分组行）。
  final bool embedded;
  final double? radius;

  @override
  State<SynapSurface> createState() => _SynapSurfaceState();
}

class _SynapSurfaceState extends State<SynapSurface> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    // Linux (Adwaitter) 规范下的主卡片走真 `AdwCard`（.card / .card.activatable）
    if (t.style == PlatformStyle.linux &&
        !widget.embedded &&
        !widget.subtle &&
        !widget.selected) {
      return adw.AdwCard(
        activatable: widget.onTap != null,
        onPressed: widget.onTap,
        padding: widget.padding,
        borderRadius:
            widget.radius == null ? null : BorderRadius.circular(widget.radius!),
        child: widget.child,
      );
    }

    final r = widget.radius ?? (widget.embedded ? t.controlRadius : t.cardRadius);
    final bg = widget.selected
        ? t.accentSoft
        : widget.embedded
            ? (_hovered && widget.onTap != null ? t.hoverBg : Colors.transparent)
            : widget.subtle
                ? t.surfaceSubtleBg
                : t.surfaceBg;
    final borderColor = widget.embedded
        ? (widget.selected ? t.accent.withValues(alpha: 0.45) : Colors.transparent)
        : widget.selected
            ? t.accent.withValues(alpha: 0.65)
            : (_hovered && widget.onTap != null)
                ? t.borderStrong
                : t.cardBorder;

    final box = AnimatedContainer(
      duration: const Duration(milliseconds: 120),
      curve: Curves.easeOut,
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(r),
        border: borderColor == Colors.transparent
            ? null
            : Border.all(
                color: borderColor,
                width: widget.selected ? 1.25 : t.borderWidth,
              ),
        boxShadow: (!widget.embedded && !widget.subtle && t.cardElevation > 0)
            ? [
                BoxShadow(
                  color: Colors.black.withValues(alpha: t.isDark ? 0.22 : 0.06),
                  blurRadius: t.isDark ? 6 : 8,
                  offset: const Offset(0, 1.5),
                ),
              ]
            : null,
      ),
      child: widget.onTap == null
          ? Padding(padding: widget.padding, child: widget.child)
          : Material(
              type: MaterialType.transparency,
              child: InkWell(
                borderRadius: BorderRadius.circular(r),
                splashFactory:
                    t.useSplash ? InkRipple.splashFactory : NoSplash.splashFactory,
                hoverColor: t.hoverBg.withValues(alpha: 0.55),
                onTap: widget.onTap,
                child: Padding(padding: widget.padding, child: widget.child),
              ),
            ),
    );

    if (widget.onTap == null) return box;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: box,
    );
  }
}

/// 侧栏导航项：自动呈现 Windows 左侧 3px 强调竖条 / Material 3 药丸 / Apple 柔和圆角填充。
class SynapNavTile extends StatefulWidget {
  const SynapNavTile({
    super.key,
    required this.icon,
    required this.label,
    required this.selected,
    required this.onTap,
    this.trailing,
    this.dotColor,
    this.compact = false,
  });

  final IconData icon;
  final String label;
  final bool selected;
  final VoidCallback onTap;
  final Widget? trailing;
  final Color? dotColor;
  final bool compact;

  @override
  State<SynapNavTile> createState() => _SynapNavTileState();
}

class _SynapNavTileState extends State<SynapNavTile> {
  bool _hovered = false;
  bool _focused = false;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final selected = widget.selected;
    final fg = selected ? t.navSelectedFg : t.textSecondary;
    final bg = selected
        ? t.selectedBg
        : _hovered
        ? t.hoverBg
        : Colors.transparent;

    return Semantics(
      button: true,
      selected: selected,
      child: FocusableActionDetector(
        mouseCursor: SystemMouseCursors.click,
        onShowHoverHighlight: (value) => setState(() => _hovered = value),
        onShowFocusHighlight: (value) => setState(() => _focused = value),
        actions: {
          ActivateIntent: CallbackAction<ActivateIntent>(
            onInvoke: (_) {
              widget.onTap();
              return null;
            },
          ),
        },
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: widget.onTap,
          child: AnimatedContainer(
            duration: const Duration(milliseconds: 110),
            curve: Curves.easeOut,
            height: widget.compact ? 32 : 36,
            margin: const EdgeInsets.symmetric(vertical: 1),
            decoration: BoxDecoration(
              color: bg,
              border: _focused ? Border.all(color: t.accent, width: 2) : null,
              borderRadius: BorderRadius.circular(t.navRadius),
            ),
            child: Stack(
              alignment: Alignment.centerLeft,
              children: [
                // Windows WinUI 3 标志性左侧强调竖条
                if (selected && t.navIndicator == NavIndicatorStyle.leftBar)
                  Positioned(
                    left: 2,
                    top: 8,
                    bottom: 8,
                    child: Container(
                      width: 3,
                      decoration: BoxDecoration(
                        color: t.accent,
                        borderRadius: BorderRadius.circular(2),
                      ),
                    ),
                  ),
                Padding(
                  padding: EdgeInsets.only(
                    left: t.navIndicator == NavIndicatorStyle.leftBar ? 12 : 10,
                    right: 10,
                  ),
                  child: Row(
                    children: [
                      if (widget.dotColor != null)
                        Container(
                          width: 8,
                          height: 8,
                          margin: const EdgeInsets.symmetric(horizontal: 4),
                          decoration: BoxDecoration(
                            color: widget.dotColor,
                            shape: BoxShape.circle,
                          ),
                        )
                      else
                        Icon(widget.icon, size: 17, color: fg),
                      const SizedBox(width: 9),
                      Expanded(
                        child: Text(
                          widget.label,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 13.5,
                            fontWeight: selected
                                ? FontWeight.w600
                                : FontWeight.w400,
                            color: selected ? t.textPrimary : t.textSecondary,
                          ),
                        ),
                      ),
                      if (widget.trailing != null) ...[
                        const SizedBox(width: 6),
                        widget.trailing!,
                      ],
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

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
              Icon(icon, size: compact ? 15 : 16),
              const SizedBox(width: 6),
            ],
            Text(label, style: TextStyle(fontSize: compact ? 12.5 : 13.5)),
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

/// 跨平台勾选框：Apple 偏柔和圆角 / Windows 4px 锐利方框 / M3 标准圆角。
class SynapCheckbox extends StatelessWidget {
  const SynapCheckbox({
    super.key,
    required this.value,
    required this.onChanged,
  });

  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (t.style == PlatformStyle.linux) {
      return adw.AdwCheckbox(value: value, onChanged: onChanged);
    }

    final radius = switch (t.style) {
      PlatformStyle.apple => 9.0,
      PlatformStyle.windows => 3.5,
      PlatformStyle.material => 4.5,
      PlatformStyle.linux => 4.0,
      PlatformStyle.web || PlatformStyle.auto => 5.0,
    };

    return MouseRegion(
      cursor: onChanged == null
          ? SystemMouseCursors.basic
          : SystemMouseCursors.click,
      child: GestureDetector(
        onTap: onChanged == null ? null : () => onChanged!(!value),
        behavior: HitTestBehavior.opaque,
        child: Padding(
          padding: const EdgeInsets.all(2),
          child: AnimatedContainer(
            duration: const Duration(milliseconds: 120),
            width: 18,
            height: 18,
            decoration: BoxDecoration(
              color: value ? t.accent : Colors.transparent,
              borderRadius: BorderRadius.circular(radius),
              border: Border.all(
                color: value ? t.accent : t.borderStrong,
                width: 1.5,
              ),
            ),
            child: value
                ? Icon(Icons.check_rounded, size: 13, color: t.onAccent)
                : null,
          ),
        ),
      ),
    );
  }
}

/// 跨平台开关：Apple 用真 `CupertinoSwitch`，Windows 用真 `fluent.ToggleSwitch`，其余走 Material 3。
class SynapSwitch extends StatelessWidget {
  const SynapSwitch({
    super.key,
    required this.value,
    required this.onChanged,
  });

  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (t.style == PlatformStyle.apple) {
      return Transform.scale(
        scale: 0.82,
        child: CupertinoSwitch(
          value: value,
          activeTrackColor: t.accent,
          onChanged: onChanged,
        ),
      );
    }
    if (t.style == PlatformStyle.windows) {
      return fluent.ToggleSwitch(
        checked: value,
        onChanged: onChanged,
      );
    }
    if (t.style == PlatformStyle.linux) {
      return adw.AdwSwitch(value: value, onChanged: onChanged);
    }
    return Transform.scale(
      scale: 0.85,
      child: Switch(
        value: value,
        onChanged: onChanged,
      ),
    );
  }
}

/// 视角 / 选项分段切换器（Lens Switcher 核心控件）：
/// Apple 走官方 `CupertinoSlidingSegmentedControl`，其余走按当前规范 Token 绘制的克制分段条。
class SynapSegment<T extends Object> extends StatelessWidget {
  const SynapSegment({
    super.key,
    required this.value,
    required this.items,
    required this.onChanged,
  });

  final T value;
  final List<({T value, String label, IconData? icon})> items;
  final ValueChanged<T> onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (items.isEmpty) return const SizedBox.shrink();

    if (t.style == PlatformStyle.apple) {
      return CupertinoSlidingSegmentedControl<T>(
        groupValue: value,
        thumbColor: t.surfaceBg,
        backgroundColor: t.surfaceSubtleBg,
        padding: const EdgeInsets.all(2),
        onValueChanged: (v) {
          if (v != null) onChanged(v);
        },
        children: {
          for (final item in items)
            item.value: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (item.icon != null) ...[
                    Icon(
                      item.icon,
                      size: 13.5,
                      color: item.value == value ? t.textPrimary : t.textSecondary,
                    ),
                    const SizedBox(width: 5),
                  ],
                  Text(
                    item.label,
                    style: TextStyle(
                      fontSize: 12.5,
                      fontWeight:
                          item.value == value ? FontWeight.w600 : FontWeight.w400,
                      color: item.value == value ? t.textPrimary : t.textSecondary,
                    ),
                  ),
                ],
              ),
            ),
        },
      );
    }

    if (t.style == PlatformStyle.linux) {
      return adw.AdwToggleGroup<T>(
        selectedValue: value,
        onChanged: onChanged,
        height: 30,
        itemPadding: const EdgeInsets.symmetric(horizontal: 10),
        items: [
          for (final item in items)
            adw.AdwToggleItem<T>.withLabel(
              value: item.value,
              icon: item.icon == null ? null : Icon(item.icon, size: 13.5),
              label: Text(
                item.label,
                style: const TextStyle(fontSize: 12.5),
              ),
            ),
        ],
      );
    }

    final outerRadius = t.style == PlatformStyle.material ? 999.0 : t.controlRadius + 2;
    final innerRadius = t.style == PlatformStyle.material ? 999.0 : t.controlRadius;

    return Container(
      padding: const EdgeInsets.all(3),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(outerRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final item in items)
            _SegmentButton(
              label: item.label,
              icon: item.icon,
              selected: item.value == value,
              radius: innerRadius,
              onTap: () => onChanged(item.value),
            ),
        ],
      ),
    );
  }
}

class _SegmentButton extends StatelessWidget {
  const _SegmentButton({
    required this.label,
    required this.icon,
    required this.selected,
    required this.radius,
    required this.onTap,
  });

  final String label;
  final IconData? icon;
  final bool selected;
  final double radius;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        onTap: onTap,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 120),
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
          decoration: BoxDecoration(
            color: selected
                ? (t.style == PlatformStyle.material ? t.selectedBg : t.surfaceBg)
                : Colors.transparent,
            borderRadius: BorderRadius.circular(radius),
            border: selected && t.style != PlatformStyle.material
                ? Border.all(color: t.border, width: t.borderWidth)
                : null,
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (icon != null) ...[
                Icon(
                  icon,
                  size: 13.5,
                  color: selected ? t.textPrimary : t.textSecondary,
                ),
                const SizedBox(width: 5),
              ],
              Text(
                label,
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
                  color: selected ? t.textPrimary : t.textSecondary,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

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

/// 量化指标原子块（对应 012 `ui.metric`，等宽数字对齐）。
class SynapMetric extends StatelessWidget {
  const SynapMetric({
    super.key,
    required this.label,
    required this.value,
    this.unit,
  });

  final String label;
  final String value;
  final String? unit;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: t.cardBorder, width: t.borderWidth),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(label, style: t.textStyle(SynapTextRole.caption)),
          const SizedBox(height: 2),
          Row(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.baseline,
            textBaseline: TextBaseline.alphabetic,
            children: [
              Flexible(
                child: Text(
                  value,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                    color: t.textPrimary,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
              if (unit != null) ...[
                const SizedBox(width: 3),
                Text(unit!, style: t.textStyle(SynapTextRole.caption)),
              ],
            ],
          ),
        ],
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

/// 统一输入框。
class SynapTextField extends StatelessWidget {
  const SynapTextField({
    super.key,
    required this.controller,
    this.hintText,
    this.prefixIcon,
    this.autofocus = false,
    this.focusNode,
    this.minLines,
    this.maxLines = 1,
    this.enabled = true,
    this.textInputAction,
    this.onEditingComplete,
    this.onChanged,
    this.onSubmitted,
  });

  final TextEditingController controller;
  final String? hintText;
  final IconData? prefixIcon;
  final bool autofocus;
  final FocusNode? focusNode;
  final int? minLines;
  final int maxLines;
  final bool enabled;
  final TextInputAction? textInputAction;
  final VoidCallback? onEditingComplete;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return TextField(
      controller: controller,
      autofocus: autofocus,
      focusNode: focusNode,
      minLines: minLines,
      maxLines: maxLines,
      enabled: enabled,
      textInputAction: textInputAction,
      onEditingComplete: onEditingComplete,
      onChanged: onChanged,
      onSubmitted: onSubmitted,
      style: TextStyle(fontSize: 14, color: t.textPrimary),
      decoration: InputDecoration(
        hintText: hintText,
        hintStyle: TextStyle(fontSize: 14, color: t.textMuted),
        prefixIcon: prefixIcon == null
            ? null
            : Icon(prefixIcon, size: 18, color: t.textMuted),
        isDense: true,
        filled: true,
        fillColor: t.surfaceSubtleBg,
        contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        enabledBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(color: t.border, width: t.borderWidth),
        ),
        focusedBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(color: t.accent, width: 1.4),
        ),
      ),
    );
  }
}

/// 居中限宽的滚动内容画布（Demo 与 Live 场景共用，保证阅读与卡片区排版一致）。
class SynapScrollCanvas extends StatelessWidget {
  const SynapScrollCanvas({
    super.key,
    required this.maxWidth,
    required this.children,
    this.bottomPadding = 64,
  });

  final double maxWidth;
  final List<Widget> children;
  final double bottomPadding;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final hPad = constraints.maxWidth < 600 ? 16.0 : 32.0;
        return SingleChildScrollView(
          padding: EdgeInsets.fromLTRB(hPad, 24, hPad, bottomPadding),
          child: Center(
            child: ConstrainedBox(
              constraints: BoxConstraints(maxWidth: maxWidth),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: children,
              ),
            ),
          ),
        );
      },
    );
  }
}
