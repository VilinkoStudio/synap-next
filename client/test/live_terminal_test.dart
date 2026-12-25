import 'dart:async';
import 'dart:convert';

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/shell/live_terminal.dart';

import 'support/writing_host_fixture.dart';

class _Backend extends Fake
    with WritingHostFixture
    implements SynapBackend, DraftWrites {
  _Backend({this.staged = false});
  final bool staged;
  bool legacy = false;
  final schemas = <String>[];
  Completer<void>? receipt;
  StateError? failure;
  final reads = <String>[];
  final writes = <Map<String, dynamic>>[];
  final captures = <(String, Map<String, dynamic>, String)>[];
  final updates = StreamController<WatchFrame>.broadcast();
  Map<String, dynamic> get metadata => {
    'projections': [
      {'name': workspacePages},
      {'name': workspaceAllPages},
      {'name': workspaceContexts},
      {'name': 'coffee/recent'},
    ],
    'schemas': [
      {'id': 'synap.workspace/note@1'},
      if (!legacy) {'id': 'std/record@1'},
    ],
    'views': [
      if (staged)
        {
          'id': 'coffee/card@1',
          'revision': 'v1',
          'slot': 'root',
          'match': {'projection': 'coffee/recent'},
          'density': ['card'],
          'label': '冲煮卡片',
        },
    ],
  };

  @override
  Future<Map<String, dynamic>> catalog() async => metadata;
  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'type': 'snapshot',
    'snapshot': 's1',
    'results': {
      for (final key in queries.keys)
        key: {
          'rows': [
            if ((queries[key] as Map?)?['projection'] == workspaceContexts) ...[
              {
                'value': {
                  'id': {r'$ref': 'space'},
                  'title': '春季项目',
                },
              },
              {
                'value': {
                  'id': {r'$ref': 'trip'},
                  'title': '出差',
                },
              },
            ],
            if (staged && key == 'pages')
              {
                'value': {
                  'id': {r'$ref': 'page'},
                  'title': '咖啡记录',
                  'projection': 'coffee/recent',
                },
              },
            if (staged && key == 'main')
              {
                'key': 'row1',
                'value': {
                  'id': {r'$ref': 'sample'},
                  'title': '样本咖啡',
                },
              },
          ],
        },
    },
  };
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield await read(queries);
    yield* updates.stream;
  }

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    reads.add(id);
    return {
      'id': id,
      'revision': 'v1',
      'render': {
        r'$node': 'button',
        'label': '打开冲煮样本',
        'on_tap': {r'$node': 'open', 'ref': 'sample'},
      },
    };
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    reads.add(id);
    return {
      'id': id,
      'schema': 'coffee/brew@1',
      'heads': 1,
      'traits': {
        'std/Titled@1': {'title': '草稿实体'},
      },
    };
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {
    'id': id,
    'construct': {
      'args': {'title': 'text'},
    },
  };
  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};
  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    schemas.add(schema);
    if (failure case final error?) throw error;
    writes.add(args);
    await receipt?.future;
    return 'new-note';
  }

  @override
  Future<String> captureInContext(
    String schema,
    Map<String, dynamic> args,
    String contextId,
  ) async {
    final id = await createEntity(schema, args);
    captures.add((schema, args, contextId));
    return id;
  }

  @override
  Future<Map<String, dynamic>> captureDraft(
    String action, [
    String? id,
  ]) async => {'id': 'draft'};
  @override
  Future<Map<String, dynamic>> applyReviewedDraft(
    String draft,
    String root,
  ) async => {'applied': true};
  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {}

  @override
  Future<void> close() => updates.close();
}

class _Workspace extends WorkspaceController {
  @override
  bool isBoundTo(SynapBackend backend) => true;
}

class _FakeViewport extends WorkspaceViewport {
  _FakeViewport(this.session, super.workspace);

  final _Session session;
  final _bindings = Expando<Object>();
  String scene = 'today';
  String title = 'today';
  String? entityId;
  String? drill;
  String? capture;
  String? viewId;
  Completer<String?>? captureWait;
  bool holdCapture = false;

  @override
  Object get binding => _bindings[session.backend] ??= Object();

