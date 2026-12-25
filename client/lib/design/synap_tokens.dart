import 'dart:ui' show lerpDouble;

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart' show defaultTargetPlatform;

import 'platform_style.dart';

/// 导航选中指示形态：不同平台最直观的“原生指纹”之一。
enum NavIndicatorStyle {
  /// Apple / Linux / Web：柔和圆角矩形填充。
  roundedFill,

  /// Windows WinUI 3：微浅填充 + 左侧 3px 强调色竖条。
  leftBar,

  /// Android Material 3：大圆角药丸 Tonal 填充。
  pillTonal,
}

extension SynapFadedColor on Color {
  /// 在原有透明度上再淡一档。
  ///
  /// 边框、悬停这些 token 本身就是半透明的，直接 `withValues(alpha: 0.6)`
  /// 会把它们盖成六成黑。
  Color faded(double factor) => withValues(alpha: a * factor);
}

/// 所有页面共用的内容列：标题、列表、正文和输入框对齐同一条左边线。
///
/// 列宽包含两侧各 [inset] 的行内边距。行的悬停底色铺满整列，行里的文字
/// 与标题左缘落在同一条线上。
abstract final class SynapLayout {
  const SynapLayout._();

  /// 阅读列（列表、详情、流、输入框）的最大宽度。
  static const double column = 784;

  /// 卡片墙和看板的最大宽度。
  static const double wall = 1144;

  /// 列内文字到列边的距离。
  static const double inset = 12;

  /// 页面大标题与画布顶部的距离。
  static const double pageTop = 24;

  /// 行首控件（勾选/圆点）的占位宽度。
  static const double lead = 32;

  /// 行首控件与正文的距离。
  static const double leadGap = 6;

  /// 内容列到画布边的最小距离。
  static double margin(double width) =>
      width < SynapBreakpoints.padding ? 4 : 20;

  /// 把 [column] 居中后两侧应留的空白。滚动区保持全宽，鼠标在空白处也能滚。
  static double sidePadding(double width, [double column = SynapLayout.column]) {
    final side = (width - column) / 2;
    final least = margin(width);
    return side > least ? side : least;
  }
}

/// 012 语义间距档位：插件与场景严禁硬编码散落像素。
enum SynapGap { xs, sm, md, lg }

/// 012 语义色阶：跨所有平台规范保持一致的表达力。
enum SynapTone { neutral, accent, ok, warn, danger }

/// 012 文本角色。
enum SynapTextRole { title, subtitle, body, caption, code }

/// 跨场景共用的响应式断点（逻辑像素）。
abstract final class SynapBreakpoints {
  const SynapBreakpoints._();

  /// 对话框窄布局上限。
  static const double dialogNarrow = 560;

  /// 内容区水平内边距切换点。
  static const double padding = 600;

  /// 双栏布局切换点。
  static const double twoPane = 720;

  /// 宽画布上限。
  static const double canvasWide = 900;

  /// 宽侧栏切换点。
  static const double wideSidebar = 1080;
}

/// Synap 统一视觉规范 Token（挂载在 `ThemeData.extensions`）。
///
/// 相当于 Vue 里的 CSS Design Tokens：
/// 场景与插件页面全部只从 `SynapTokens.of(context)` 读取表面、边框、圆角、
/// 强调色与排版节奏，从而一份代码自然呈现五套平台规范。
@immutable
class SynapTokens extends ThemeExtension<SynapTokens> {
  const SynapTokens({
    required this.style,
    required this.brightness,
    required this.canvasBg,
    required this.sidebarBg,
    required this.chromeBg,
    required this.surfaceBg,
    required this.surfaceSubtleBg,
    required this.hoverBg,
    required this.selectedBg,
    required this.border,
    required this.borderStrong,
    required this.cardBorder,
    required this.paneDivider,
    required this.navSelectedFg,
    required this.flatHeaderBar,
    required this.accent,
    required this.accentSoft,
    required this.onAccent,
    required this.textPrimary,
    required this.textSecondary,
    required this.textMuted,
    required this.ok,
    required this.okSoft,
    required this.warn,
    required this.warnSoft,
    required this.danger,
    required this.dangerSoft,
    required this.cardRadius,
    required this.controlRadius,
    required this.navRadius,
    required this.borderWidth,
    required this.cardElevation,
    required this.navIndicator,
    required this.useSplash,
    required this.toolbarHeight,
  });

  final PlatformStyle style;
  final Brightness brightness;

  // 表面层次
  final Color canvasBg;
  final Color sidebarBg;
  final Color chromeBg;
  final Color surfaceBg;
  final Color surfaceSubtleBg;
  final Color hoverBg;
  final Color selectedBg;

  // 线条与强调色
  final Color border;
  final Color borderStrong;
  final Color cardBorder;
  final Color paneDivider;
  final Color navSelectedFg;
  final bool flatHeaderBar;
  final Color accent;
  final Color accentSoft;
  final Color onAccent;

