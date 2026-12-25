part of '../synap_kit.dart';

/// 所在行或卡片是否被指着。触屏没有悬停，视为一直指着。
class SynapHoverScope extends InheritedWidget {
  const SynapHoverScope({
    super.key,
    required this.active,
    required super.child,
  });

  final bool active;

  static bool of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<SynapHoverScope>()?.active ??
      true;

  @override
  bool updateShouldNotify(SynapHoverScope old) => active != old.active;
}

/// 行尾的次要操作：平时不画，指到这一行或键盘聚焦到它时才浮出。
/// 布局、点击和无障碍语义始终都在。
class SynapReveal extends StatefulWidget {
  const SynapReveal({super.key, required this.child, this.pinned = false});

  final Widget child;

  /// 菜单打开之类的时候保持可见。
  final bool pinned;

  static bool get touch => switch (defaultTargetPlatform) {
    TargetPlatform.iOS || TargetPlatform.android => true,
    _ => false,
  };

  @override
  State<SynapReveal> createState() => _SynapRevealState();
}

class _SynapRevealState extends State<SynapReveal> {
  bool _focused = false;

  @override
  Widget build(BuildContext context) => Focus(
    canRequestFocus: false,
    skipTraversal: true,
    onFocusChange: (value) => setState(() => _focused = value),
    child: AnimatedOpacity(
      duration: const Duration(milliseconds: 110),
      opacity:
          widget.pinned ||
              _focused ||
              SynapReveal.touch ||
              SynapHoverScope.of(context)
          ? 1
          : 0,
      alwaysIncludeSemantics: true,
      child: widget.child,
    ),
  );
}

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
        borderRadius: widget.radius == null
            ? null
            : BorderRadius.circular(widget.radius!),
        child: widget.child,
      );
    }

    final r =
        widget.radius ?? (widget.embedded ? t.controlRadius : t.cardRadius);
    final bg = widget.selected
        ? t.accentSoft
        : widget.embedded
        ? (_hovered && widget.onTap != null ? t.hoverBg : Colors.transparent)
        : widget.subtle
        ? t.surfaceSubtleBg
        : t.surfaceBg;
    final borderColor = widget.embedded
        ? (widget.selected
              ? t.accent.withValues(alpha: 0.45)
              : Colors.transparent)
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
                splashFactory: t.useSplash
                    ? InkRipple.splashFactory
                    : NoSplash.splashFactory,
                // 平铺行的悬停底色由外层容器画；这里只给卡片加一层更淡的。
                hoverColor: widget.embedded
                    ? Colors.transparent
                    : t.hoverBg.faded(0.55),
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
      child: SynapHoverScope(active: _hovered, child: box),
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
    this.actions,
    this.actionsPinned = false,
    this.dotColor,
    this.compact = false,
  });

  final IconData icon;
  final String label;
  final bool selected;
  final VoidCallback onTap;
  final Widget? trailing;

  /// 整理这一项的操作。指到时才浮出，平时把宽度让给名称。
  final Widget? actions;
  final bool actionsPinned;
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
    final showActions =
        _hovered || _focused || widget.actionsPinned || SynapReveal.touch;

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
                    right: widget.actions != null && showActions ? 58 : 10,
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
                if (widget.actions case final actions?)
                  Positioned(
                    top: 0,
                    bottom: 0,
                    right: 4,
                    child: SynapHoverScope(
                      active: _hovered || _focused,
                      child: SynapReveal(
                        pinned: widget.actionsPinned,
                        child: Center(child: actions),
                      ),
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
        final hPad = SynapLayout.margin(constraints.maxWidth);
        return SingleChildScrollView(
          padding: EdgeInsets.fromLTRB(
            hPad,
            SynapLayout.pageTop,
            hPad,
            bottomPadding,
          ),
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