  @override
  WorkspacePage get currentPage => entityId == null
      ? WorkspacePage(
          id: scene,
          title: title,
          projection: 'sys/timeline',
          viewId: viewId,
        )
      : WorkspacePage(
          id: scene,
          title: title,
          entityId: entityId,
          viewId: viewId,
        );

  @override
  String? get currentEntityId => drill ?? super.currentEntityId;

  @override
  Future<String?> resolveCaptureContext() async {
    if (holdCapture && captureWait != null) return captureWait!.future;
    if (drill != null) return null;
    return capture;
  }

  @override
  void openEntity(String entityId) {
    drill = entityId;
    super.openEntity(entityId);
  }

  void show({
    required String id,
    String? title,
    String? entityId,
    String? drill,
    String? capture,
    String? viewId,
  }) {
    scene = id;
    this.title = title ?? id;
    this.entityId = entityId;
    this.drill = drill;
    this.capture = capture;
    this.viewId = viewId;
    // Origin snapshots revision; away-and-back must invalidate in-flight work.
    super.openEntity('_nav');
    super.popToRoot();
    if (drill != null) super.openEntity(drill);
    notifyListeners();
  }
}

class _Session extends LiveSessionController {
  _Session()
    : super(
        initialNodeUrl: '',
        autoConnect: false,
        initialMode: BackendMode.remoteHttp,
      );
  final main = _Backend();
  _Backend? vault;
  late final _Workspace _workspace = _Workspace()..addListener(notifyListeners);
  late final _FakeViewport nav = _FakeViewport(this, _workspace)
    ..addListener(notifyListeners);

  @override
  _Workspace get workspace => _workspace;
  int refreshes = 0;
  @override
  SynapBackend get backend => vault ?? main;
  @override
  Map<String, dynamic> get catalog => (vault ?? main).metadata;
  @override
  List<String> get projections => [
    for (final row in catalog['projections'] as List? ?? const [])
      if (row is Map && row['name'] is String) row['name'] as String,
  ];
  @override
  Future<void> refreshCatalog() async {
    refreshes++;
  }
}

class _TestAi extends AiController {
  final recorded = <(String, String?, String)>[];
  final actions = <(String, String, String?)>[];
  bool configured = true;
  final opened = <String>[];
  @override
  bool get isConfigured => configured;

  @override
  Future<void> enqueue({
    required String sceneId,
    String? sceneTitle,
    required String text,
    String? intentHint,
  }) async {
    recorded.add((sceneId, intentHint, text));
  }

  @override
  Future<String> draftAction({
    required String itemId,
    required String action,
    String? followUp,
  }) async {
    actions.add((itemId, action, followUp));
    if (action == 'preview') {
      return jsonEncode({
        'entities': {
          'created': 2,
          'changed': 0,
          'deleted': 0,
          'sample': [
            {
              'id': 'sample',
              'after': {'title': '样本咖啡'},
            },
          ],
        },
        'definitions': [
          {'key': 'view coffee/card@1'},
        ],
      });
    }
    return '{}';
  }

  @override
  Future<SynapBackend> openDraft(String id) async {
    opened.add(id);
    return _Backend(staged: true);
  }

  void emit(List<Map<String, dynamic>> entries) =>
      applySnapshot({'entries': entries});
}

Map<String, dynamic> item(
  String id,
  String status, {
  String scene = 'today',
  String? text,
  List<Map<String, dynamic>> steps = const [],
}) => {
  'id': id,
  'status': status,
  'scene_id': scene,
  'text': text ?? id,
  'steps': steps,
};

Future<void> _pickDestination(WidgetTester tester, String label) async {
  await tester.tap(find.byTooltip('记入情景'));
  await tester.pumpAndSettle();
  await tester.tap(find.widgetWithText(ListTile, label));
  await tester.pumpAndSettle();
}

Future<void> _mount(
  WidgetTester tester,
  _TestAi ai,
  _Session session, {
  String scene = 'today',
  Widget? stage,
  PlatformStyle style = PlatformStyle.apple,
}) async {
  session.nav.show(id: scene, title: scene);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(style, Brightness.light),
      builder: (_, child) => adw.AdwTheme(
        data: buildSynapAdwTheme(Brightness.light),
        child: child!,
      ),
      home: Scaffold(
        body: LiveSceneTerminal(
          ai: ai,
          session: session,
          viewport: session.nav,
          stage: stage ?? const SizedBox.expand(),
          onSettings: () {},
        ),
      ),
    ),
  );
}

