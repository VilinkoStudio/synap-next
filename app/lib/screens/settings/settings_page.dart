import 'package:material_ui/material_ui.dart';

import 'settings_list.dart';

class SettingsPage extends StatelessWidget {
  const SettingsPage({
    super.key,
    required this.onOpenThemeSettings,
    required this.onOpenAiSettings,
    this.onOpenPluginSettings,
  });

  final VoidCallback onOpenThemeSettings;
  final VoidCallback onOpenAiSettings;
  final VoidCallback? onOpenPluginSettings;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    const outerCorner = Radius.circular(16);
    const innerCorner = Radius.circular(4);

    final entries = [
      ('主题设置', Icons.palette_outlined, onOpenThemeSettings),
      ('AI 设置', Icons.auto_awesome_outlined, onOpenAiSettings),
      if (onOpenPluginSettings != null)
        ('插件管理', Icons.extension_outlined, onOpenPluginSettings!),
    ];
    return SettingsList(
      children: [
        Column(
          spacing: 2,
          children: [
            for (final (index, (label, icon, onTap)) in entries.indexed)
              Material(
                color: theme.listTileTheme.tileColor,
                borderRadius: BorderRadius.vertical(
                  top: index == 0 ? outerCorner : innerCorner,
                  bottom: index == entries.length - 1
                      ? outerCorner
                      : innerCorner,
                ),
                clipBehavior: Clip.antiAlias,
                child: ListTile(
                  contentPadding: const EdgeInsets.symmetric(horizontal: 16),
                  tileColor: Colors.transparent,
                  leading: Icon(icon, color: colors.primary),
                  title: Text(label),
                  trailing: Icon(
                    Icons.chevron_right,
                    color: colors.onSurfaceVariant,
                  ),
                  onTap: onTap,
                ),
              ),
          ],
        ),
      ],
    );
  }
}