  // 文本层级
  final Color textPrimary;
  final Color textSecondary;
  final Color textMuted;

  // 语义状态色
  final Color ok;
  final Color okSoft;
  final Color warn;
  final Color warnSoft;
  final Color danger;
  final Color dangerSoft;

  // 几何与质感
  final double cardRadius;
  final double controlRadius;
  final double navRadius;
  final double borderWidth;
  final double cardElevation;
  final NavIndicatorStyle navIndicator;
  final bool useSplash;
  final double toolbarHeight;

  bool get isDark => brightness == Brightness.dark;

  /// 行首圆点、行尾箭头这类只作提示、不承载信息的记号。
  Color get faint => textMuted.faded(0.5);

  static SynapTokens of(BuildContext context) {
    final ext = Theme.of(context).extension<SynapTokens>();
    assert(ext != null, 'SynapTokens must be registered on ThemeData.extensions');
    return ext!;
  }

  /// 语义间距解析。
  double gap(SynapGap g) => switch (g) {
        SynapGap.xs => 4,
        SynapGap.sm => 8,
        SynapGap.md => 14,
        SynapGap.lg => 22,
      };

  /// 语义色阶解析：返回 `(前景色, 柔和底色)`。
  (Color fg, Color bg) tone(SynapTone t) => switch (t) {
        SynapTone.neutral => (textSecondary, surfaceSubtleBg),
        SynapTone.accent => (accent, accentSoft),
        SynapTone.ok => (ok, okSoft),
        SynapTone.warn => (warn, warnSoft),
        SynapTone.danger => (danger, dangerSoft),
      };

  /// 统一文本角色样式：强调现代笔记的阅读层级与呼吸感。
  TextStyle textStyle(SynapTextRole role) => switch (role) {
        SynapTextRole.title => TextStyle(
            fontSize: 15,
            fontWeight: FontWeight.w600,
            height: 1.35,
            letterSpacing: -0.15,
            color: textPrimary,
          ),
        SynapTextRole.subtitle => TextStyle(
            fontSize: 13.5,
            fontWeight: FontWeight.w500,
            height: 1.4,
            color: textSecondary,
          ),
        SynapTextRole.body => TextStyle(
            fontSize: 14.5,
            fontWeight: FontWeight.w400,
            height: 1.65,
            color: textPrimary,
          ),
        SynapTextRole.caption => TextStyle(
            fontSize: 12,
            fontWeight: FontWeight.w400,
            height: 1.35,
            color: textMuted,
          ),
        SynapTextRole.code => TextStyle(
            fontFamily: 'monospace',
            fontSize: 12.5,
            height: 1.45,
            color: textPrimary,
          ),
      };

  /// 场景页主标题样式。
  TextStyle get pageTitleStyle => TextStyle(
        fontSize: 26,
        fontWeight: FontWeight.w700,
        height: 1.25,
        letterSpacing: -0.5,
        color: textPrimary,
      );

  /// 侧栏小节标签样式。
  TextStyle get sectionLabelStyle => TextStyle(
        fontSize: 11,
        fontWeight: FontWeight.w600,
        letterSpacing: 0.4,
        color: textMuted,
      );

  @override
  SynapTokens copyWith({
    PlatformStyle? style,
    Brightness? brightness,
    Color? canvasBg,
    Color? sidebarBg,
    Color? chromeBg,
    Color? surfaceBg,
    Color? surfaceSubtleBg,
    Color? hoverBg,
    Color? selectedBg,
    Color? border,
    Color? borderStrong,
    Color? cardBorder,
    Color? paneDivider,
    Color? navSelectedFg,
    bool? flatHeaderBar,
    Color? accent,
    Color? accentSoft,
    Color? onAccent,
    Color? textPrimary,
    Color? textSecondary,
    Color? textMuted,
    Color? ok,
    Color? okSoft,
    Color? warn,
    Color? warnSoft,
    Color? danger,
    Color? dangerSoft,
    double? cardRadius,
    double? controlRadius,
    double? navRadius,
    double? borderWidth,
    double? cardElevation,
    NavIndicatorStyle? navIndicator,
    bool? useSplash,
    double? toolbarHeight,
  }) {
    return SynapTokens(
      style: style ?? this.style,
      brightness: brightness ?? this.brightness,
      canvasBg: canvasBg ?? this.canvasBg,
      sidebarBg: sidebarBg ?? this.sidebarBg,
      chromeBg: chromeBg ?? this.chromeBg,
      surfaceBg: surfaceBg ?? this.surfaceBg,
      surfaceSubtleBg: surfaceSubtleBg ?? this.surfaceSubtleBg,
      hoverBg: hoverBg ?? this.hoverBg,
      selectedBg: selectedBg ?? this.selectedBg,
      border: border ?? this.border,
      borderStrong: borderStrong ?? this.borderStrong,
      cardBorder: cardBorder ?? this.cardBorder,
      paneDivider: paneDivider ?? this.paneDivider,
      navSelectedFg: navSelectedFg ?? this.navSelectedFg,
      flatHeaderBar: flatHeaderBar ?? this.flatHeaderBar,
      accent: accent ?? this.accent,
      accentSoft: accentSoft ?? this.accentSoft,
      onAccent: onAccent ?? this.onAccent,
      textPrimary: textPrimary ?? this.textPrimary,
      textSecondary: textSecondary ?? this.textSecondary,
      textMuted: textMuted ?? this.textMuted,
      ok: ok ?? this.ok,
      okSoft: okSoft ?? this.okSoft,
      warn: warn ?? this.warn,
      warnSoft: warnSoft ?? this.warnSoft,
      danger: danger ?? this.danger,
      dangerSoft: dangerSoft ?? this.dangerSoft,
      cardRadius: cardRadius ?? this.cardRadius,
      controlRadius: controlRadius ?? this.controlRadius,
      navRadius: navRadius ?? this.navRadius,
      borderWidth: borderWidth ?? this.borderWidth,
      cardElevation: cardElevation ?? this.cardElevation,
      navIndicator: navIndicator ?? this.navIndicator,
      useSplash: useSplash ?? this.useSplash,
      toolbarHeight: toolbarHeight ?? this.toolbarHeight,
    );
  }

