import 'dart:async';

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/shell/app_shell.dart';
import 'package:synap_client/shell/mobile_workspace.dart';
import 'package:synap_client/store/range_store.dart';

/// 单轨冒烟：伪造会话 + 内存后端，验证桌面侧栏导航、实体详情、
/// 设置框分页与移动三标签。演示内容走真实投影行（`sys/timeline`），
/// 不再依赖任何内存演示模式。
const String _noteId = '01a263a0-0000-7000-8000-000000000001';
const String _noteRef = '01a263a0-0000-7000-8000-000000000099';

Map<String, dynamic> _timelineFrame() {
  final now = DateTime.now().millisecondsSinceEpoch;
  return {
    'type': 'snapshot',
    'results': {
      'main': {
        'rows': [
          {
            'key': 'k1',
            'value': {
              'id': {r'$ref': _noteId},
              'title': '演示随手记',
              'at_ms': now,
              'schema': 'synap.workspace/note@1',
            },
          },
          {
            'key': 'k2',
            'value': {
              'id': {r'$ref': 'ctx-demo'},
              'title': '演示情景',
              'at_ms': now,
              'schema': 'std/context@1',
            },
          },
        ],
        'next': null,
      },
    },
  };
}

class _FakeShellBackend extends SynapBackend {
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
      {'id': 'std/context@1'},
      {'id': 'synap.workspace/note@1'},
    ],
    'traits': const [],
    'projections': const [
      {'name': 'sys/timeline'},
      {'name': 'synap.workspace/attention'},
      {'name': 'synap.workspace/contexts'},
      {'name': 'mem/recent'},
    ],
  };

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'snapshot': 's1',
    'results': const {},
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final timeline = '$queries'.contains('sys/timeline');
    final frame = _timelineFrame();
    final rows = (frame['results'] as Map)['main']['rows'];
    // 常开流：首帧快照后不断开，避免 RangeStore 判为断连。
    final controller = StreamController<WatchFrame>();
    controller.add({
      'type': 'snapshot',
      'results': {
        'main': {'rows': timeline ? rows : [], 'next': null},
      },
    });
    return controller.stream;
  }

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
        'parent': {r'$ref': _noteRef},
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

/// 只把宿主真正依赖的会话面替换成夹具；投影窗口仍走真实 `RangeStore`。
class _FakeShellSession extends LiveSessionController {
  _FakeShellSession(this.fake)
    : super(
        initialNodeUrl: 'http://fake',
        initialMode: BackendMode.localFfi,
        autoConnect: false,
      ) {
    _store = RangeStore(backend: fake, projection: 'sys/timeline')..start();
  }

  final _FakeShellBackend fake;
  late final RangeStore _store;
  String? _entity;
  String _view = 'sys/timeline';

  static const _allPages = <WorkspacePage>[
    (
      id: 'sys/timeline',
      title: '时间线',
      projection: 'sys/timeline',
      viewId: null,
      window: null,
      tags: ['日常'],
      position: -40,
      listed: true,
    ),
    (
      id: 'synap.workspace/attention',
      title: '待处理',
      projection: 'synap.workspace/attention',
      viewId: null,
      window: null,
      tags: ['日常'],
      position: -20,
      listed: true,
    ),
    (
      id: 'sys/timeline.today',
      title: '今日',
      projection: 'sys/timeline',
      viewId: null,
      window: 'today',
      tags: ['日常'],
      position: -30,
      listed: true,
    ),
  ];
  final _listed = {for (final page in _allPages) page.id};

  @override
  SynapBackend get backend => fake;

  @override
  bool get connecting => false;

  @override
  String? get error => null;

  @override
  Map<String, dynamic>? get catalog => {
    'plugins': const [],
    'schemas': const [
      {'id': 'mem/note@1'},
      {'id': 'std/context@1'},
      {'id': 'synap.workspace/note@1'},
    ],
    'traits': const [],
    'projections': const [
      {'name': 'sys/timeline'},
      {'name': 'synap.workspace/attention'},
      {'name': 'synap.workspace/contexts'},
      {'name': 'mem/recent'},
    ],
  };

  @override
  List<String> get projections => [
    'sys/timeline',
    'synap.workspace/attention',
    'synap.workspace/contexts',
    'mem/recent',
  ];

  @override
  List<WorkspacePage> get pages => [
    for (final page in _allPages)
      if (_listed.contains(page.id)) page,
  ];

  @override
  List<WorkspacePage> get allPages => _allPages;

  @override
  WorkspacePage? pageById(String? id) =>
      pages.where((p) => p.id == id).firstOrNull;

  @override
  Future<void> setPageListed(String pageId, bool listed) async {
    fake.lastCallMethod = 'set_listed';
    if (listed) {
      _listed.add(pageId);
    } else {
      _listed.remove(pageId);
    }
    notifyListeners();
  }

  @override
  String? get activeView => _view;

  @override
  RangeStore? get store => _store;

  @override
  String get projectionLens => 'row';

  @override
  String? get currentEntityId => _entity;

