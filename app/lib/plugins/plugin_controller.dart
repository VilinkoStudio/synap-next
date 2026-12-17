import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../backend/synap_backend.dart';
import 'database_plugin.dart';
import 'plugin_manifest.dart';
import 'ui_plugin.dart';

class PluginController extends ChangeNotifier {
  PluginController(this.backend, {SharedPreferencesAsync? preferences})
    : _preferences = preferences ?? SharedPreferencesAsync();

  final SynapBackend backend;
  final SharedPreferencesAsync _preferences;
  final Map<String, UiPlugin> _ui = {};
  final Map<String, DatabasePlugin> _data = {};
  final Map<String, PluginManifest> _databaseManifests = {};
  final Set<String> _disabled = {};
  Set<String> installedDataIds = {};
  String? recoveryMessage;
  bool busy = false;
  int revision = 0;
  List<UiPlugin> get uiPlugins => _ui.values.toList(growable: false);
  List<UiPlugin> get enabledUi => _ui.values
      .where((plugin) => !_disabled.contains(plugin.id))
      .toList(growable: false);
  List<DatabasePlugin> get dataPlugins => _data.values.toList(growable: false);
  bool isEnabled(String id) => !_disabled.contains(id);
  List<String> missingDependencies(UiPlugin plugin) => plugin.dependencies
      .where((id) => !installedDataIds.contains(id))
      .toList();

  Future<void> initialize() async {
    for (final file in ['todo.synap', 'notes.synap', 'calendar.synap']) {
      final plugin = UiPlugin.parse(
        await rootBundle.loadString('assets/plugins/$file'),
      );
      _ui[plugin.id] = plugin;
    }
    final snapshot = await _preferences.getString('plugins.v1');
    if (snapshot != null) {
      final document = jsonDecode(snapshot) as Map<String, dynamic>;
      _disabled.addAll((document['disabled'] as List).cast<String>());
      for (final entry
          in (document['database'] as Map<String, dynamic>? ?? {}).entries) {
        final manifest = PluginManifest.parse(
          entry.value as Map<String, dynamic>,
        );
        if (manifest.kind == PluginKind.database) {
          _databaseManifests[entry.key] = manifest;
        }
      }
      for (final source in (document['ui'] as List).cast<String>()) {
        try {
          final plugin = UiPlugin.parse(source);
          _ui[plugin.id] = plugin;
        } on FormatException catch (error) {
          recoveryMessage = '部分 UI 插件无法加载，${error.message}';
        }
      }
    }
    final catalog = await backend.request({'op': 'catalog'});
    installedDataIds = (catalog['plugins'] as List)
        .map((entry) => (entry as Map)['id'] as String)
        .toSet();
    // The installed definition is authoritative. Bundled sources seed a new vault.
    final bundled = DatabasePlugin.parse(
      await rootBundle.loadString('assets/plugins/notes-database.synap'),
    );
    final validated = await backend.request({
      'op': 'validate_data',
      'source': bundled.luaSource,
    });
    _databaseManifests.putIfAbsent(
      '${bundled.id}@${validated['revision']}',
      () => bundled.manifest,
    );
    if (!installedDataIds.contains('synap.notes')) {
      await installData(bundled);
    }
    await _loadDataSources();
    notifyListeners();
  }

  Future<void> _loadDataSources() async {
    final result = await backend.request({'op': 'data_sources'});
    final sources = (result['plugins'] as List).cast<Map<String, dynamic>>();
    _data
      ..clear()
      ..addEntries(
        sources.map(
          (entry) => MapEntry(
            entry['id'] as String,
            DatabasePlugin(
              manifest:
                  _databaseManifests['${entry['id']}@${entry['revision']}'] ??
                  PluginManifest(
                    id: entry['id'] as String,
                    name: entry['id'] as String,
                    version: '0.0.0',
                    kind: PluginKind.database,
                  ),
              luaSource: entry['source'] as String,
            ),
          ),
        ),
      );
  }

  Future<void> _persist({
    Map<String, UiPlugin>? ui,
    Set<String>? disabled,
    Map<String, PluginManifest>? database,
  }) => _preferences.setString(
    'plugins.v1',
    jsonEncode({
      'ui': (ui ?? _ui).values.map((plugin) => plugin.source).toList(),
      'disabled': (disabled ?? _disabled).toList(),
      'database': (database ?? _databaseManifests).map(
        (key, manifest) => MapEntry(key, manifest.toJson()),
      ),
    }),
  );

  Future<void> installUi(UiPlugin plugin) async {
    if (busy) throw const BackendException('正在处理插件，请稍后重试');
    busy = true;
    notifyListeners();
    try {
      final updated = {..._ui, plugin.id: plugin};
      await _persist(ui: updated);
      _ui
        ..clear()
        ..addAll(updated);
      revision++;
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  Future<void> installData(DatabasePlugin plugin) async {
    if (busy) throw const BackendException('正在处理插件，请稍后重试');
    busy = true;
    notifyListeners();
    try {
      final validated = await backend.request({
        'op': 'validate_data',
        'source': plugin.luaSource,
      });
      final id = validated['id'] as String;
      if (id != plugin.id) {
        throw const BackendException('插件清单 ID 与 Lua 声明的 ID 不一致');
      }
      if (id == 'std') throw const BackendException('标准库随应用发行');
      // Persist metadata before installation, keyed by the exact definition
      // revision. A failed install keeps selecting the previous manifest.
      final updated = {
        ..._databaseManifests,
        '$id@${validated['revision']}': plugin.manifest,
      };
      await _persist(database: updated);
      _databaseManifests
        ..clear()
        ..addAll(updated);
      await backend.request({
        'op': 'plugin',
        'source': plugin.luaSource,
        'install': true,
      });
      installedDataIds.add(id);
      await _loadDataSources();
      revision++;
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  Future<void> setEnabled(UiPlugin plugin, bool enabled) async {
    if (busy) return;
    busy = true;
    notifyListeners();
    try {
      final updated = {..._disabled};
      enabled ? updated.remove(plugin.id) : updated.add(plugin.id);
      await _persist(disabled: updated);
      _disabled
        ..clear()
        ..addAll(updated);
      revision++;
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  void dataChanged() {
    revision++;
    notifyListeners();
  }
}
