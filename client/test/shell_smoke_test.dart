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

/// 单轨冒烟：伪造会话 + 内存后端，验证桌面侧栏导航、实体详情、
/// 设置框分页与移动页面目录。演示内容走真实投影行（`sys/timeline`），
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
  final _watchers =
      <
        ({
          String key,
          String projection,
          StreamController<WatchFrame> controller,
        })
      >[];
  final _pages = <Map<String, dynamic>>[
    {
      'id': 'page-recent',
      'title': '时间线',
      'projection': 'sys/timeline',
      'position': -40,
      'listed': true,
    },
    {
      'id': 'today',
      'title': '今日',
      'projection': 'sys/timeline',
      'window': 'today',
      'position': -30,
      'listed': true,
    },
    {
      'id': 'page-attention',
      'title': '待处理',
      'projection': 'synap.workspace/attention',
      'position': -20,
      'listed': true,
    },
  ];

  List<Map<String, dynamic>> get _ordered {
    final copy = [for (final page in _pages) page];
    copy.sort((a, b) => (a['position'] as int).compareTo(b['position'] as int));
    return copy;
  }

  ({String key, String? projection}) _query(Map<String, dynamic> queries) {
    for (final entry in queries.entries) {
      final value = entry.value;
      if (value is Map && value['projection'] is String) {
        return (key: entry.key, projection: value['projection'] as String);
      }
    }
    return (key: 'main', projection: null);
  }

  List<Map<String, dynamic>> _rows(String? projection) {
    if (projection == workspacePages || projection == workspaceAllPages) {
      return [
        for (final page in _ordered)
          if (projection == workspaceAllPages || page['listed'] != false)
            {
              'key': page['id'],
              'value': {
                ...page,
                'id': {r'$ref': page['id']},
              },
            },
      ];
    }
    if (projection == 'sys/timeline') {
      final rows = (_timelineFrame()['results'] as Map)['main']['rows'] as List;
      return [for (final row in rows) Map<String, dynamic>.from(row as Map)];
    }
    return const [];
  }

  Map<String, dynamic> _frame(String key, String? projection) => {
    'type': 'snapshot',
    'results': {
      key: {'rows': _rows(projection), 'next': null},
    },
  };

  void _publish(String projection) {
    for (final watch in [..._watchers]) {
      if (watch.projection != projection || watch.controller.isClosed) continue;
      watch.controller.add(_frame(watch.key, projection));
    }
  }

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
      {'name': 'synap.workspace/pages'},
      {'name': 'synap.workspace/all_pages'},
      {'name': 'synap.workspace/attention'},
      {'name': 'mem/recent'},
    ],
  };

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    final query = _query(queries);
    final frame = _frame(query.key, query.projection);
    return {'snapshot': 's1', 'results': frame['results']};
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final query = _query(queries);
    final controller = StreamController<WatchFrame>();
    final watch = (
      key: query.key,
      projection: query.projection ?? '',
      controller: controller,
    );
    _watchers.add(watch);
    controller.onCancel = () async {
      _watchers.remove(watch);
    };
    controller.add(_frame(query.key, query.projection));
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
    if (method == 'set_listed' || method == 'set_position') {
      final page = _pages.where((item) => item['id'] == id).firstOrNull;
      if (page != null) {
        if (method == 'set_listed') page['listed'] = args['listed'] == true;
        if (method == 'set_position' && args['position'] is int) {
          page['position'] = args['position'];
        }
        _publish(workspacePages);
        _publish(workspaceAllPages);
      }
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

class _FakeShellSession extends LiveSessionController {
  _FakeShellSession(this.fake)
    : super(
        initialNodeUrl: 'http://fake',
        initialMode: BackendMode.localFfi,
        autoConnect: true,
      );

  final _FakeShellBackend fake;

  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) => fake;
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

  testWidgets('桌面端侧栏按真实页面目录分组，Lens 与平台规范渲染均不报错', (tester) async {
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
      expect(find.text('今日'), findsWidgets);
      expect(find.text('待处理'), findsWidgets);
      expect(find.text('视图'), findsOneWidget);
      expect(find.text('日常'), findsNothing);
      expect(find.byTooltip('添加到侧栏'), findsNothing);
      expect(find.text('新建情景'), findsOneWidget);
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
    await session.workspace.setPageListed('page-attention', false);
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

    expect(find.byTooltip('将当前资料添加到侧栏'), findsNothing);

    // 点进行详情：真实 Trait 渲染，详情和目录都能固定这条记录。
    await tester.tap(find.text('演示随手记'));
    await tester.pumpAndSettle();
    expect(find.text('零插件默认详情验证'), findsWidgets);
    expect(find.text('这是通过纯 Flutter 宿主默认卡框渲染的正文。'), findsOneWidget);
    expect(find.byTooltip('将当前资料添加到侧栏'), findsWidgets);

    // 面包屑返回。
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.text('演示随手记'), findsOneWidget);
  });

  testWidgets('桌面快速切换使用本机工作区，连接指向所选节点', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final session = _FakeShellSession(_FakeShellBackend());
    addTearDown(session.dispose);
    await _pumpShell(tester, session);
    await session.switchMode(
      BackendMode.remoteHttp,
      nodeUrl: 'https://a.example',
      workspaceName: '读书笔记',
    );
    await session.switchMode(
      BackendMode.remoteHttp,
      nodeUrl: 'https://b.example',
      workspaceName: '另一个库',
    );
    await tester.pumpAndSettle();
    expect(find.text('另一个库'), findsOneWidget);
    await tester.tap(find.byTooltip('切换工作区'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('读书笔记'));
    await tester.pumpAndSettle();
    expect(session.nodeUrl, 'https://a.example');
    expect(session.currentWorkspace.location, session.nodeUrl);
    expect(find.text('读书笔记'), findsOneWidget);
    expect(find.text('另一个库'), findsNothing);
    expect(find.text('同步与设备'), findsNothing);
    expect(find.byTooltip(RegExp(r'^同步与设备')), findsNothing);
    await tester.tap(find.text('设置').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('同步'));
    await tester.pumpAndSettle();
    expect(find.text('这份资料库在远端节点上'), findsOneWidget);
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

    await tester.tap(find.text('工作区'));
    await tester.pumpAndSettle();
    expect(find.text('添加远端节点'), findsOneWidget);

    await tester.tap(find.text('关于与调试'));
    await tester.pumpAndSettle();
    expect(find.text('协议检查器 (Lab)'), findsOneWidget);

    expect(find.text('侧栏'), findsNothing);
    await tester.tap(find.byTooltip('关闭设置'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('切换工作区'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('管理工作区'));
    await tester.pumpAndSettle();
    expect(find.text('添加远端节点'), findsOneWidget);
  });

  testWidgets('全部页面隐藏后仍能打开隐藏页并进入设置', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final session = _FakeShellSession(_FakeShellBackend());
    addTearDown(session.dispose);
    await _pumpShell(tester, session);

    for (final id in ['page-recent', 'today', 'page-attention']) {
      await session.workspace.setPageListed(id, false);
    }
    await tester.pumpAndSettle();
    expect(find.textContaining('侧栏里的页面都已隐藏'), findsOneWidget);
    expect(find.text('添加视图'), findsOneWidget);
    expect(find.text('新建情景'), findsOneWidget);
    expect(find.text('设置'), findsWidgets);
    expect(find.text('待处理'), findsNothing);

    await tester.tap(find.text('显示隐藏页面'));
    await tester.pumpAndSettle();
    expect(find.text('待处理'), findsWidgets);
    await tester.tap(find.text('待处理').first);
    await tester.pumpAndSettle();
    expect(find.text('演示随手记'), findsNothing);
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