  @override
  SynapTokens lerp(ThemeExtension<SynapTokens>? other, double t) {
    if (other is! SynapTokens) return this;
    return SynapTokens(
      style: t < 0.5 ? style : other.style,
      brightness: t < 0.5 ? brightness : other.brightness,
      canvasBg: Color.lerp(canvasBg, other.canvasBg, t)!,
      sidebarBg: Color.lerp(sidebarBg, other.sidebarBg, t)!,
      chromeBg: Color.lerp(chromeBg, other.chromeBg, t)!,
      surfaceBg: Color.lerp(surfaceBg, other.surfaceBg, t)!,
      surfaceSubtleBg: Color.lerp(surfaceSubtleBg, other.surfaceSubtleBg, t)!,
      hoverBg: Color.lerp(hoverBg, other.hoverBg, t)!,
      selectedBg: Color.lerp(selectedBg, other.selectedBg, t)!,
      border: Color.lerp(border, other.border, t)!,
      borderStrong: Color.lerp(borderStrong, other.borderStrong, t)!,
      cardBorder: Color.lerp(cardBorder, other.cardBorder, t)!,
      paneDivider: Color.lerp(paneDivider, other.paneDivider, t)!,
      navSelectedFg: Color.lerp(navSelectedFg, other.navSelectedFg, t)!,
      flatHeaderBar: t < 0.5 ? flatHeaderBar : other.flatHeaderBar,
      accent: Color.lerp(accent, other.accent, t)!,
      accentSoft: Color.lerp(accentSoft, other.accentSoft, t)!,
      onAccent: Color.lerp(onAccent, other.onAccent, t)!,
      textPrimary: Color.lerp(textPrimary, other.textPrimary, t)!,
      textSecondary: Color.lerp(textSecondary, other.textSecondary, t)!,
      textMuted: Color.lerp(textMuted, other.textMuted, t)!,
      ok: Color.lerp(ok, other.ok, t)!,
      okSoft: Color.lerp(okSoft, other.okSoft, t)!,
      warn: Color.lerp(warn, other.warn, t)!,
      warnSoft: Color.lerp(warnSoft, other.warnSoft, t)!,
      danger: Color.lerp(danger, other.danger, t)!,
      dangerSoft: Color.lerp(dangerSoft, other.dangerSoft, t)!,
      cardRadius: lerpDouble(cardRadius, other.cardRadius, t)!,
      controlRadius: lerpDouble(controlRadius, other.controlRadius, t)!,
      navRadius: lerpDouble(navRadius, other.navRadius, t)!,
      borderWidth: lerpDouble(borderWidth, other.borderWidth, t)!,
      cardElevation: lerpDouble(cardElevation, other.cardElevation, t)!,
      navIndicator: t < 0.5 ? navIndicator : other.navIndicator,
      useSplash: t < 0.5 ? useSplash : other.useSplash,
      toolbarHeight: lerpDouble(toolbarHeight, other.toolbarHeight, t)!,
    );
  }
}

/// 根据平台规范 + 明暗模式构造精确对照该平台设计规范的 `SynapTokens`。
SynapTokens tokensFor(PlatformStyle style, Brightness brightness) {
  final dark = brightness == Brightness.dark;
  return switch (style) {
    PlatformStyle.apple => _appleTokens(dark),
    PlatformStyle.windows => _windowsTokens(dark),
    PlatformStyle.material => _materialTokens(dark),
    PlatformStyle.linux => _linuxTokens(dark),
    PlatformStyle.web || PlatformStyle.auto => _webTokens(dark),
  };
}

