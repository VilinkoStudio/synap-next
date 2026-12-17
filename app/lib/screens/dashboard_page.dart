import 'package:material_ui/material_ui.dart';

import '../plugins/plugin_controller.dart';
import '../plugins/plugin_icon.dart';
import '../plugins/plugin_page.dart';

class DashboardPage extends StatelessWidget {
  const DashboardPage({super.key, this.plugins});

  final PluginController? plugins;

  @override
  Widget build(BuildContext context) {
    final controller = plugins;
    if (controller != null) {
      return ListenableBuilder(
        listenable: controller,
        builder: (context, _) {
          final views = controller.enabledUi;
          return ListView(
            primary: false,
            padding: const EdgeInsets.all(16),
            children: [
              if (views.isEmpty)
                const Padding(
                  padding: EdgeInsets.all(32),
                  child: Center(child: Text('在插件管理中启用或导入 UI 插件')),
                ),
              for (final plugin in views)
                Card(
                  clipBehavior: Clip.antiAlias,
                  child: ListTile(
                    tileColor: Colors.transparent,
                    leading: Icon(pluginIcon(plugin.icon)),
                    title: Text(plugin.name),
                    trailing: const Icon(Icons.chevron_right),
                    onTap: () =>
                        Navigator.of(context, rootNavigator: true).push<void>(
                          MaterialPageRoute(
                            builder: (_) => PluginPage(
                              plugin: plugin,
                              controller: controller,
                            ),
                          ),
                        ),
                  ),
                ),
            ],
          );
        },
      );
    }
    final theme = Theme.of(context);
    return CustomScrollView(
      primary: false,
      slivers: [
        SliverFillRemaining(
          hasScrollBody: false,
          child: Center(
            child: Padding(
              padding: const EdgeInsets.all(16),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  const Icon(Icons.space_dashboard_outlined),
                  const SizedBox(height: 16),
                  Text(
                    '看板还是空的',
                    textAlign: TextAlign.center,
                    style: theme.textTheme.headlineSmall,
                  ),
                  const SizedBox(height: 8),
                  Text(
                    '添加到看板的工具视图会显示在这里。',
                    textAlign: TextAlign.center,
                    style: theme.textTheme.bodyMedium,
                  ),
                ],
              ),
            ),
          ),
        ),
      ],
    );
  }
}
