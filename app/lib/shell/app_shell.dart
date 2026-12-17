import 'package:material_ui/material_ui.dart';

import '../plugins/plugin_controller.dart';
import '../screens/dashboard_page.dart';
import '../screens/settings/ai_settings_page.dart';
import '../screens/settings/plugin_settings_page.dart';
import '../screens/settings/settings_page.dart';
import '../screens/settings/theme_settings_page.dart';
import '../theme/theme_palette.dart';

enum _Destination {
  dashboard('看板', Icons.space_dashboard_outlined, Icons.space_dashboard),
  settings('设置', Icons.settings_outlined, Icons.settings);

  const _Destination(this.label, this.icon, this.selectedIcon);

  final String label;
  final IconData icon;
  final IconData selectedIcon;
}

class AppShell extends StatefulWidget {
  const AppShell({
    super.key,
    required this.themeMode,
    required this.onThemeModeChanged,
    required this.palette,
    required this.onPaletteChanged,
    this.plugins,
  });

  final ThemeMode themeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;
  final ThemePalette palette;
  final ValueChanged<ThemePalette> onPaletteChanged;
  final PluginController? plugins;

  @override
  State<AppShell> createState() => _AppShellState();
}

class _AppShellState extends State<AppShell> {
  static const _railBreakpoint = 600.0;

  _Destination _selection = _Destination.dashboard;

  void _select(int index) {
    setState(() => _selection = _Destination.values[index]);
  }

  void _openThemeSettings() {
    final themeMode = widget.themeMode;
    final onThemeModeChanged = widget.onThemeModeChanged;
    final palette = widget.palette;
    final onPaletteChanged = widget.onPaletteChanged;
    Navigator.of(context, rootNavigator: true).push<void>(
      MaterialPageRoute<void>(
        builder: (context) => ThemeSettingsPage(
          initialThemeMode: themeMode,
          onThemeModeChanged: onThemeModeChanged,
          initialPalette: palette,
          onPaletteChanged: onPaletteChanged,
        ),
      ),
    );
  }

  void _openAiSettings() {
    Navigator.of(context, rootNavigator: true).push<void>(
      MaterialPageRoute<void>(builder: (context) => const AiSettingsPage()),
    );
  }

  @override
  Widget build(BuildContext context) {
    final width = MediaQuery.sizeOf(context).width;
    final showRail = width >= _railBreakpoint;

    return PopScope<void>(
      canPop: _selection == _Destination.dashboard,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop && _selection != _Destination.dashboard) {
          _select(_Destination.dashboard.index);
        }
      },
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (showRail) ...[
            NavigationRail(
              selectedIndex: _selection.index,
              onDestinationSelected: _select,
              labelType: NavigationRailLabelType.all,
              scrollable: true,
              destinations: [
                for (final destination in _Destination.values)
                  NavigationRailDestination(
                    icon: Icon(destination.icon),
                    selectedIcon: Icon(destination.selectedIcon),
                    label: Text(
                      destination.label,
                      style: TextStyle(
                        color: destination == _selection
                            ? Theme.of(context).colorScheme.secondary
                            : Theme.of(context).colorScheme.onSurfaceVariant,
                      ),
                    ),
                  ),
              ],
            ),
            const VerticalDivider(width: 1),
          ],
          Expanded(
            child: Scaffold(
              appBar: AppBar(
                key: ValueKey(_selection),
                animateColor: true,
                title: Text(
                  _selection == _Destination.dashboard
                      ? 'Synap'
                      : _selection.label,
                ),
              ),
              body: SafeArea(
                top: false,
                child: IndexedStack(
                  index: _selection.index,
                  children: [
                    DashboardPage(plugins: widget.plugins),
                    SettingsPage(
                      onOpenThemeSettings: _openThemeSettings,
                      onOpenAiSettings: _openAiSettings,
                      onOpenPluginSettings: widget.plugins == null
                          ? null
                          : () {
                              Navigator.of(
                                context,
                                rootNavigator: true,
                              ).push<void>(
                                MaterialPageRoute(
                                  builder: (_) => PluginSettingsPage(
                                    controller: widget.plugins!,
                                  ),
                                ),
                              );
                            },
                    ),
                  ],
                ),
              ),
              bottomNavigationBar: showRail
                  ? null
                  : NavigationBar(
                      selectedIndex: _selection.index,
                      onDestinationSelected: _select,
                      destinations: [
                        for (final destination in _Destination.values)
                          NavigationDestination(
                            icon: Icon(destination.icon),
                            selectedIcon: Icon(destination.selectedIcon),
                            label: destination.label,
                          ),
                      ],
                    ),
            ),
          ),
        ],
      ),
    );
  }
}