SynapTokens _appleTokens(bool dark) {
  if (!dark) {
    return const SynapTokens(
      style: PlatformStyle.apple,
      brightness: Brightness.light,
      canvasBg: Color(0xFFFFFFFF),
      sidebarBg: Color(0xFFF5F5F7),
      chromeBg: Color(0xFAFFFFFF),
      surfaceBg: Color(0xFFFFFFFF),
      surfaceSubtleBg: Color(0xFFF2F2F7),
      hoverBg: Color(0x0A000000),
      selectedBg: Color(0x18007AFF),
      border: Color(0x17000000),
      borderStrong: Color(0x28000000),
      cardBorder: Color(0x14000000),
      paneDivider: Color(0x1A000000),
      navSelectedFg: Color(0xFF007AFF),
      flatHeaderBar: false,
      accent: Color(0xFF007AFF),
      accentSoft: Color(0x18007AFF),
      onAccent: Color(0xFFFFFFFF),
      textPrimary: Color(0xFF1D1D1F),
      textSecondary: Color(0xFF48484A),
      textMuted: Color(0xFF69696E),
      ok: Color(0xFF248A3D),
      okSoft: Color(0x1A34C759),
      warn: Color(0xFFB25000),
      warnSoft: Color(0x1AFF9500),
      danger: Color(0xFFD70015),
      dangerSoft: Color(0x1AFF3B30),
      cardRadius: 10,
      controlRadius: 7,
      navRadius: 7,
      borderWidth: 0.75,
      cardElevation: 0,
      navIndicator: NavIndicatorStyle.roundedFill,
      useSplash: false,
      toolbarHeight: 48,
    );
  }
  return const SynapTokens(
    style: PlatformStyle.apple,
    brightness: Brightness.dark,
    canvasBg: Color(0xFF1C1C1E),
    sidebarBg: Color(0xFF141416),
    chromeBg: Color(0xFA1C1C1E),
    surfaceBg: Color(0xFF262629),
    surfaceSubtleBg: Color(0xFF2C2C2E),
    hoverBg: Color(0x12FFFFFF),
    selectedBg: Color(0x2B0A84FF),
    border: Color(0x1EFFFFFF),
    borderStrong: Color(0x33FFFFFF),
    cardBorder: Color(0x18FFFFFF),
    paneDivider: Color(0x22FFFFFF),
    navSelectedFg: Color(0xFF0A84FF),
    flatHeaderBar: false,
    accent: Color(0xFF0A84FF),
    accentSoft: Color(0x280A84FF),
    onAccent: Color(0xFFFFFFFF),
    textPrimary: Color(0xFFF2F2F7),
    textSecondary: Color(0xFFC7C7CC),
    textMuted: Color(0xFFA1A1A6),
    ok: Color(0xFF30D158),
    okSoft: Color(0x2630D158),
    warn: Color(0xFFFF9F0A),
    warnSoft: Color(0x26FF9F0A),
    danger: Color(0xFFFF453A),
    dangerSoft: Color(0x26FF453A),
    cardRadius: 10,
    controlRadius: 7,
    navRadius: 7,
    borderWidth: 0.75,
    cardElevation: 0,
    navIndicator: NavIndicatorStyle.roundedFill,
    useSplash: false,
    toolbarHeight: 48,
  );
}

