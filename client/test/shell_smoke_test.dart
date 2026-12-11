import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/main.dart';
import 'package:synap_client/scene/live_host_views.dart';

void main() {
  setUp(() {
    PackageInfo.setMockInitialValues(appName: 'Synap', packageName: 'synap',
      version: '0.1.0', buildNumber: '1', buildSignature: '');
  });
  testWidgets('桌面端场景切换、Lens 切换与五端平台规范渲染均不报错', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    for (final style in PlatformStyle.values) {
      await tester.pumpWidget(
        SynapClientApp(
          nodeUrl: 'http://127.0.0.1:8790',
          initialStyle: style,
          initialBackendMode: BackendMode.demo,
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('首页概览'), findsWidgets);
    }

    await tester.tap(find.text('日本旅行').first);
    await tester.pumpAndSettle();
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);

    await tester.tap(find.text('时间线'));
    await tester.pumpAndSettle();
    expect(find.text('时间线成员流'), findsOneWidget);

    await tester.tap(find.text('咖啡冲煮').first);
    await tester.pumpAndSettle();
    expect(find.text('粉水比'), findsWidgets);

    await tester.tap(find.text('默认八槽卡框'));
    await tester.pumpAndSettle();
    expect(find.text('ratio'), findsWidgets);

    await tester.tap(find.byTooltip('上下文与检查面板'));
    await tester.pumpAndSettle();
    expect(find.text('上下文与检查'), findsOneWidget);

    // 打开多页设置框并验证外观 / 连接与库 / 关于与调试分页切换
    await tester.tap(find.text('设置').first);
    await tester.pumpAndSettle();
    expect(find.text('明暗模式'), findsOneWidget);

    await tester.tap(find.text('连接与库'));
    await tester.pumpAndSettle();
    expect(find.text('数据源模式'), findsOneWidget);

    await tester.tap(find.text('关于与调试'));
    await tester.pumpAndSettle();
    expect(find.text('协议检查器 (Lab)'), findsOneWidget);
  });

  testWidgets('iPhone 录入、切换标签和返回保留各自的浏览位置', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      const SynapClientApp(
        nodeUrl: 'http://127.0.0.1:8790',
        initialStyle: PlatformStyle.apple,
        initialBackendMode: BackendMode.demo,
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('今天'), findsWidgets);
    await tester.tap(find.byTooltip('记一条'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).last, '/todo 测试同步录入');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.text('测试同步录入'), findsOneWidget);

    await tester.tap(find.text('情景').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('日本旅行').first);
    await tester.pumpAndSettle();
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);
    await tester.tap(find.text('浏览').last);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(EditableText), '待办');
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(ListTile, '待办').first);
    await tester.pumpAndSettle();
    expect(find.text('测试同步录入'), findsOneWidget);
    await tester.tap(find.text('情景').last);
    await tester.pumpAndSettle();
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('当前录入情景'), findsOneWidget);
  });

  testWidgets('Android 导航从底栏切为平板侧栏时保留当前页面', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.android;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(390, 844);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      const SynapClientApp(
        nodeUrl: 'http://localhost',
        initialBackendMode: BackendMode.demo,
      ),
    );
    await tester.pumpAndSettle();
    final tabs = find.byType(NavigationBar);
    expect(
      find.descendant(of: tabs, matching: find.byType(NavigationDestination)),
      findsNWidgets(3),
    );
    await tester.tap(find.descendant(of: tabs, matching: find.text('情景')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('日本旅行').first);
    await tester.pumpAndSettle();
    tester.view.physicalSize = const Size(880, 860);
    await tester.pumpAndSettle();
    expect(find.byType(NavigationRail), findsOneWidget);
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('当前录入情景'), findsOneWidget);
  });

  testWidgets('Linux (Adwaitter) 页面导航与场景终端草稿审阅', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      const SynapClientApp(
        nodeUrl: 'http://127.0.0.1:8790',
        initialStyle: PlatformStyle.linux,
        initialBackendMode: BackendMode.demo,
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('日本旅行').first);
    await tester.pumpAndSettle();
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);
    expect(find.text('应用到场景'), findsOneWidget);

    await tester.tap(find.text('应用到场景'));
    await tester.pumpAndSettle();
    expect(find.text('镰仓江之电与伴手礼预算 ¥600'), findsOneWidget);

    await tester.tap(find.text('时间线'));
    await tester.pumpAndSettle();
    expect(find.text('时间线成员流'), findsOneWidget);

    await tester.tap(find.text('每周账单').first);
    await tester.pumpAndSettle();
    expect(find.text('本周累计支出'), findsOneWidget);

    await tester.tap(find.text('往返机票（上海 ⇄ 东京羽田）').first);
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('上下文与检查面板'));
    await tester.pumpAndSettle();
    expect(find.text('所属情景'), findsWidgets);
  });

  testWidgets('无 UI 插件默认兜底详情页：真实 Trait 渲染、未知 Trait 展示与 Checkable 写回', (
    tester,
  ) async {
    final backend = _FakeSynapBackend();
    String? openedRef;

    await tester.pumpWidget(
      MaterialApp(
        theme: buildSynapThemeData(PlatformStyle.linux, Brightness.dark),
        builder: (context, child) => adw.AdwTheme(
          data: buildSynapAdwTheme(Brightness.dark),
          child: fluent.FluentTheme(
            data: buildSynapFluentTheme(Brightness.dark),
            child: child ?? const SizedBox.shrink(),
          ),
        ),
        home: Scaffold(
          body: LiveEntityPageView(
            backend: backend,
            entityId: '01a263a0-0000-7000-8000-000000000001',
            onOpenEntity: (id) => openedRef = id,
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('零插件默认详情验证'), findsOneWidget);
    expect(find.text('这是通过纯 Flutter 宿主默认卡框渲染的正文。'), findsOneWidget);
    expect(find.text('custom/Experiment@1'), findsOneWidget);
    expect(find.text('42'), findsOneWidget);

    // 点击未知 Trait 里的 $ref 胶囊，确认能回调跳转
    await tester.tap(find.text('记录 01a263a0…'));
    await tester.pumpAndSettle();
    expect(openedRef, '01a263a0-0000-7000-8000-000000000099');

    // 点击勾选框，确认调用了 std/Checkable@1.set_done
    await tester.tap(find.byType(adw.AdwCheckbox));
    await tester.pumpAndSettle();
    expect(backend.lastCallMethod, 'set_done');
    expect(backend.done, isTrue);
  });
}

class _FakeSynapBackend extends SynapBackend {
  bool done = false;
  String? lastCallMethod;

  @override
  Future<Map<String, dynamic>> status() async => {
    'server_name': 'fake-local',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => {
    'plugins': const [],
    'schemas': const [
      {'id': 'mem/note@1'},
    ],
    'traits': const [],
    'projections': const [
      {'name': 'mem/recent'},
    ],
  };

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'snapshot': 's1',
    'results': const {},
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      const Stream<WatchFrame>.empty();

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {
    'id': id,
    'schema': 'mem/note@1',
    'heads': 1,
    'traits': {
      'std/Titled@1': {'title': '零插件默认详情验证'},
      'std/HasText@1': {'body': '这是通过纯 Flutter 宿主默认卡框渲染的正文。'},
      'std/Checkable@1': {'done': done},
      'std/Tagged@1': {
        'tags': ['宿主', '兜底'],
      },
      'custom/Experiment@1': {
        'latency_ms': 42,
        'parent': {r'$ref': '01a263a0-0000-7000-8000-000000000099'},
      },
    },
    'fields': {'kind': 'fact'},
    'history': const [],
  };

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    lastCallMethod = method;
    if (trait == 'std/Checkable@1' && method == 'set_done') {
      done = args['done'] == true;
    }
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async =>
      '01a263a0-0000-7000-8000-000000000002';

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
    'revision': 'fake',
    'render': const <String, dynamic>{},
  };

  @override
  Future<void> close() async {}
}
