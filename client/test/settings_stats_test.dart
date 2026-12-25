import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/connection_sheet.dart';
import 'package:synap_client/shell/settings_panes/stats_pane.dart';

class _StatsBackend extends Fake implements SynapBackend {
  Map<String, dynamic> statusJson = {
    'service': 'synap-node',
    'server_name': 'stats-vault',
    'uptime_ms': 125000,
    'root': 'abcdef1234567890',
    'custody': 'embedded',
    'volume_bytes': 3 * 1024 * 1024,
    'data_dir': '/secret/vault',
  };
  Map<String, dynamic> catalogJson = {
    'plugins': [
      {'id': 'std'},
    ],
    'schemas': [
      {'id': 'synap.workspace/note@1', 'entities': 3},
      {'id': 'std/context@1', 'entities': 2},
    ],
    'traits': [
      {'id': 'std/Titled@1'},
    ],
    'projections': [
      {'name': 'sys/timeline'},
    ],
    'views': [
      {'id': 'std/card@1'},
    ],
    'issues': const [],
  };
  Map<String, dynamic> probeJson = {
    'snapshot': 's1',
    'results': {
      'probe': {
        'rows': [
          {
            'key': 'k1',
            'value': {'title': '不该出现的正文', 'id': 'secret-id'},
          },
        ],
      },
    },
  };

  Object? statusError;
  Object? catalogError;
  Object? probeError;
  Completer<void>? readGate;
  int catalogCalls = 0;
  Map<String, dynamic>? lastQueries;

  @override
  Future<Map<String, dynamic>> status() async {
    final snapshot = Map<String, dynamic>.from(statusJson);
    final error = statusError;
    if (error != null) throw error;
    return snapshot;
  }

  @override
  Future<Map<String, dynamic>> catalog() async {
    catalogCalls++;
    final error = catalogError;
    if (error != null) throw error;
    return catalogJson;
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    lastQueries = queries;
    final snapshot = probeJson;
    final gate = readGate;
    if (gate != null) await gate.future;
    final error = probeError;
    if (error != null) throw error;
    return snapshot;
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      const Stream.empty();

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {'id': id};

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {}

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async => 'id';

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
  };

  @override
  Future<void> close() async {}
}

class _StatsSession extends LiveSessionController {
  _StatsSession(this.backendFake, {BackendMode mode = BackendMode.remoteHttp})
    : super(
        initialNodeUrl: 'http://stats.test',
        initialMode: mode,
        autoConnect: false,
      );

  final _StatsBackend backendFake;

  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) => backendFake;
}

