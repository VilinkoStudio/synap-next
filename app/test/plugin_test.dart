import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap/backend/synap_backend.dart';
import 'package:synap/plugins/database_plugin.dart';
import 'package:synap/plugins/plugin_controller.dart';
import 'package:synap/plugins/plugin_manifest.dart';
import 'package:synap/plugins/plugin_page.dart';
import 'package:synap/plugins/ui_plugin.dart';
import 'package:synap/screens/settings/plugin_settings_page.dart';
import 'package:synap/synap_app.dart';

class MemoryPreferences implements SharedPreferencesAsync {
  final values = <String, String>{};
  @override
  Future<String?> getString(String key) async => values[key];
  @override
  Future<void> setString(String key, String value) async {
    values[key] = value;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class FakeBackend implements SynapBackend {
  final calls = <Map<String, dynamic>>[];
  final records = <String, Map<String, dynamic>>{};
  final databaseSources = <String, String>{};
  bool failInstall = false;
  @override
  Future<void> close() async {}
  @override
  Future<Map<String, dynamic>> request(Map<String, dynamic> request) async {
    calls.add(request);
    switch (request['op']) {
      case 'validate_data':
        final source = request['source'] as String;
        return {
          'id': RegExp(r'plugin "([^"]+)"').firstMatch(source)!.group(1),
          'api': 1,
          'revision': source.hashCode.toString(),
        };
      case 'plugin':
        if (failInstall) throw const BackendException('模拟安装失败');
        final source = request['source'] as String;
        final id = RegExp(r'plugin "([^"]+)"').firstMatch(source)!.group(1)!;
        databaseSources[id] = source;
        return {'ok': true};
      case 'data_sources':
        return {
          'plugins': [
            for (final entry in databaseSources.entries)
              {
                'id': entry.key,
                'source': entry.value,
                'revision': entry.value.hashCode.toString(),
              },
          ],
        };
      case 'catalog':
        return {
          'plugins': [
            {'id': 'std'},
            for (final id in databaseSources.keys) {'id': id},
          ],
        };
      case 'read':
        final query = (request['queries'] as Map)['main'] as Map;
        final tasks = query['projection'] == 'synap.notes/tasks';
        final prefix = query['prefix'] as List;
        return {
          'results': {
            'main': {
              'rows': [
                for (final entry in records.entries)
                  if (entry.value.containsKey('done') == tasks &&
                      (prefix.isEmpty || entry.value['date'] == prefix.first))
                    {
                      'key': entry.key,
                      'value': {
                        r'id': {r'$ref': entry.key},
                        ...entry.value,
                      },
                    },
              ],
              'next': null,
            },
          },
        };
      case 'construct':
        final id = 'record-${records.length}';
        records[id] = {
          ...request['args'] as Map<String, dynamic>,
          if (request['schema'] == 'synap.notes/task@1') 'done': false,
        };
        return {'id': id};
      case 'get':
        final row = records[request['id']]!;
        return {
          'id': request['id'],
          'heads': 1,
          'deleted': false,
          'history': [],
          'traits': {
            'std/Titled@1': {'title': row['title']},
            if (row.containsKey('body')) 'std/HasText@1': {'body': row['body']},
            if (row.containsKey('date'))
              'synap.notes/Dated@1': {'date': row['date']},
            if (row.containsKey('done'))
              'std/Checkable@1': {'done': row['done']},
          },
        };
      case 'edit':
        for (final change in request['changes'] as List) {
          records[request['id']]!.addAll(
            (change as Map)['args'] as Map<String, dynamic>,
          );
        }
        return {'ok': true};
      default:
        throw StateError('Unexpected request $request');
    }
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('UI 协议拒绝缺少布局、任意样式和未知组件', () async {
    final source = await rootBundle.loadString('assets/plugins/notes.synap');
    final document = jsonDecode(source) as Map<String, dynamic>;
    expect(UiPlugin.parse(source).id, 'synap.ui.notes');
    final layouts = document['layouts'] as Map<String, dynamic>;
    layouts.remove('expanded');
    expect(() => UiPlugin.parse(jsonEncode(document)), throwsFormatException);
    layouts['expanded'] = {'type': 'text', 'text': 'test', 'fontSize': 42};
    expect(() => UiPlugin.parse(jsonEncode(document)), throwsFormatException);
    layouts['expanded'] = {'type': 'arbitraryHtml'};
    expect(() => UiPlugin.parse(jsonEncode(document)), throwsFormatException);
  });

  test('.synap 校验两类插件必填声明与数据库包的往返读取', () async {
    final source = await rootBundle.loadString(
      'assets/plugins/notes-database.synap',
    );
    final plugin = DatabasePlugin.parse(source);
    expect(plugin.manifest.kind, PluginKind.database);
    expect(plugin.name, '笔记与待办数据');
    expect(plugin.version, '1.0.0');
    expect(DatabasePlugin.parse(plugin.source).luaSource, plugin.luaSource);
    expect(DatabasePlugin.parse('\uFEFF$source').id, plugin.id);
    for (final asset in ['notes.synap', 'notes-database.synap']) {
      final document = jsonDecode(
        await rootBundle.loadString('assets/plugins/$asset'),
      ) as Map<String, dynamic>;
      for (final field in ['name', 'version', 'kind']) {
        final invalid = {...document}..remove(field);
        expect(() => PluginManifest.parse(invalid), throwsFormatException);
      }
      expect(
        () => PluginManifest.parse({...document, 'kind': 'other'}),
        throwsFormatException,
      );
    }
  });

  test('数据库包保存名称版本并拒绝 ID 不符，安装失败后恢复原清单', () async {
    final preferences = MemoryPreferences();
    final backend = FakeBackend();
    final controller = PluginController(backend, preferences: preferences);
    await controller.initialize();
    final original = controller.dataPlugins.single;
    final mismatched = DatabasePlugin(
      manifest: const PluginManifest(
        id: 'example.wrong',
        name: '错误声明',
        version: '1.0.0',
        kind: PluginKind.database,
      ),
      luaSource: original.luaSource,
    );
    await expectLater(
      controller.installData(mismatched),
      throwsA(isA<BackendException>()),
    );
    final updated = DatabasePlugin(
      manifest: const PluginManifest(
        id: 'synap.notes',
        name: '自定义笔记数据',
        version: '2.0.0',
        kind: PluginKind.database,
      ),
      luaSource: '${original.luaSource}\n-- 新修订',
    );
    backend.failInstall = true;
    await expectLater(
      controller.installData(updated),
      throwsA(isA<BackendException>()),
    );
    final afterFailure = PluginController(backend, preferences: preferences);
    await afterFailure.initialize();
    expect(afterFailure.dataPlugins.single.name, original.name);
    backend.failInstall = false;
    await afterFailure.installData(updated);
    final reloaded = PluginController(backend, preferences: preferences);
    await reloaded.initialize();
    expect(reloaded.dataPlugins.single.name, updated.name);
    expect(reloaded.dataPlugins.single.version, '2.0.0');
    final exported = DatabasePlugin.parse(reloaded.dataPlugins.single.source);
    expect(exported.luaSource, updated.luaSource);
    controller.dispose();
    afterFailure.dispose();
    reloaded.dispose();
  });

  test('UI 导入与停用在控制器重新加载后保留', () async {
    final preferences = MemoryPreferences();
    final backend = FakeBackend();
    final controller = PluginController(backend, preferences: preferences);
    await controller.initialize();
    final document =
        jsonDecode(controller.uiPlugins.first.source) as Map<String, dynamic>;
    document['id'] = 'example.todo';
    document['name'] = '我的待办';
    final plugin = UiPlugin.parse(jsonEncode(document));
    await controller.installUi(plugin);
    await controller.setEnabled(plugin, false);
    final reloaded = PluginController(backend, preferences: preferences);
    await reloaded.initialize();
    expect(
      reloaded.uiPlugins.map((plugin) => plugin.id),
      contains('example.todo'),
    );
    expect(reloaded.isEnabled('example.todo'), false);
    await reloaded.setEnabled(plugin, true);
    expect(
      reloaded.enabledUi.map((plugin) => plugin.id),
      contains('example.todo'),
    );
    controller.dispose();
    reloaded.dispose();
  });

  testWidgets('看板进入待办后可通过弹窗新增、勾选和编辑', (tester) async {
    final backend = FakeBackend();
    final controller = PluginController(
      backend,
      preferences: MemoryPreferences(),
    );
    await tester.runAsync(controller.initialize);
    await tester.pumpWidget(
      SynapApp(
        initialThemeMode: ThemeMode.light,
        saveThemeMode: (_) async {},
        loadPlugins: () async => controller,
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('To do'));
    await tester.pumpAndSettle();
    expect(find.byType(PluginPage), findsOneWidget);
    expect(find.byType(NavigationRail), findsNothing);
    await tester.tap(find.widgetWithText(FloatingActionButton, '新建'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '完成插件功能');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.text('完成插件功能'), findsOneWidget);
    await tester.tap(find.byType(Checkbox));
    await tester.pumpAndSettle();
    expect(tester.widget<Checkbox>(find.byType(Checkbox)).value, true);
    await tester.tap(find.text('完成插件功能'));
    await tester.pumpAndSettle();
    expect(find.text('编辑记录'), findsOneWidget);
    expect(
      tester.widget<EditableText>(find.byType(EditableText)).controller.text,
      '完成插件功能',
    );
    await tester.enterText(find.byType(TextField), '已编辑的待办');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.text('已编辑的待办'), findsOneWidget);
    expect(backend.calls.where((call) => call['op'] == 'edit').length, 2);
    await tester.pumpWidget(const SizedBox());
    controller.dispose();
  });

  testWidgets('日历宽窄布局可切换并按选中日期新建笔记', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(393, 852);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final backend = FakeBackend();
    final controller = PluginController(
      backend,
      preferences: MemoryPreferences(),
    );
    await tester.runAsync(controller.initialize);
    final plugin = controller.uiPlugins.firstWhere(
      (plugin) => plugin.icon == 'calendar',
    );
    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: GlobalMaterialLocalizations.delegates,
        supportedLocales: const [Locale('zh')],
        home: PluginPage(plugin: plugin, controller: controller),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byType(CalendarDatePicker), findsOneWidget);
    final selected = DateTime(2026, 12, 10);
    tester
        .widget<CalendarDatePicker>(find.byType(CalendarDatePicker))
        .onDateChanged(selected);
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FloatingActionButton, '新建'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), '日历笔记');
    await tester.enterText(find.byType(TextField).at(1), '这一天的记录');
    expect(find.text('2026-12-10'), findsOneWidget);
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.text('日历笔记'), findsOneWidget);
    tester.view.physicalSize = const Size(1024, 768);
    await tester.pumpAndSettle();
    expect(find.text('日历笔记'), findsOneWidget);
    expect(tester.takeException(), isNull);
    final calendar = tester.getRect(find.byType(CalendarDatePicker));
    final list = tester.getRect(find.byType(ListView));
    expect(list.left, greaterThan(calendar.right));
    tester.view.devicePixelRatio = 2.625;
    for (final size in [const Size(1920, 1200), const Size(1080, 2400)]) {
      tester.view.physicalSize = size;
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.text('日历笔记'), findsOneWidget);
    }
    await tester.pumpWidget(const SizedBox());
    controller.dispose();
  });

  testWidgets('插件管理在窄屏和宽屏保持分组形状并可停用插件', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(320, 852);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final controller = PluginController(
      FakeBackend(),
      preferences: MemoryPreferences(),
    );
    await tester.runAsync(controller.initialize);
    final document =
        jsonDecode(controller.uiPlugins.first.source) as Map<String, dynamic>;
    document['id'] = 'example.${List.filled(40, 'notes').join()}';
    document['name'] = '名称很长的自定义笔记视图，用于验证窄屏列表';
    final plugin = UiPlugin.parse(jsonEncode(document));
    await controller.installUi(plugin);
    await tester.pumpWidget(
      MaterialApp(home: PluginSettingsPage(controller: controller)),
    );
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    final firstTile = tester.widget<Material>(
      find
          .ancestor(of: find.text('To do'), matching: find.byType(Material))
          .first,
    );
    expect(
      firstTile.borderRadius,
      const BorderRadius.vertical(
        top: Radius.circular(16),
        bottom: Radius.circular(4),
      ),
    );
    await tester.tap(find.byType(Switch).first);
    await tester.pumpAndSettle();
    expect(controller.isEnabled('synap.ui.todo'), false);
    for (final width in [320.0, 1024.0]) {
      tester.view.physicalSize = Size(width, 852);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.text(plugin.name), findsOneWidget);
      for (final element in find.byType(ListTile).evaluate()) {
        final tile = element.widget as ListTile;
        final centerY = tester.getRect(find.byWidget(tile)).center.dy;
        final bounds = tester.getRect(find.byWidget(tile));
        expect(
          tester.getRect(find.byWidget(tile.leading!)).left - bounds.left,
          16,
        );
        expect(
          bounds.right - tester.getRect(find.byWidget(tile.trailing!)).right,
          tile.trailing is Row ? 16 : 12,
        );
        expect(
          tester.getRect(find.byWidget(tile.leading!)).center.dy,
          closeTo(centerY, 0.01),
        );
        expect(
          tester.getRect(find.byWidget(tile.trailing!)).center.dy,
          closeTo(centerY, 0.01),
        );
      }
    }
    await tester.pumpWidget(const SizedBox());
    controller.dispose();
  });

  test('Flutter FFI 通过真实 Rust 引擎保存并重开读取', () async {
    final directory = await Directory.systemTemp.createTemp(
      'synap-flutter-test-',
    );
    SynapBackend? backend;
    try {
      final path = '${directory.path}/volume';
      backend = await NativeSynapBackend.open(path);
      final preferences = MemoryPreferences();
      final controller = PluginController(backend, preferences: preferences);
      await controller.initialize();
      final bundled = controller.dataPlugins.single;
      await controller.installData(
        DatabasePlugin(
          manifest: const PluginManifest(
            id: 'synap.notes',
            name: '重启后保留的名称',
            version: '1.2.3',
            kind: PluginKind.database,
          ),
          luaSource: bundled.luaSource,
        ),
      );
      final created = await backend.request({
        'op': 'construct',
        'schema': 'synap.notes/note@1',
        'args': {'title': '跨语言保存', 'body': '重启后可读取', 'date': '2026-12-11'},
      });
      await backend.close();
      backend = await NativeSynapBackend.open(path);
      final reloaded = PluginController(backend, preferences: preferences);
      await reloaded.initialize();
      expect(reloaded.dataPlugins.single.name, '重启后保留的名称');
      expect(reloaded.dataPlugins.single.version, '1.2.3');
      final exported = DatabasePlugin.parse(reloaded.dataPlugins.single.source);
      final validation = await backend.request({
        'op': 'validate_data',
        'source': exported.luaSource,
      });
      expect(validation['id'], exported.id);
      final entity = await backend.request({'op': 'get', 'id': created['id']});
      expect((entity['traits'] as Map)['std/Titled@1'], {'title': '跨语言保存'});
      expect((entity['traits'] as Map)['std/HasText@1'], {'body': '重启后可读取'});
      controller.dispose();
      reloaded.dispose();
    } finally {
      await backend?.close();
      await directory.delete(recursive: true);
    }
  });
}
