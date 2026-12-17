import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'backend/synap_backend.dart';
import 'plugins/plugin_controller.dart';
import 'synap_app.dart';
import 'theme/synap_theme.dart';
import 'theme/theme_palette.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  final preferences = SharedPreferencesAsync();
  final systemColors = loadSystemThemeColors();
  const themeModeKey = 'theme_mode';
  const paletteKey = 'theme_palette';
  final savedPalette = preferences.getStringList(paletteKey);
  final savedThemeMode = await preferences.getString(themeModeKey);
  final themeMode = ThemeMode.values.firstWhere(
    (mode) => mode.name == savedThemeMode,
    orElse: () => ThemeMode.system,
  );
  final paletteNames = await savedPalette ?? const <String>[];
  final palette = (
    accent: AccentColor.values.firstWhere(
      (value) => value.name == paletteNames.elementAtOrNull(0),
      orElse: () => defaultThemePalette.accent,
    ),
    style: PaletteStyle.values.firstWhere(
      (value) => value.name == paletteNames.elementAtOrNull(1),
      orElse: () => defaultThemePalette.style,
    ),
  );

  runApp(
    SynapApp(
      loadPlugins: () async {
        final directory = await getApplicationSupportDirectory();
        final backend = await NativeSynapBackend.open(
          '${directory.path}/synap.volume',
        );
        try {
          final plugins = PluginController(backend);
          await plugins.initialize();
          return plugins;
        } catch (_) {
          await backend.close();
          rethrow;
        }
      },
      initialThemeMode: themeMode,
      saveThemeMode: (mode) => preferences.setString(themeModeKey, mode.name),
      initialPalette: palette,
      savePalette: (palette) => preferences.setStringList(paletteKey, [
        palette.accent.name,
        palette.style.name,
      ]),
      systemThemeColors: await systemColors,
    ),
  );
}
