import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'theme_palette.dart';

Future<Map<String, int>> loadSystemThemeColors() async {
  const channel = OptionalMethodChannel('studio.vilinko.synap/colors');
  try {
    return await channel.invokeMapMethod<String, int>('getThemeColors') ??
        const {};
  } on PlatformException {
    return const {};
  }
}

ThemeData synapTheme(
  Brightness brightness, {
  ColorScheme? dynamicColors,
  Map<String, int> systemThemeColors = const {},
  ThemePalette palette = defaultThemePalette,
}) {
  final suffix = brightness == Brightness.light ? 'Light' : 'Dark';
  Color? systemColor(String role) {
    final argb = systemThemeColors['$role$suffix'];
    return argb == null ? null : Color(argb);
  }

  // Compose Scaffold and the old segmented settings use the legacy
  // background and surfaceVariant roles, which Android still exposes.
  final generated = generateThemePalette(
    palette,
    brightness,
    palette.accent.color ??
        systemColor('primary') ??
        dynamicColors?.primary ??
        const Color(0xFF6153A5),
  );
  if (palette != defaultThemePalette) {
    return _theme(generated.colors, generated.background, generated.panel);
  }

  final base = dynamicColors ?? generated.colors;
  final pageBackground = systemColor('background') ?? base.surface;
  final panelBackground =
      systemColor('surfaceVariant') ?? base.surfaceContainerHighest;
  final colors = base.copyWith(
    surface: systemColor('surface'),
    surfaceContainer: systemColor('surfaceContainer'),
    onSurface: systemColor('onSurface'),
    onSurfaceVariant: systemColor('onSurfaceVariant'),
    primary: systemColor('primary'),
    secondary: systemColor('secondary'),
    secondaryContainer: systemColor('secondaryContainer'),
    onSecondaryContainer: systemColor('onSecondaryContainer'),
  );
  return _theme(colors, pageBackground, panelBackground);
}

ThemeData _theme(
  ColorScheme colors,
  Color pageBackground,
  Color panelBackground,
) {
  return ThemeData(
    colorScheme: colors,
    scaffoldBackgroundColor: pageBackground,
    appBarTheme: const AppBarThemeData(surfaceTintColor: Colors.transparent),
    listTileTheme: ListTileThemeData(tileColor: panelBackground),
    navigationRailTheme: NavigationRailThemeData(
      backgroundColor: panelBackground,
      indicatorColor: colors.secondaryContainer,
      selectedIconTheme: IconThemeData(color: colors.onSecondaryContainer),
      unselectedIconTheme: IconThemeData(color: colors.onSurfaceVariant),
    ),
  );
}
