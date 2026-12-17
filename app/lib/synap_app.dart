import 'dart:async';

import 'package:dynamic_color/dynamic_color.dart';
import 'package:material_ui/material_ui.dart';

import 'plugins/plugin_controller.dart';
import 'shell/app_shell.dart';
import 'theme/synap_theme.dart';
import 'theme/theme_palette.dart';

class SynapApp extends StatefulWidget {
  const SynapApp({
    super.key,
    required this.initialThemeMode,
    required this.saveThemeMode,
    this.initialPalette = defaultThemePalette,
    this.savePalette,
    this.systemThemeColors = const {},
    this.loadPlugins,
  });

  final ThemeMode initialThemeMode;
  final Future<void> Function(ThemeMode) saveThemeMode;
  final ThemePalette initialPalette;
  final Future<void> Function(ThemePalette)? savePalette;
  final Map<String, int> systemThemeColors;
  final Future<PluginController> Function()? loadPlugins;

  @override
  State<SynapApp> createState() => _SynapAppState();
}

class _SynapAppState extends State<SynapApp> {
  late ThemeMode _themeMode = widget.initialThemeMode;
  late ThemePalette _palette = widget.initialPalette;
  late Future<PluginController>? _plugins = widget.loadPlugins?.call();

  void _changeThemeMode(ThemeMode themeMode) {
    setState(() => _themeMode = themeMode);
    unawaited(widget.saveThemeMode(themeMode));
  }

  void _changePalette(ThemePalette palette) {
    setState(() => _palette = palette);
    unawaited(widget.savePalette?.call(palette));
  }

  @override
  Widget build(BuildContext context) {
    return DynamicColorBuilder(
      builder: (lightColors, darkColors) => MaterialApp(
        title: 'Synap',
        debugShowCheckedModeBanner: false,
        localizationsDelegates: GlobalMaterialLocalizations.delegates,
        supportedLocales: const [Locale('zh')],
        theme: synapTheme(
          Brightness.light,
          dynamicColors: lightColors,
          systemThemeColors: widget.systemThemeColors,
          palette: _palette,
        ),
        darkTheme: synapTheme(
          Brightness.dark,
          dynamicColors: darkColors,
          systemThemeColors: widget.systemThemeColors,
          palette: _palette,
        ),
        themeMode: _themeMode,
        home: FutureBuilder<PluginController>(
          future: _plugins,
          builder: (context, snapshot) {
            if (_plugins != null && !snapshot.hasData) {
              return Scaffold(
                body: SafeArea(
                  child: Center(
                    child: snapshot.hasError
                        ? Column(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              const Text('无法打开本地数据库'),
                              Padding(
                                padding: const EdgeInsets.all(16),
                                child: Text(snapshot.error.toString()),
                              ),
                              FilledButton(
                                onPressed: () => setState(
                                  () => _plugins = widget.loadPlugins!(),
                                ),
                                child: const Text('重试'),
                              ),
                            ],
                          )
                        : const CircularProgressIndicator(),
                  ),
                ),
              );
            }
            return AppShell(
              themeMode: _themeMode,
              onThemeModeChanged: _changeThemeMode,
              palette: _palette,
              onPaletteChanged: _changePalette,
              plugins: snapshot.data,
            );
          },
        ),
      ),
    );
  }
}