void main() {
  late _Session session;
  late _TestAi ai;
  setUp(() {
    session = _Session();
    ai = _TestAi();
  });
  tearDown(() {
    ai.dispose();
    session.nav.dispose();
    session.dispose();
  });

  testWidgets('窄屏一次性提问，取消命令保留原文，下一条恢复记下', (tester) async {
    tester.view.physicalSize = const Size(340, 640);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await _mount(tester, ai, session);
    final field = find.byType(TextField);
    await tester.enterText(field, '怎么冲咖啡？');
    await tester.tap(find.text('交给 AI'));
    await tester.pump();
    expect(ai.recorded, isEmpty);
    await tester.tap(find.byTooltip('取消命令'));
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '怎么冲咖啡？');
    await tester.tap(find.text('交给 AI'));
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(ai.recorded, [('today', null, '怎么冲咖啡？')]);
    expect(session.main.writes, isEmpty);
    await tester.enterText(field, '  豆子 15g\n水 240g\n');
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(session.main.writes.single, {'body': '  豆子 15g\n水 240g\n'});
    expect(ai.recorded, hasLength(1));
    expect(find.textContaining('已记入'), findsOneWidget);
    await tester.tap(find.text('打开'));
    await tester.pump();
    expect(session.nav.currentEntityId, 'new-note');
  });

  testWidgets('未配置 AI 直接保存；失败保留输入，不会以旧格式重写', (tester) async {
    ai.configured = false;
    session.main.failure = StateError('连接中断');
    await _mount(tester, ai, session);
    final field = find.byType(TextField);
    await tester.enterText(field, '雨后散步');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.schemas, ['std/record@1']);
    expect(tester.widget<TextField>(field).controller!.text, '雨后散步');
    expect(find.textContaining('连接中断'), findsOneWidget);
    session.main.failure = null;
    await tester.tap(find.text('记下'));
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, isEmpty);
    expect(find.textContaining('已记入'), findsOneWidget);
    expect(ai.recorded, isEmpty);
  });

  testWidgets('旧库只提供笔记时保留全文，缺省标题取第一行', (tester) async {
    session.main.legacy = true;
    await _mount(tester, ai, session);
    await tester.enterText(find.byType(TextField), '备忘\n试用旧节点');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.schemas.single, 'synap.workspace/note@1');
    expect(session.main.writes.single, {'title': '备忘', 'text': '备忘\n试用旧节点'});
    expect(ai.recorded, isEmpty);
  });

  testWidgets('Enter 记下、Shift+Enter 替换选区为换行、IME 确认候选词。打字不重建画布', (tester) async {
    var builds = 0;
    await _mount(
      tester,
      ai,
      session,
      stage: Builder(
        builder: (_) {
          builds++;
          return const SizedBox.expand();
        },
      ),
    );
    final field = find.byType(TextField);
    final controller = tester.widget<TextField>(field).controller!;
    await tester.enterText(field, '买咖啡');
    controller.value = const TextEditingValue(
      text: '买咖啡',
      selection: TextSelection.collapsed(offset: 3),
      composing: TextRange(start: 1, end: 3),
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(ai.recorded, isEmpty);
    expect(controller.text, '买咖啡');
    controller.value = const TextEditingValue(
      text: '买咖啡',
      selection: TextSelection(baseOffset: 1, extentOffset: 3),
    );
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(controller.text, '买\n');
    expect(ai.recorded, isEmpty);
    await tester.enterText(field, '买\n咖啡');
    expect(builds, 1);
    for (final modifier in [
      LogicalKeyboardKey.controlLeft,
      LogicalKeyboardKey.altLeft,
    ]) {
      await tester.sendKeyDownEvent(modifier);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(modifier);
    }
    expect(ai.recorded, isEmpty);
    expect(session.main.writes, isEmpty);
    session.main.receipt = Completer<void>();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.enterText(field, '明天买票');
    session.main.receipt!.complete();
    await tester.pump();
    expect(ai.recorded, isEmpty);
    expect(session.main.schemas, ['std/record@1']);
    expect(session.main.writes, [
      {'body': '买\n咖啡'},
    ]);
    expect(controller.text, '明天买票');
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('带参数的命令前缀不触发 AI，完整 /ai 才请求判断', (tester) async {
    await _mount(tester, ai, session);
    final field = find.byType(TextField);
    await tester.enterText(field, '/a private');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.writes.single, {'body': '/a private'});
    expect(ai.recorded, isEmpty);
    await tester.enterText(field, '/ai 安排行程');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(ai.recorded, [('today', null, '安排行程')]);
    expect(session.main.writes, hasLength(1));
  });

  testWidgets('/ 命令键盘补全，显式模式直发，/new 带关键词进入预填表单', (tester) async {
    await _mount(tester, ai, session);
    final field = find.byType(TextField);
    await tester.enterText(field, '/');
    await tester.pump();
    for (final c in ['/new', '/ask', '/create', '/migrate', '/ingest']) {
      expect(find.text(c), findsOneWidget);
    }
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '/ask ');
    expect(find.text('/ask'), findsOneWidget);
    await tester.enterText(field, '/c');
    await tester.pump();
    await tester.tap(find.text('创建工具或视图'));
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '/create ');
    for (final (mode, hint) in [
      ('ask', 'answer'),
      ('create', 'create'),
      ('migrate', 'migrate'),
      ('ingest', 'ingest'),
    ]) {
      await tester.enterText(field, '/$mode 买咖啡');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(ai.recorded.last, ('today', hint, '买咖啡'));
    }
    session.main.legacy = true;
    await tester.enterText(field, '/new 买咖啡');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('新建记录'), findsOneWidget);
    expect(find.widgetWithText(TextField, '买咖啡'), findsOneWidget);
    await tester.tap(find.text('创建').last);
    await tester.pumpAndSettle();
    expect(session.main.writes, [
      {'title': '买咖啡'},
    ]);
    expect(ai.recorded, hasLength(4));
  });

  testWidgets('跨场景状态胶囊实时追踪步骤、失败和审阅，完成提示三秒后收起', (tester) async {
    const turn = {'kind': 'turn', 'title': '第 2 轮思考', 'at_ms': 1000};
    const call = {
      'kind': 'tool_call',
      'title': '调用工具 draft',
      'detail': '读取变更集',
      'at_ms': 2500,
    };
    final failed = {
      ...item('上次整理', 'failed', scene: 'archive'),
      'error': '模型离线',
    };
    final review = {
      ...item('整理旧书', 'awaiting_review', scene: 'library'),
      'draft_id': 'draft1',
    };
    Map<String, dynamic> running(List<Map<String, dynamic>> steps) =>
        item('记咖啡', 'processing', scene: 'detail', steps: steps);
    ai.emit([
      running([turn]),
      failed,
      review,
    ]);
    await _mount(tester, ai, session, scene: 'detail');
    await _mount(tester, ai, session, scene: 'today');
    expect(find.text('第 2 轮思考'), findsOneWidget);
    ai.emit([
      running([turn, call]),
      failed,
      review,
    ]);
    await tester.pump();
    await tester.tap(find.text('第 2 轮思考 · 调用工具 draft'));
    await tester.pump();
    expect(find.text('读取变更集'), findsOneWidget);
    expect(find.text('+1.5 秒'), findsOneWidget);
    await tester.tap(find.byTooltip('全部后台任务（3）'));
    await tester.pump();
    expect(find.text('上次整理'), findsOneWidget);
    expect(find.text('整理旧书'), findsOneWidget);
    await tester.tap(find.text('上次整理'));
    await tester.pump();
    expect(find.text('模型离线'), findsOneWidget);
    await tester.tap(find.text('重新整理'));
    expect(ai.actions.last, ('上次整理', 'retry', null));
    ai.emit([
      {
        ...item('记咖啡', 'applied', scene: 'detail'),
        'outputs': ['receipt'],
      },
      failed,
      review,
    ]);
    await tester.pump();
    expect(find.text('打开记录'), findsOneWidget);
    await tester.pump(const Duration(seconds: 3));
    expect(find.text('打开记录'), findsNothing);
  });

  testWidgets('新回答展开，可收起和关闭。历史可重新追问，Esc 优先关闭补全、追问和面板', (tester) async {
    final old = {...item('old', 'answered', text: '旧问题'), 'summary': '旧答案'};
    final question = item('q', 'processing', text: '这周花了多少？');
    final answer = {
      ...question,
      'status': 'answered',
      'summary': '共 35 元。',
      'sources': {'receipt': '午饭账单'},
    };
    ai.emit([old, question]);
    await _mount(tester, ai, session);
    ai.emit([old, answer]);
    await tester.pump();
    expect(find.text('午饭账单'), findsOneWidget);
    expect(find.text('旧问题'), findsNothing);
    await tester.tap(find.byTooltip('收起'));
    await tester.pump();
    expect(find.text('午饭账单'), findsNothing);
    await tester.tap(find.byTooltip('展开'));
    await tester.pump();
    await tester.tap(find.byTooltip('关闭回答'));
    await tester.pump();
    ai.emit([old, answer]);
    await tester.pump(const Duration(seconds: 3));
    expect(find.text('这周花了多少？'), findsNothing);
    await tester.tap(find.byTooltip('AI 对话记录'));
    await tester.pump();
    await tester.tap(find.text('这周花了多少？'));
    await tester.pump();
    await tester.tap(find.text('追问'));
    await tester.pump();
    final field = find.byType(TextField);
    await tester.enterText(field, '/');
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(find.text('/new'), findsNothing);
    expect(find.text('追问中'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(find.text('追问中'), findsNothing);
    expect(find.text('追问'), findsOneWidget);
    await tester.enterText(field, '');
    await tester.tap(find.text('追问'));
    await tester.pump();
    await tester.enterText(field, '昨天呢？');
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(ai.actions, [('q', 'follow_up', '昨天呢？')]);
    expect(find.text('追问中'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(find.text('追问'), findsNothing);
  });

  testWidgets('草稿按 row/card 匹配声明式视图，从实体返回同一预览，修正接收同状态的新步骤', (tester) async {
    final review = {
      ...item('工具草稿', 'awaiting_review'),
      'profile': 'create',
      'draft_id': 'draft1',
    };
    ai.emit([review]);
    await _mount(tester, ai, session);
    await tester.tap(find.text('等待确认'));
    await tester.pumpAndSettle();
    expect(
      tester.widget<LiveProjectionView>(find.byType(LiveProjectionView)).lens,
      'row',
    );
    await tester.tap(find.text('卡片'));
    await tester.pumpAndSettle();
    expect(
      tester.widget<LiveProjectionView>(find.byType(LiveProjectionView)).lens,
      'card',
    );
    expect(find.text('打开冲煮样本'), findsOneWidget);
    await tester.tap(find.text('打开冲煮样本'));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<LiveEntityPageView>(find.byType(LiveEntityPageView))
          .entityId,
      'sample',
    );
    await tester.tap(find.text('返回草稿列表'));
    await tester.pumpAndSettle();
    expect(find.text('打开冲煮样本'), findsOneWidget);
    expect(session.main.reads, isEmpty);
    final field = find.descendant(
      of: find.byType(Dialog),
      matching: find.byType(TextField),
    );
    await tester.enterText(field, '加金额');
    final edit = tester.widget<TextField>(field).controller!;
    edit.value = edit.value.copyWith(
      composing: const TextRange(start: 1, end: 3),
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(ai.actions.where((a) => a.$2 == 'revise'), isEmpty);
    edit.clearComposing();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(ai.actions.last, ('工具草稿', 'revise', '加金额'));
    ai.emit([
      {
        ...review,
        'status': 'processing',
        'steps': [
          {'kind': 'turn', 'title': '第 1 轮思考'},
        ],
      },
    ]);
    await tester.pump();
    ai.emit([
      {
        ...review,
        'status': 'processing',
        'steps': [
          {'kind': 'tool_call', 'title': '调用工具 plugin', 'detail': '调整卡片'},
        ],
      },
    ]);
    await tester.pump();
    await tester.tap(
      find.descendant(
        of: find.byType(Dialog),
        matching: find.text('调用工具 plugin'),
      ),
    );
    await tester.pump();
    expect(find.text('调整卡片'), findsOneWidget);
    ai.emit([review]);
    await tester.pumpAndSettle();
    await tester.tap(find.text('应用页面'));
    await tester.pumpAndSettle();
    expect(ai.actions.last, ('工具草稿', 'apply', null));
    expect(ai.opened, ['draft1', 'draft1']);
  });

  testWidgets('Linux 窄窗口审阅在键盘展开时可提交修正', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(380, 560);
    addTearDown(tester.view.reset);
    ai.emit([
      {
        ...item('咖啡工具', 'awaiting_review'),
        'profile': 'create',
        'draft_id': 'draft1',
      },
    ]);
    await _mount(tester, ai, session, style: PlatformStyle.linux);
    await tester.tap(find.text('等待确认'));
    await tester.pumpAndSettle();
    final field = find.descendant(
      of: find.byType(Dialog),
      matching: find.byType(TextField),
    );
    await tester.enterText(field, '改成卡片');
    tester.view.viewInsets = const FakeViewPadding(bottom: 260);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(ai.actions.last, ('咖啡工具', 'revise', '改成卡片'));
  });

  test('自动应用只在状态转移时刷新绑定库目录，首次历史快照和步骤推送不刷新', () {
    ai.bind(session);
    final historical = {
      ...item('old', 'applied'),
      'outputs': ['old-output'],
    };
    final changed = {
      ...item('tool', 'applied'),
      'changes': {
        'definitions': [
          {'key': 'view coffee/card@1'},
        ],
      },
    };
    ai.emit([historical, item('tool', 'processing')]);
    expect(session.refreshes, 0);
    ai.emit([historical, changed]);
    ai.emit([historical, changed]);
    expect(session.refreshes, 1);
    ai.emit([historical, changed, item('note', 'processing')]);
    ai.emit([
      historical,
      changed,
      {
        ...item('note', 'applied'),
        'outputs': ['new-note'],
      },
    ]);
    expect(session.refreshes, 2);
  });

  testWidgets('根情景页显示写入提示，切页和下钻各自保留草稿', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    final field = find.byType(TextField);
    expect(
      tester.widget<TextField>(field).decoration!.hintText,
      '在「春季项目」里记下一点什么…',
    );
    await tester.enterText(field, '项目草稿');
    session.nav.show(id: 'today', title: 'today');
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, isEmpty);
    expect(tester.widget<TextField>(field).decoration!.hintText, '记下此刻的想法…');
    await tester.enterText(field, '今日草稿');
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '项目草稿');
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      drill: 'note-1',
    );
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, isEmpty);
    expect(tester.widget<TextField>(field).decoration!.hintText, '记下此刻的想法…');
    await tester.enterText(field, '下钻草稿');
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '项目草稿');
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('切库不串草稿，重挂终端仍恢复当前页草稿', (tester) async {
    await _mount(tester, ai, session);
    final field = find.byType(TextField);
    await tester.enterText(field, '只属于当前库');
    final other = _Backend();
    session.vault = other;
    session.notifyListeners();
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, isEmpty);
    await tester.enterText(field, '另一个库');
    session.vault = null;
    session.notifyListeners();
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '只属于当前库');
    await tester.pumpWidget(
      MaterialApp(
        theme: buildSynapThemeData(PlatformStyle.apple, Brightness.light),
        builder: (_, child) => adw.AdwTheme(
          data: buildSynapAdwTheme(Brightness.light),
          child: child!,
        ),
        home: Scaffold(
          body: LiveSceneTerminal(
            key: const ValueKey('remount'),
            ai: ai,
            session: session,
            viewport: session.nav,
            stage: const SizedBox.expand(),
            onSettings: () {},
          ),
        ),
      ),
    );
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      '只属于当前库',
    );
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('更多创建取消保留输入；记下成功后即使列表为空也显示已记入', (tester) async {
    await _mount(tester, ai, session);
    final field = find.byType(TextField);
    await tester.enterText(field, '先别丢掉');
    await tester.tap(find.byTooltip('更多创建'));
    await tester.pumpAndSettle();
    expect(find.text('关联资料'), findsOneWidget);
    await tester.tapAt(const Offset(8, 8));
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(field).controller!.text, '先别丢掉');
    expect(session.main.writes, isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.writes.single, {'body': '先别丢掉'});
    expect(find.text('已记入资料库'), findsOneWidget);
    expect(find.text('打开'), findsOneWidget);
    expect(find.text('先别丢掉'), findsWidgets);
  });

  testWidgets('保存期间卸载终端，回执只清理原稿，回来仍能打开记录', (tester) async {
    await _mount(tester, ai, session);
    final receipt = session.main.receipt = Completer<void>();
    final field = find.byType(TextField);
    await tester.enterText(field, '第一篇');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.writes.single, {'body': '第一篇'});
    await tester.pumpWidget(const SizedBox.shrink());
    await _mount(tester, ai, session, scene: 'other');
    await tester.enterText(field, '第二篇');
    receipt.complete();
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(field).controller!.text, '第二篇');
    expect(find.text('已记入资料库'), findsNothing);
    session.nav.show(id: 'today');
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(field).controller!.text, isEmpty);
    expect(find.text('已记入资料库'), findsOneWidget);
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    expect(session.nav.currentEntityId, 'new-note');
    await tester.pump(const Duration(seconds: 5));
  });
  testWidgets('解析情景期间切页不会把记录写到新页面', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    session.nav.captureWait = Completer<String?>();
    session.nav.holdCapture = true;
    final field = find.byType(TextField);
    await tester.enterText(field, '还在解析');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    session.nav.show(id: 'today', title: 'today');
    await tester.pump();
    session.nav.captureWait!.complete('space');
    await tester.pump();
    expect(session.main.writes, isEmpty);
    expect(session.main.captures, isEmpty);
    session.nav.holdCapture = false;
    session.nav.captureWait = null;
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '还在解析');
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('根情景记下写入当前 Context，失败后可重试', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    session.main.failure = StateError('连接中断');
    final field = find.byType(TextField);
    await tester.enterText(field, '情景里的一句');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '情景里的一句');
    expect(find.textContaining('连接中断'), findsOneWidget);
    session.main.failure = null;
    await tester.tap(find.text('记下'));
    await tester.pump();
    final (schema, args, contextId) = session.main.captures.single;
    expect(schema, 'std/record@1');
    expect(args, {'body': '情景里的一句'});
    expect(contextId, 'space');
    expect(find.text('已记入「春季项目」'), findsOneWidget);
    expect(tester.widget<TextField>(field).controller!.text, isEmpty);
  });

  testWidgets('临时改归属只作用于这一次，成功后恢复默认', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    expect(find.text('记入 春季项目'), findsOneWidget);
    await _pickDestination(tester, '出差');
    expect(find.text('记入 出差'), findsOneWidget);
    final field = find.byType(TextField);
    await tester.enterText(field, '先记到出差');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.captures.single.$3, 'trip');
    expect(find.text('已记入「出差」'), findsOneWidget);
    expect(find.text('记入 春季项目'), findsOneWidget);
    await tester.enterText(field, '回到默认情景');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.captures, hasLength(2));
    expect(session.main.captures.last.$3, 'space');
    expect(find.text('已记入「春季项目」'), findsOneWidget);
  });

  testWidgets('临时改归属失败保留选择，重试仍写入同一目标', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    await _pickDestination(tester, '出差');
    session.main.failure = StateError('连接中断');
    final field = find.byType(TextField);
    await tester.enterText(field, '失败后重试');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, '失败后重试');
    expect(find.text('记入 出差'), findsOneWidget);
    expect(session.main.captures, isEmpty);
    session.main.failure = null;
    await tester.tap(find.text('记下'));
    await tester.pump();
    expect(session.main.captures.single.$3, 'trip');
    expect(find.text('已记入「出差」'), findsOneWidget);
    expect(find.text('记入 春季项目'), findsOneWidget);
  });

  testWidgets('情景根可改记资料库，投影页默认不指定', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    await _pickDestination(tester, '不指定');
    expect(find.text('记入 资料库'), findsOneWidget);
    final field = find.byType(TextField);
    await tester.enterText(field, '不挂情景');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.captures, isEmpty);
    expect(session.main.writes.single, {'body': '不挂情景'});
    expect(find.text('已记入资料库'), findsOneWidget);
    expect(find.text('记入 春季项目'), findsOneWidget);

    session.nav.show(id: 'today', title: 'today');
    await tester.pump();
    expect(find.text('记入 资料库'), findsOneWidget);
    await tester.enterText(field, '投影页随手记');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.writes.last, {'body': '投影页随手记'});
    expect(session.main.captures, isEmpty);
  });

  testWidgets('筛选页签不改变普通记下的情景归属，也不改 AI 页面范围', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
      viewId: 'decisions',
    );
    await tester.pump();
    await _pickDestination(tester, '出差');
    await tester.enterText(find.byType(TextField), '页签里的普通文字');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.captures.single.$1, 'std/record@1');
    expect(session.main.captures.single.$3, 'trip');
    expect(session.main.schemas, ['std/record@1']);

    await _pickDestination(tester, '出差');
    await tester.enterText(find.byType(TextField), '还是问当前页');
    await tester.tap(find.text('交给 AI'));
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(ai.recorded, [('space', null, '还是问当前页')]);
    expect(session.main.captures, hasLength(1));
  });

  testWidgets('切页会丢掉临时归属，下钻默认资料库', (tester) async {
    await _mount(tester, ai, session);
    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      capture: 'space',
    );
    await tester.pump();
    await _pickDestination(tester, '出差');
    expect(find.text('记入 出差'), findsOneWidget);
    session.nav.show(id: 'today', title: 'today');
    await tester.pump();
    expect(find.text('记入 资料库'), findsOneWidget);
    expect(find.text('记入 出差'), findsNothing);

    session.nav.show(
      id: 'space',
      title: '春季项目',
      entityId: 'space',
      drill: 'note-1',
    );
    await tester.pump();
    expect(find.text('记入 资料库'), findsOneWidget);
    await tester.enterText(find.byType(TextField), '下钻不进情景');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(session.main.captures, isEmpty);
    expect(session.main.writes.single, {'body': '下钻不进情景'});
    expect(find.text('已记入资料库'), findsOneWidget);
  });

  testWidgets('同一库同一页的不同视口草稿互不干扰，重挂后各自恢复', (tester) async {
    final other = _FakeViewport(session, session.workspace);
    addTearDown(other.dispose);
    session.nav.show(id: 'today', title: 'today');
    other.show(id: 'today', title: 'today');

    Widget terminals({Key? left, Key? right}) => MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.apple, Brightness.light),
      builder: (_, child) => adw.AdwTheme(
        data: buildSynapAdwTheme(Brightness.light),
        child: child!,
      ),
      home: Scaffold(
        body: Column(
          children: [
            Expanded(
              child: LiveSceneTerminal(
                key: left ?? const ValueKey('left'),
                ai: ai,
                session: session,
                viewport: session.nav,
                stage: const SizedBox.expand(),
                onSettings: () {},
              ),
            ),
            Expanded(
              child: LiveSceneTerminal(
                key: right ?? const ValueKey('right'),
                ai: ai,
                session: session,
                viewport: other,
                stage: const SizedBox.expand(),
                onSettings: () {},
              ),
            ),
          ],
        ),
      ),
    );

    await tester.pumpWidget(terminals());
    final fields = find.byType(TextField);
    expect(fields, findsNWidgets(2));
    await tester.enterText(fields.at(0), '左视口草稿');
    await tester.enterText(fields.at(1), '右视口草稿');
    await tester.pump();
    expect(tester.widget<TextField>(fields.at(0)).controller!.text, '左视口草稿');
    expect(tester.widget<TextField>(fields.at(1)).controller!.text, '右视口草稿');

    await tester.pumpWidget(
      terminals(
        left: const ValueKey('left-remount'),
        right: const ValueKey('right-remount'),
      ),
    );
    final restored = find.byType(TextField);
    expect(tester.widget<TextField>(restored.at(0)).controller!.text, '左视口草稿');
    expect(tester.widget<TextField>(restored.at(1)).controller!.text, '右视口草稿');
    await tester.pump(const Duration(seconds: 5));
  });
}
