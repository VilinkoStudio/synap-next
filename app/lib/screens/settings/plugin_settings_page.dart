import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import 'package:share_plus/share_plus.dart';

import '../../plugins/database_plugin.dart';
import '../../plugins/plugin_controller.dart';
import '../../plugins/plugin_icon.dart';
import '../../plugins/plugin_manifest.dart';
import '../../plugins/ui_plugin.dart';

class PluginSettingsPage extends StatefulWidget {
  const PluginSettingsPage({super.key, required this.controller});
  final PluginController controller;
  @override
  State<PluginSettingsPage> createState() => _PluginSettingsPageState();
}

class _PluginSettingsPageState extends State<PluginSettingsPage> {
  bool _importing = false;

  Future<void> _import() async {
    if (_importing || widget.controller.busy) return;
    setState(() => _importing = true);
    try {
      final file = await openFile(
        acceptedTypeGroups: [
          XTypeGroup(
            label: 'Synap 插件 (.synap)',
            // Android resolves extensions through MimeTypeMap, which has no
            // entry for custom types. Providers expose these as generic files.
            extensions: defaultTargetPlatform == TargetPlatform.android
                ? null
                : const ['synap'],
            mimeTypes: ['application/json', 'application/octet-stream'],
          ),
        ],
      );
      if (file == null) return;
      // Android providers may rename the cached file from its MIME type.
      // Validate the package contents independently of that temporary filename.
      if (await file.length() > 1024 * 1024) {
        throw const FormatException('插件文件不能超过 1 MiB');
      }
      final source = utf8.decode(await file.readAsBytes());
      final manifest = PluginManifest.parse(PluginManifest.decode(source));
      final ui = manifest.kind == PluginKind.ui ? UiPlugin.parse(source) : null;
      final data = ui == null ? DatabasePlugin.parse(source) : null;
      if (data != null) {
        final validated = await widget.controller.backend.request({
          'op': 'validate_data',
          'source': data.luaSource,
        });
        if (validated['id'] != manifest.id) {
          throw const FormatException('插件清单 ID 与 Lua 声明的 ID 不一致');
        }
      }
      if (!mounted) return;
      final id = manifest.id;
      if (ui != null &&
          id.startsWith('synap.ui.') &&
          !widget.controller.uiPlugins.any((plugin) => plugin.id == id)) {
        throw const FormatException('synap.ui. 是内置视图的保留命名空间');
      }
      final existing = ui != null
          ? widget.controller.uiPlugins.any((plugin) => plugin.id == id)
          : widget.controller.installedDataIds.contains(id);
      final confirmed = await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text(existing ? '更新插件？' : '导入插件？'),
          content: Text(
            '${manifest.name}\n${manifest.kind.label} · ${manifest.version}${existing ? '\n将更新同 ID 插件。' : ''}',
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: const Text('导入'),
            ),
          ],
        ),
      );
      if (confirmed != true) return;
      if (ui == null) {
        await widget.controller.installData(data!);
      } else {
        await widget.controller.installUi(ui);
      }
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('插件已导入')));
      }
    } catch (error) {
      _showError(error);
    } finally {
      if (mounted) setState(() => _importing = false);
    }
  }

  void _showError(Object error) {
    if (mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(error.toString())));
    }
  }

  Future<void> _share(String id, String source, BuildContext anchor) async {
    try {
      final box = anchor.findRenderObject()! as RenderBox;
      await SharePlus.instance.share(
        ShareParams(
          title: id,
          files: [
            XFile.fromData(
              utf8.encode(source),
              mimeType: 'application/octet-stream',
            ),
          ],
          fileNameOverrides: ['$id.synap'],
          sharePositionOrigin: box.localToGlobal(Offset.zero) & box.size,
        ),
      );
    } catch (error) {
      _showError(error);
    }
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: widget.controller,
    builder: (context, _) {
      final controller = widget.controller;
      final busy = _importing || controller.busy;
      final theme = Theme.of(context);
      Widget section(String title) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 24, 16, 12),
        child: Text(
          title,
          style: theme.textTheme.titleSmall?.copyWith(
            color: theme.colorScheme.primary,
          ),
        ),
      );
      Widget shareButton(String id, String source) => Builder(
        builder: (anchor) => IconButton(
          tooltip: '分享 $id',
          icon: const Icon(Icons.share_outlined),
          onPressed: busy ? null : () => _share(id, source, anchor),
        ),
      );
      Widget group(List<Widget> tiles) => Column(
        spacing: 2,
        children: [
          for (final (index, tile) in tiles.indexed)
            Material(
              color: theme.listTileTheme.tileColor,
              borderRadius: BorderRadius.vertical(
                top: Radius.circular(index == 0 ? 16 : 4),
                bottom: Radius.circular(index == tiles.length - 1 ? 16 : 4),
              ),
              clipBehavior: Clip.antiAlias,
              child: tile,
            ),
        ],
      );
      return Scaffold(
        appBar: AppBar(title: const Text('插件管理'), animateColor: true),
        floatingActionButton: FloatingActionButton.extended(
          onPressed: busy ? null : _import,
          icon: const Icon(Icons.file_download_outlined),
          label: const Text('导入插件'),
        ),
        body: SafeArea(
          top: false,
          child: Align(
            alignment: Alignment.topCenter,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 840),
              child: ListView(
                primary: false,
                padding: const EdgeInsets.fromLTRB(16, 0, 16, 112),
                children: [
                  if (busy) const LinearProgressIndicator(),
                  if (controller.recoveryMessage != null)
                    Padding(
                      padding: const EdgeInsets.all(16),
                      child: Text(controller.recoveryMessage!),
                    ),
                  section('UI 插件'),
                  group([
                    for (final plugin in controller.uiPlugins)
                      ListTile(
                        titleAlignment: ListTileTitleAlignment.center,
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: 16,
                        ),
                        tileColor: Colors.transparent,
                        leading: Icon(
                          pluginIcon(plugin.icon),
                          color: theme.colorScheme.primary,
                        ),
                        title: Text(
                          plugin.name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        subtitle: Text(
                          '${plugin.id}\n${plugin.version}',
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        isThreeLine: true,
                        trailing: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            shareButton(plugin.id, plugin.source),
                            Switch(
                              value: controller.isEnabled(plugin.id),
                              onChanged: busy
                                  ? null
                                  : (enabled) async {
                                      try {
                                        await controller.setEnabled(
                                          plugin,
                                          enabled,
                                        );
                                      } catch (error) {
                                        _showError(error);
                                      }
                                    },
                            ),
                          ],
                        ),
                      ),
                  ]),
                  section('数据库插件'),
                  group([
                    for (final plugin in controller.dataPlugins)
                      ListTile(
                        titleAlignment: ListTileTitleAlignment.center,
                        contentPadding: const EdgeInsetsDirectional.fromSTEB(
                          16,
                          0,
                          12,
                          0,
                        ),
                        tileColor: Colors.transparent,
                        leading: Icon(
                          Icons.storage_outlined,
                          color: theme.colorScheme.primary,
                        ),
                        title: Text(
                          plugin.name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        subtitle: Text(
                          '${plugin.id}\n${plugin.version}',
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        isThreeLine: true,
                        trailing: shareButton(plugin.id, plugin.source),
                      ),
                  ]),
                ],
              ),
            ),
          ),
        ),
      );
    },
  );
}