  @override
  List<String> get entityStack => _entity == null ? const [] : [_entity!];

  @override
  void selectPage(String pageId) {
    if (pageById(pageId) == null) return;
    _view = pageId;
    _entity = null;
    notifyListeners();
  }

  @override
  void selectView(String viewId) => selectPage(viewId);

  @override
  void openEntity(String entityId) {
    _entity = entityId;
    notifyListeners();
  }

  @override
  void popToRoot() {
    _entity = null;
    notifyListeners();
  }

  @override
  void popToDepth(int depth) {
    _entity = null;
    notifyListeners();
  }

  @override
  void dispose() {
    _store.dispose();
    super.dispose();
  }
}

Future<void> _pumpShell(WidgetTester tester, _FakeShellSession session) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.linux, Brightness.light),
      builder: (context, child) => adw.AdwTheme(
        data: buildSynapAdwTheme(Brightness.light),
        child: fluent.FluentTheme(
          data: buildSynapFluentTheme(Brightness.light),
          child: child ?? const SizedBox.shrink(),
        ),
      ),
      home: SynapAppShell(
        liveSession: session,
        aiController: AiController(),
        styleController: StyleController(initialStyle: PlatformStyle.linux),
        bundledBackendAvailable: true,
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  setUp(() {
    PackageInfo.setMockInitialValues(
      appName: 'Synap',
      packageName: 'synap',
      version: '0.1.0',
      buildNumber: '1',
      buildSignature: '',
    );
  });

  testWidgets('桌面端侧栏按真实页面目录平铺，Lens 与平台规范渲染均不报错', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    for (final style in PlatformStyle.values) {
      final session = _FakeShellSession(_FakeShellBackend());
      addTearDown(session.dispose);
      await tester.pumpWidget(
        MaterialApp(
          theme: buildSynapThemeData(PlatformStyle.linux, Brightness.light),
          builder: (context, child) => adw.AdwTheme(
            data: buildSynapAdwTheme(Brightness.light),
            child: fluent.FluentTheme(
              data: buildSynapFluentTheme(Brightness.light),
              child: child ?? const SizedBox.shrink(),
            ),
          ),
          home: SynapAppShell(
            liveSession: session,
            aiController: AiController(),
            styleController: StyleController(initialStyle: style),
            bundledBackendAvailable: true,
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('时间线'), findsWidgets);
      expect(find.text('待处理'), findsWidgets);
      expect(find.text('日常'), findsWidgets);
    }
  });

  testWidgets('关闭页面 listed 后侧栏立即移除该页', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final session = _FakeShellSession(_FakeShellBackend());
    addTearDown(session.dispose);
    await _pumpShell(tester, session);

    expect(find.text('待处理'), findsWidgets);
    await session.setPageListed('synap.workspace/attention', false);
    await tester.pumpAndSettle();
    expect(session.fake.lastCallMethod, 'set_listed');
    expect(find.text('待处理'), findsNothing);
  });

  testWidgets('桌面端投影行点进详情、Trait 渲染与返回', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final session = _FakeShellSession(_FakeShellBackend());
    addTearDown(session.dispose);
    await _pumpShell(tester, session);

    // 真实投影行经默认卡框渲染。
    expect(find.text('演示随手记'), findsOneWidget);

    // 切到待处理页面再回来，目录选择生效。
    await tester.tap(find.text('待处理').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('时间线').first);
    await tester.pumpAndSettle();
    expect(find.text('演示随手记'), findsOneWidget);

    // 点进行详情：真实 Trait 渲染。
    await tester.tap(find.text('演示随手记'));
    await tester.pumpAndSettle();
    expect(find.text('零插件默认详情验证'), findsWidgets);
    expect(find.text('这是通过纯 Flutter 宿主默认卡框渲染的正文。'), findsOneWidget);

    // 面包屑返回。
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.text('演示随手记'), findsOneWidget);
  });

  testWidgets('桌面端设置框分页切换', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final session = _FakeShellSession(_FakeShellBackend());
    addTearDown(session.dispose);
    await _pumpShell(tester, session);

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

  testWidgets('iPhone 三标签与当天记录流', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final session = _FakeShellSession(_FakeShellBackend());
    addTearDown(session.dispose);
    await tester.pumpWidget(
      MaterialApp(
        theme: buildSynapThemeData(PlatformStyle.apple, Brightness.light),
        home: MobileWorkspace(
          session: session,
          ai: AiController(),
          apple: true,
          onSettings: () {},
          onAiSettings: () {},
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('今天'), findsWidgets);
    expect(find.text('演示随手记'), findsOneWidget);

    await tester.tap(find.text('情景').last);
    await tester.pumpAndSettle();
    expect(find.text('还没有情景'), findsOneWidget);

    await tester.tap(find.text('浏览').last);
    await tester.pumpAndSettle();
    expect(find.text('时间线'), findsWidgets);
  });

  testWidgets('无 UI 插件默认兜底详情页：真实 Trait 渲染、未知 Trait 展示与 Checkable 写回', (
    tester,
  ) async {
    final backend = _FakeShellBackend();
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
