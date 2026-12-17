import 'package:libmonet/material_color_utilities.dart' as monet;
import 'package:material_ui/material_ui.dart';

enum AccentColor {
  system('跟随系统'),
  red('红色', Color(0xFFF44336)),
  pink('粉红', Color(0xFFE91E63)),
  orange('橙色', Color(0xFFFF9800)),
  yellow('黄色', Color(0xFFFBC02D)),
  green('绿色', Color(0xFF4CAF50)),
  teal('青绿', Color(0xFF009688)),
  blue('蓝色', Color(0xFF2196F3)),
  purple('紫色', Color(0xFF9C27B0));

  const AccentColor(this.label, [this.color]);

  final String label;
  final Color? color;
}

enum PaletteStyle {
  tonalSpot('柔和（Tonal Spot）', monet.Variant.tonalSpot),
  neutral('中性（Neutral）', monet.Variant.neutral),
  vibrant('鲜艳（Vibrant）', monet.Variant.vibrant),
  expressive('表现力（Expressive）', monet.Variant.expressive);

  const PaletteStyle(this.label, this.variant);

  final String label;
  final monet.Variant variant;
}

typedef ThemePalette = ({AccentColor accent, PaletteStyle style});

const ThemePalette defaultThemePalette = (
  accent: AccentColor.system,
  style: PaletteStyle.tonalSpot,
);

({ColorScheme colors, Color background, Color panel}) generateThemePalette(
  ThemePalette palette,
  Brightness brightness,
  Color seed,
) {
  final scheme = monet.DynamicScheme.fromPalettesOrKeyColors(
    sourceColorHct: monet.Hct.fromInt(seed.toARGB32()),
    variant: palette.style.variant,
    isDark: brightness == Brightness.dark,
    specVersion: monet.SpecVersion.spec2025,
  );
  return (
    colors: ColorScheme(
      brightness: brightness,
      primary: Color(scheme.primary),
      onPrimary: Color(scheme.onPrimary),
      primaryContainer: Color(scheme.primaryContainer),
      onPrimaryContainer: Color(scheme.onPrimaryContainer),
      primaryFixed: Color(scheme.primaryFixed),
      primaryFixedDim: Color(scheme.primaryFixedDim),
      onPrimaryFixed: Color(scheme.onPrimaryFixed),
      onPrimaryFixedVariant: Color(scheme.onPrimaryFixedVariant),
      secondary: Color(scheme.secondary),
      onSecondary: Color(scheme.onSecondary),
      secondaryContainer: Color(scheme.secondaryContainer),
      onSecondaryContainer: Color(scheme.onSecondaryContainer),
      secondaryFixed: Color(scheme.secondaryFixed),
      secondaryFixedDim: Color(scheme.secondaryFixedDim),
      onSecondaryFixed: Color(scheme.onSecondaryFixed),
      onSecondaryFixedVariant: Color(scheme.onSecondaryFixedVariant),
      tertiary: Color(scheme.tertiary),
      onTertiary: Color(scheme.onTertiary),
      tertiaryContainer: Color(scheme.tertiaryContainer),
      onTertiaryContainer: Color(scheme.onTertiaryContainer),
      tertiaryFixed: Color(scheme.tertiaryFixed),
      tertiaryFixedDim: Color(scheme.tertiaryFixedDim),
      onTertiaryFixed: Color(scheme.onTertiaryFixed),
      onTertiaryFixedVariant: Color(scheme.onTertiaryFixedVariant),
      error: Color(scheme.error),
      onError: Color(scheme.onError),
      errorContainer: Color(scheme.errorContainer),
      onErrorContainer: Color(scheme.onErrorContainer),
      surface: Color(scheme.surface),
      onSurface: Color(scheme.onSurface),
      surfaceDim: Color(scheme.surfaceDim),
      surfaceBright: Color(scheme.surfaceBright),
      surfaceContainerLowest: Color(scheme.surfaceContainerLowest),
      surfaceContainerLow: Color(scheme.surfaceContainerLow),
      surfaceContainer: Color(scheme.surfaceContainer),
      surfaceContainerHigh: Color(scheme.surfaceContainerHigh),
      surfaceContainerHighest: Color(scheme.surfaceContainerHighest),
      onSurfaceVariant: Color(scheme.onSurfaceVariant),
      outline: Color(scheme.outline),
      outlineVariant: Color(scheme.outlineVariant),
      shadow: Color(scheme.shadow),
      scrim: Color(scheme.scrim),
      inverseSurface: Color(scheme.inverseSurface),
      onInverseSurface: Color(scheme.inverseOnSurface),
      inversePrimary: Color(scheme.inversePrimary),
      surfaceTint: Color(scheme.surfaceTint),
    ),
    background: Color(scheme.background),
    panel: Color(scheme.surfaceVariant),
  );
}