SynapTokens _windowsTokens(bool dark) {
  if (!dark) {
    return const SynapTokens(
      style: PlatformStyle.windows,
      brightness: Brightness.light,
      canvasBg: Color(0xFFF9F9F9),
      sidebarBg: Color(0xFFF3F3F3),
      chromeBg: Color(0xFFF3F3F3),
      surfaceBg: Color(0xFFFFFFFF),
      surfaceSubtleBg: Color(0xFFF2F2F2),
      hoverBg: Color(0x0B000000),
      selectedBg: Color(0x0F000000),
      border: Color(0x16000000),
      borderStrong: Color(0x29000000),
      cardBorder: Color(0x14000000),
      paneDivider: Color(0x16000000),
      navSelectedFg: Color(0xFF1B1B1B),
      flatHeaderBar: false,
      accent: Color(0xFF0067C0),
      accentSoft: Color(0x180067C0),
      onAccent: Color(0xFFFFFFFF),
      textPrimary: Color(0xFF1B1B1B),
      textSecondary: Color(0xFF5D5D5D),
      textMuted: Color(0xFF666666),
      ok: Color(0xFF0F7B0F),
      okSoft: Color(0x1A0F7B0F),
      warn: Color(0xFF9D5D00),
      warnSoft: Color(0x1A9D5D00),
      danger: Color(0xFFC42B1C),
      dangerSoft: Color(0x1AC42B1C),
      cardRadius: 6,
      controlRadius: 4,
      navRadius: 4,
      borderWidth: 1,
      cardElevation: 0,
      navIndicator: NavIndicatorStyle.leftBar,
      useSplash: false,
      toolbarHeight: 48,
    );
  }
  return const SynapTokens(
    style: PlatformStyle.windows,
    brightness: Brightness.dark,
    canvasBg: Color(0xFF202020),
    sidebarBg: Color(0xFF1A1A1A),
    chromeBg: Color(0xFF1A1A1A),
    surfaceBg: Color(0xFF2B2B2B),
    surfaceSubtleBg: Color(0xFF323232),
    hoverBg: Color(0x10FFFFFF),
    selectedBg: Color(0x16FFFFFF),
    border: Color(0x1AFFFFFF),
    borderStrong: Color(0x2EFFFFFF),
    cardBorder: Color(0x14FFFFFF),
    paneDivider: Color(0x1AFFFFFF),
    navSelectedFg: Color(0xFFF3F3F3),
    flatHeaderBar: false,
    accent: Color(0xFF60CDFF),
    accentSoft: Color(0x2460CDFF),
    onAccent: Color(0xFF001E2E),
    textPrimary: Color(0xFFF3F3F3),
    textSecondary: Color(0xFFC8C8C8),
    textMuted: Color(0xFFA6A6A6),
    ok: Color(0xFF6CCB5F),
    okSoft: Color(0x246CCB5F),
    warn: Color(0xFFFCE100),
    warnSoft: Color(0x24FCE100),
    danger: Color(0xFFFF99A4),
    dangerSoft: Color(0x24FF99A4),
    cardRadius: 6,
    controlRadius: 4,
    navRadius: 4,
    borderWidth: 1,
    cardElevation: 0,
    navIndicator: NavIndicatorStyle.leftBar,
    useSplash: false,
    toolbarHeight: 48,
  );
}

SynapTokens _materialTokens(bool dark) {
  final scheme = ColorScheme.fromSeed(
    seedColor: const Color(0xFF1A73E8),
    brightness: dark ? Brightness.dark : Brightness.light,
  );
  return SynapTokens(
    style: PlatformStyle.material,
    brightness: scheme.brightness,
    canvasBg: scheme.surface,
    sidebarBg: scheme.surfaceContainerLow,
    chromeBg: scheme.surface,
    surfaceBg: scheme.surfaceContainerLowest,
    surfaceSubtleBg: scheme.surfaceContainerHigh,
    hoverBg: scheme.onSurface.withValues(alpha: 0.06),
    selectedBg: scheme.secondaryContainer,
    border: scheme.outlineVariant.withValues(alpha: 0.75),
    borderStrong: scheme.outline,
    cardBorder: scheme.outlineVariant.withValues(alpha: 0.55),
    paneDivider: scheme.outlineVariant.withValues(alpha: 0.65),
    navSelectedFg: scheme.onSecondaryContainer,
    flatHeaderBar: false,
    accent: scheme.primary,
    accentSoft: scheme.primaryContainer,
    onAccent: scheme.onPrimary,
    textPrimary: scheme.onSurface,
    textSecondary: scheme.onSurfaceVariant,
    textMuted: Color.lerp(scheme.onSurfaceVariant, scheme.surface, 0.15)!,
    ok: dark ? const Color(0xFF81C995) : const Color(0xFF137333),
    okSoft: (dark ? const Color(0xFF81C995) : const Color(0xFF137333))
        .withValues(alpha: 0.16),
    warn: dark ? const Color(0xFFFDD663) : const Color(0xFFB06000),
    warnSoft: (dark ? const Color(0xFFFDD663) : const Color(0xFFB06000))
        .withValues(alpha: 0.16),
    danger: scheme.error,
    dangerSoft: scheme.errorContainer,
    cardRadius: 16,
    controlRadius: 12,
    navRadius: 999,
    borderWidth: 1,
    cardElevation: dark ? 0 : 0.5,
    navIndicator: NavIndicatorStyle.pillTonal,
    useSplash: true,
    toolbarHeight: 54,
  );
}