Future<void> _pumpPane(
  WidgetTester tester,
  LiveSessionController session, {
  Size size = const Size(420, 900),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(
        body: SingleChildScrollView(
          child: SizedBox(
            width: size.width,
            child: StatsPane(session: session),
          ),
        ),
      ),
    ),
  );
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('打开时复用会话目录，展示完整计数且不泄露正文', (tester) async {
    final backend = _StatsBackend();
    final session = _StatsSession(backend);
    addTearDown(session.dispose);
    await session.connect();
    expect(session.error, isNull);
    expect(backend.catalogCalls, 1);

    await _pumpPane(tester, session);
    await tester.pump();
    await tester.pump();

    expect(backend.catalogCalls, 1);
    expect(find.text('stats-vault'), findsOneWidget);
    expect(find.text('5'), findsWidgets);
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('数据库大小'), findsOneWidget);
    expect(find.text('3 MiB'), findsOneWidget);
    expect(find.textContaining('不含备份'), findsOneWidget);
    expect(find.text('内置密钥'), findsOneWidget);
    expect(find.text('abcdef12'), findsOneWidget);
    expect(find.textContaining('客户端往返（含网络）'), findsOneWidget);
    expect(find.text('打开时未重测'), findsOneWidget);
    expect(
      find.textContaining(RegExp(r'^(?:<1|[0-9]+) ms$')),
      findsNWidgets(2),
    );
    expect(find.text('读到 1 行'), findsOneWidget);
    expect(find.text('不该出现的正文'), findsNothing);
    expect(find.text('/secret/vault'), findsNothing);
    expect(backend.lastQueries?['probe']['window']['limit'], 1);
    expect(backend.lastQueries?['probe']['projection'], 'sys/timeline');
  });

  testWidgets('entities 缺失时不显示 0 或部分和，失败后可重试', (tester) async {
    final backend = _StatsBackend()
      ..catalogJson = {
        'schemas': [
          {'id': 'synap.workspace/note@1', 'entities': 3},
          {'id': 'std/context@1'},
        ],
      };
    final session = _StatsSession(backend, mode: BackendMode.localFfi);
    addTearDown(session.dispose);
    await session.connect();
    backend.statusError = StateError('status down: /secret/vault');
    backend.probeError = StateError('timeline missing');

    await _pumpPane(tester, session, size: const Size(320, 900));
    await tester.pump();
    await tester.pump();

    expect(find.text('记录'), findsOneWidget);
    expect(find.text('暂无'), findsWidgets);
    expect(find.text('3'), findsNothing);
    expect(find.textContaining('状态读取失败'), findsOneWidget);
    expect(find.textContaining('/secret/vault'), findsNothing);
    expect(find.textContaining('时间线探测失败'), findsOneWidget);
    expect(find.textContaining('客户端往返（本地 FFI）'), findsOneWidget);
    expect(find.text('失败'), findsWidgets);
    expect(find.text('重试'), findsOneWidget);

    backend.statusError = null;
    backend.probeError = null;
    backend.catalogJson = {
      'schemas': [
        {'id': 'synap.workspace/note@1', 'entities': 4},
        {'id': 'std/context@1', 'entities': 1},
      ],
      'plugins': const [],
      'traits': const [],
      'projections': [
        {'name': 'sys/timeline'},
      ],
      'views': const [],
      'issues': const [],
    };
    await tester.tap(find.text('重试'));
    await tester.pump();
    await tester.pump();
    expect(find.text('5'), findsWidgets);
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('打开时未重测'), findsNothing);
    expect(
      find.textContaining(RegExp(r'^(?:<1|[0-9]+) ms$')),
      findsNWidgets(3),
    );
    await tester.pumpWidget(const SizedBox.shrink());
    await _pumpPane(tester, session);
    await tester.pumpAndSettle();
    expect(find.text('5'), findsWidgets);
    expect(backend.catalogCalls, 2);
  });

  testWidgets('刷新中禁用重复请求，切库后丢弃迟到结果', (tester) async {
    final backend = _StatsBackend();
    final session = _StatsSession(backend);
    addTearDown(session.dispose);
    await session.connect();

    await _pumpPane(tester, session);
    await tester.pump();
    await tester.pump();
    expect(find.text('stats-vault'), findsOneWidget);

    final first = Completer<void>();
    backend.readGate = first;
    await tester.tap(find.text('刷新统计'));
    await tester.pump();
    expect(find.text('正在读取…'), findsWidgets);
    await tester.tap(find.text('刷新统计'));
    await tester.pump();
    expect(backend.catalogCalls, 2);

    backend.readGate = null;
    backend.statusJson = {...backend.statusJson, 'server_name': 'next-vault'};
    backend.catalogJson = {
      ...backend.catalogJson,
      'schemas': [
        {'id': 'synap.workspace/note@1', 'entities': 9},
      ],
    };
    await session.connect();
    await tester.pump();
    await tester.pump();
    expect(find.text('next-vault'), findsOneWidget);
    expect(find.text('9'), findsWidgets);

    first.complete();
    await tester.pump();
    await tester.pump();
    expect(find.text('next-vault'), findsOneWidget);
    expect(find.text('stats-vault'), findsNothing);
    expect(find.text('9'), findsWidgets);
  });

  testWidgets('设置导航可打开库统计，窄屏分段也可进入', (tester) async {
    final backend = _StatsBackend();
    final session = _StatsSession(backend);
    addTearDown(session.dispose);
    await session.connect();

    Future<void> openSettings(Size size) async {
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1;
      await tester.pumpWidget(
        MaterialApp(
          theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
          home: Builder(
            builder: (context) => TextButton(
              onPressed: () => showWorkspaceSettingsDialog(
                context,
                styleController: StyleController(
                  initialStyle: PlatformStyle.material,
                ),
                bundledBackendAvailable: true,
                liveSession: session,
                aiController: AiController(),
              ),
              child: const Text('打开设置'),
            ),
          ),
        ),
      );
      await tester.tap(find.text('打开设置'));
      await tester.pumpAndSettle();
    }

    addTearDown(tester.view.resetPhysicalSize);

    await openSettings(const Size(900, 700));
    await tester.ensureVisible(find.text('库统计'));
    await tester.tap(find.text('库统计'));
    await tester.pump();
    await tester.pump();
    expect(find.text('刷新统计'), findsOneWidget);
    expect(find.textContaining('客户端往返（含网络）'), findsOneWidget);

    await tester.tap(find.byTooltip('关闭设置'));
    await tester.pumpAndSettle();

    await openSettings(const Size(420, 700));
    await tester.ensureVisible(find.text('统计'));
    await tester.tap(find.text('统计'));
    await tester.pump();
    await tester.pump();
    expect(find.text('刷新统计'), findsOneWidget);
    expect(find.text('数据库大小'), findsOneWidget);
    expect(find.text('3 MiB'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('旧节点缺大小字段或异常值显示未提供，刷新后显示远端大小', (tester) async {
    final backend = _StatsBackend()
      ..statusJson = {
        'service': 'synap-node',
        'server_name': 'legacy-vault',
        'uptime_ms': 1000,
        'root': 'abcdef1234567890',
        'custody': 'embedded',
        'data_dir': '/secret/vault',
      };
    final session = _StatsSession(backend);
    addTearDown(session.dispose);
    await session.connect();

    await _pumpPane(tester, session, size: const Size(320, 900));
    await tester.pump();
    await tester.pump();

    expect(find.text('legacy-vault'), findsOneWidget);
    expect(find.text('数据库大小'), findsOneWidget);
    expect(find.text('未提供'), findsOneWidget);
    expect(find.text('0 KiB'), findsNothing);
    expect(find.text('0 MiB'), findsNothing);
    expect(find.text('/secret/vault'), findsNothing);

    backend.statusJson = {...backend.statusJson, 'volume_bytes': '4096'};
    await tester.tap(find.text('刷新统计'));
    await tester.pump();
    await tester.pump();
    expect(find.text('未提供'), findsOneWidget);
    expect(find.text('4 KiB'), findsNothing);

    backend.statusJson = {...backend.statusJson, 'volume_bytes': -8};
    await tester.tap(find.text('刷新统计'));
    await tester.pump();
    await tester.pump();
    expect(find.text('未提供'), findsOneWidget);

    backend.statusJson = {...backend.statusJson, 'volume_bytes': 1536 * 1024};
    await tester.tap(find.text('刷新统计'));
    await tester.pump();
    await tester.pump();
    expect(find.text('1.5 MiB'), findsOneWidget);
    expect(find.text('未提供'), findsNothing);
    expect(find.text('/secret/vault'), findsNothing);
    expect(tester.takeException(), isNull);
  });
}