/// Linux GTK4 / Libadwaita（由 `adwaitter` 官方色彩体系直出）：
/// 直接读取 `AdwColorScheme.light()` / `AdwColorScheme.dark()` 与 `AdwMetrics`，
/// 控件门面在 `synap_kit.dart` 里走真 `AdwCard / AdwButton / AdwSwitch / AdwCheckbox / AdwToggleGroup`。
SynapTokens _linuxTokens(bool dark) {
  final c = dark ? adw.AdwColorScheme.dark() : adw.AdwColorScheme.light();
  final cardSolid = Color.alphaBlend(c.cardBackground, c.windowBackground);
  final subtleSolid = Color.alphaBlend(c.hoverColor, cardSolid);

  return SynapTokens(
    style: PlatformStyle.linux,
    brightness: dark ? Brightness.dark : Brightness.light,
    canvasBg: c.windowBackground,
    sidebarBg: c.sidebarBackground,
    chromeBg: c.windowBackground,
    surfaceBg: cardSolid,
    surfaceSubtleBg: subtleSolid,
    hoverBg: c.hoverColor,
    selectedBg: c.sidebarSelectedBackground,
    border: c.dividerColor,
    borderStrong: c.borderColor,
    cardBorder: dark ? const Color(0x0AFFFFFF) : const Color(0x0D000006),
    paneDivider: c.sidebarBorder,
    navSelectedFg: c.windowForeground,
    flatHeaderBar: true,
    accent: c.accentColor,
    accentSoft: adw.AdwColors.colorMixTransparent(c.accentColor, dark ? 0.24 : 0.14),
    onAccent: c.accentForeground,
    textPrimary: c.windowForeground,
    textSecondary: dark
        ? const Color(0xFFC6C6C8)
        : const Color(0xFF5E5E62),
    textMuted: dark ? const Color(0xFFB0B0B3) : const Color(0xFF6B6B6F),
    ok: c.successColor,
    okSoft: adw.AdwColors.colorMixTransparent(c.successColor, dark ? 0.22 : 0.14),
    warn: c.warningColor,
    warnSoft: adw.AdwColors.colorMixTransparent(c.warningColor, dark ? 0.22 : 0.14),
    danger: c.destructiveColor,
    dangerSoft:
        adw.AdwColors.colorMixTransparent(c.destructiveColor, dark ? 0.22 : 0.14),
    cardRadius: adw.AdwMetrics.cardRadius,
    controlRadius: adw.AdwMetrics.buttonRadius,
    navRadius: adw.AdwMetrics.buttonRadius,
    borderWidth: 1,
    cardElevation: 1.0,
    navIndicator: NavIndicatorStyle.roundedFill,
    useSplash: false,
    toolbarHeight: adw.AdwMetrics.headerBarHeight,
  );
}

SynapTokens _webTokens(bool dark) {
  if (!dark) {
    return const SynapTokens(
      style: PlatformStyle.web,
      brightness: Brightness.light,
      canvasBg: Color(0xFFFFFFFF),
      sidebarBg: Color(0xFFF8F9FA),
      chromeBg: Color(0xFFFFFFFF),
      surfaceBg: Color(0xFFFFFFFF),
      surfaceSubtleBg: Color(0xFFF3F4F6),
      hoverBg: Color(0x0A111827),
      selectedBg: Color(0x140E7C6B),
      border: Color(0xFFE5E7EB),
      borderStrong: Color(0xFFD1D5DB),
      cardBorder: Color(0xFFE5E7EB),
      paneDivider: Color(0xFFE5E7EB),
      navSelectedFg: Color(0xFF0E7C6B),
      flatHeaderBar: false,
      accent: Color(0xFF0E7C6B),
      accentSoft: Color(0x160E7C6B),
      onAccent: Color(0xFFFFFFFF),
      textPrimary: Color(0xFF111827),
      textSecondary: Color(0xFF4B5563),
      textMuted: Color(0xFF57606A),
      ok: Color(0xFF059669),
      okSoft: Color(0x18059669),
      warn: Color(0xFFD97706),
      warnSoft: Color(0x18D97706),
      danger: Color(0xFFDC2626),
      dangerSoft: Color(0x18DC2626),
      cardRadius: 8,
      controlRadius: 6,
      navRadius: 6,
      borderWidth: 1,
      cardElevation: 0,
      navIndicator: NavIndicatorStyle.roundedFill,
      useSplash: false,
      toolbarHeight: 48,
    );
  }
  return const SynapTokens(
    style: PlatformStyle.web,
    brightness: Brightness.dark,
    canvasBg: Color(0xFF0F1115),
    sidebarBg: Color(0xFF14171D),
    chromeBg: Color(0xFF0F1115),
    surfaceBg: Color(0xFF171B22),
    surfaceSubtleBg: Color(0xFF1F242D),
    hoverBg: Color(0x12FFFFFF),
    selectedBg: Color(0x282DD4BF),
    border: Color(0xFF262C36),
    borderStrong: Color(0xFF374151),
    cardBorder: Color(0xFF262C36),
    paneDivider: Color(0xFF262C36),
    navSelectedFg: Color(0xFF2DD4BF),
    flatHeaderBar: false,
    accent: Color(0xFF2DD4BF),
    accentSoft: Color(0x222DD4BF),
    onAccent: Color(0xFF042F2E),
    textPrimary: Color(0xFFF3F4F6),
    textSecondary: Color(0xFFD1D5DB),
    textMuted: Color(0xFFA3ACB9),
    ok: Color(0xFF34D399),
    okSoft: Color(0x2234D399),
    warn: Color(0xFFFBBF24),
    warnSoft: Color(0x22FBBF24),
    danger: Color(0xFFF87171),
    dangerSoft: Color(0x22F87171),
    cardRadius: 8,
    controlRadius: 6,
    navRadius: 6,
    borderWidth: 1,
    cardElevation: 0,
    navIndicator: NavIndicatorStyle.roundedFill,
    useSplash: false,
    toolbarHeight: 48,
  );
}

const _unspaced = TextStyle(letterSpacing: 0);
const _unspacedText = TextTheme(
  displayLarge: _unspaced,
  displayMedium: _unspaced,
  displaySmall: _unspaced,
  headlineLarge: _unspaced,
  headlineMedium: _unspaced,
  headlineSmall: _unspaced,
  titleLarge: _unspaced,
  titleMedium: _unspaced,
  titleSmall: _unspaced,
  bodyLarge: _unspaced,
  bodyMedium: _unspaced,
  bodySmall: _unspaced,
  labelLarge: _unspaced,
  labelMedium: _unspaced,
  labelSmall: _unspaced,
);

/// 构造挂载了 `SynapTokens` 的标准 Material `ThemeData`。
ThemeData buildSynapThemeData(PlatformStyle style, Brightness brightness) {
  final tokens = tokensFor(style, brightness);
  final targetPlatform = switch (style) {
    PlatformStyle.apple => defaultTargetPlatform==TargetPlatform.iOS?TargetPlatform.iOS:TargetPlatform.macOS,
    PlatformStyle.windows => TargetPlatform.windows,
    PlatformStyle.material => TargetPlatform.android,
    PlatformStyle.linux => TargetPlatform.linux,
    PlatformStyle.web || PlatformStyle.auto => TargetPlatform.linux,
  };

  final base = ThemeData(
    useMaterial3: true,
    brightness: brightness,
    colorScheme: ColorScheme.fromSeed(
      seedColor: tokens.accent,
      brightness: brightness,
    ),
  );
  final controlShape = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(tokens.controlRadius),
  );
  final menuShape = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(tokens.controlRadius + 3),
    side: BorderSide(color: tokens.border, width: tokens.borderWidth),
  );
  // 控件字号跟 SynapButton 一致；直接用 Material 按钮的对话框不再另成一套。
  const controlText = TextStyle(
    fontSize: 13.5,
    fontWeight: FontWeight.w500,
    letterSpacing: 0,
  );
  const controlPadding = EdgeInsets.symmetric(horizontal: 14);
  final menuShadow = Colors.black.withValues(alpha: tokens.isDark ? 0.5 : 0.22);
  OutlineInputBorder inputBorder(Color color, double width) =>
      OutlineInputBorder(
        borderRadius: BorderRadius.circular(tokens.controlRadius),
        borderSide: BorderSide(color: color, width: width),
      );

  return base.copyWith(
    // Material 默认给正文加字距，中文会显得松散。
    textTheme: base.textTheme.merge(_unspacedText),
    platform: targetPlatform,
    scaffoldBackgroundColor: tokens.canvasBg,
    splashFactory: tokens.useSplash ? InkRipple.splashFactory : NoSplash.splashFactory,
    hoverColor: tokens.hoverBg,
    dividerColor: tokens.border,
    colorScheme: base.colorScheme.copyWith(
      primary: tokens.accent,
      onPrimary: tokens.onAccent,
      surface: tokens.canvasBg,
      onSurface: tokens.textPrimary,
      onSurfaceVariant: tokens.textSecondary,
      outline: tokens.borderStrong,
      outlineVariant: tokens.border,
    ),
    appBarTheme: AppBarTheme(
      backgroundColor: tokens.chromeBg,
      foregroundColor: tokens.textPrimary,
      elevation: 0,
      scrolledUnderElevation: 0,
      toolbarHeight: tokens.toolbarHeight,
      titleTextStyle: TextStyle(
        fontSize: 16.5,
        fontWeight: FontWeight.w600,
        color: tokens.textPrimary,
      ),
    ),
    cardTheme: CardThemeData(
      color: tokens.surfaceBg,
      elevation: tokens.cardElevation,
      margin: EdgeInsets.zero,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(tokens.cardRadius),
        side: BorderSide(color: tokens.border, width: tokens.borderWidth),
      ),
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: tokens.surfaceBg,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(tokens.cardRadius + 2),
        side: BorderSide(color: tokens.border, width: tokens.borderWidth),
      ),
      titleTextStyle: TextStyle(
        fontSize: 17,
        fontWeight: FontWeight.w600,
        color: tokens.textPrimary,
      ),
      contentTextStyle: TextStyle(
        fontSize: 14,
        height: 1.55,
        color: tokens.textSecondary,
      ),
    ),
    tooltipTheme: TooltipThemeData(
      waitDuration: const Duration(milliseconds: 450),
      decoration: BoxDecoration(
        color: tokens.isDark ? const Color(0xFF3A3A3D) : const Color(0xFF1F2328),
        borderRadius: BorderRadius.circular(tokens.controlRadius),
      ),
      textStyle: const TextStyle(color: Colors.white, fontSize: 12),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: IconButton.styleFrom(
        iconSize: 19,
        foregroundColor: tokens.textSecondary,
        hoverColor: tokens.hoverBg,
        shape: controlShape,
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        foregroundColor: tokens.textSecondary,
        textStyle: controlText,
        padding: controlPadding,
        shape: controlShape,
      ),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        textStyle: controlText,
        padding: controlPadding,
        shape: controlShape,
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        foregroundColor: tokens.textPrimary,
        textStyle: controlText,
        padding: controlPadding,
        shape: controlShape,
        side: BorderSide(color: tokens.borderStrong, width: tokens.borderWidth),
      ),
    ),
    popupMenuTheme: PopupMenuThemeData(
      color: tokens.surfaceBg,
      surfaceTintColor: Colors.transparent,
      shadowColor: menuShadow,
      elevation: 6,
      shape: menuShape,
      menuPadding: const EdgeInsets.symmetric(vertical: 5),
      textStyle: TextStyle(fontSize: 13.5, color: tokens.textPrimary),
      labelTextStyle: WidgetStatePropertyAll(
        TextStyle(fontSize: 13.5, color: tokens.textPrimary),
      ),
    ),
    menuTheme: MenuThemeData(
      style: MenuStyle(
        backgroundColor: WidgetStatePropertyAll(tokens.surfaceBg),
        surfaceTintColor: const WidgetStatePropertyAll(Colors.transparent),
        shadowColor: WidgetStatePropertyAll(menuShadow),
        elevation: const WidgetStatePropertyAll(6),
        padding: const WidgetStatePropertyAll(
          EdgeInsets.symmetric(horizontal: 5, vertical: 5),
        ),
        shape: WidgetStatePropertyAll(menuShape),
      ),
    ),
    menuButtonTheme: MenuButtonThemeData(
      style: MenuItemButton.styleFrom(
        foregroundColor: tokens.textPrimary,
        iconColor: tokens.textSecondary,
        iconSize: 17,
        textStyle: controlText.copyWith(fontWeight: FontWeight.w400),
        padding: const EdgeInsets.symmetric(horizontal: 10),
        shape: controlShape,
      ),
    ),
    listTileTheme: ListTileThemeData(
      iconColor: tokens.textSecondary,
      textColor: tokens.textPrimary,
      titleTextStyle: TextStyle(fontSize: 14, color: tokens.textPrimary),
      subtitleTextStyle: tokens.textStyle(SynapTextRole.caption),
      shape: controlShape,
      horizontalTitleGap: 12,
    ),
    inputDecorationTheme: InputDecorationTheme(
      isDense: true,
      filled: true,
      fillColor: tokens.surfaceSubtleBg,
      hintStyle: TextStyle(fontSize: 13.5, color: tokens.textMuted),
      helperStyle: tokens.textStyle(SynapTextRole.caption),
      contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 11),
      enabledBorder: inputBorder(tokens.border, tokens.borderWidth),
      focusedBorder: inputBorder(tokens.accent, 1.4),
      errorBorder: inputBorder(tokens.danger, tokens.borderWidth),
      focusedErrorBorder: inputBorder(tokens.danger, 1.4),
    ),
    tabBarTheme: TabBarThemeData(
      labelStyle: const TextStyle(fontSize: 13.5, fontWeight: FontWeight.w600),
      unselectedLabelStyle: const TextStyle(
        fontSize: 13.5,
        fontWeight: FontWeight.w500,
      ),
      labelColor: tokens.textPrimary,
      unselectedLabelColor: tokens.textMuted,
      indicatorColor: tokens.accent,
      dividerColor: Colors.transparent,
      overlayColor: WidgetStatePropertyAll(tokens.hoverBg),
    ),
    snackBarTheme: SnackBarThemeData(
      behavior: SnackBarBehavior.floating,
      backgroundColor: tokens.isDark
          ? const Color(0xFF3A3A3D)
          : const Color(0xFF2A2C30),
      contentTextStyle: const TextStyle(fontSize: 13.5, color: Colors.white),
      elevation: 3,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(tokens.controlRadius + 3),
      ),
    ),
    dividerTheme: DividerThemeData(
      color: tokens.border,
      thickness: tokens.borderWidth,
    ),
    extensions: [tokens],
  );
}

/// 同步 FluentTheme（供 Windows 风格下的薄控件门面安全使用，不引入重型外框）。
fluent.FluentThemeData buildSynapFluentTheme(Brightness brightness) {
  return brightness == Brightness.dark
      ? fluent.FluentThemeData.dark()
      : fluent.FluentThemeData.light();
}

/// 同步 AdwTheme（供 Linux 风格下的真 `adwaitter` 控件使用）。
adw.AdwThemeData buildSynapAdwTheme(Brightness brightness) {
  return brightness == Brightness.dark
      ? adw.AdwThemeData.dark()
      : adw.AdwThemeData.light();
}
