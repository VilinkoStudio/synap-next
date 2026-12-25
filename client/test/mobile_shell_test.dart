import 'dart:async';

import 'package:flutter/cupertino.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/mobile_capture_sheet.dart';
import 'package:synap_client/shell/mobile_workspace.dart';

import 'support/writing_host_fixture.dart';

const _contextEntity = 'ctx-1';

Map<String, dynamic> _page(
  String id,
  String title,
  Map<String, dynamic> source,
) => {
  'key': id,
  'value': {
    'id': {r'$ref': id},
    'title': title,
    ...source,
  },
};

class _Backend extends SynapBackend with DraftWrites, WritingHostFixture {
  final reads = <String>[];
  final _windows = <MultiStreamController<WatchFrame>, VoidCallback>{};
  final _pages = [
    _page('recent', '最近', {'projection': 'sys/timeline'}),
    _page('today', '今日', {'projection': 'sys/timeline', 'window': 'today'}),
    _page('todos', '待办', {'projection': workspaceTodos}),
    _page('client', '客户项目', {
      'entity': {r'$ref': _contextEntity},
    }),
    _page('attention', '待处理', {
      'projection': 'synap.workspace/attention',
      'listed': false,
    }),
  ];
  Map<String, dynamic>? _pending;
  Completer<void>? holdEntity;
  Object? writeError;
  final writes = <Map<String, dynamic>>[];
  final members = <String, List<String>>{};
  final entities = <String, Map<String, dynamic>>{};
  var nextRecord = 0;

  @override
  Future<Map<String, dynamic>> status() async => {
    'server_name': 'fake-mobile',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => _catalog;

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    final key = queries.keys.first;
    final body = queries[key];
    final projection = body is Map ? body['projection'] as String? : null;
    reads.add(projection ?? key);
    final rows = switch (projection) {
      workspacePages =>
        _pages.where((row) => row['value']['listed'] != false).toList(),
      workspaceAllPages => _pages,
      workspaceContextPages => [
        for (final row in _pages)
          if (row['value']['entity'] != null) row,
      ],
      workspaceContexts => [
        _page(_contextEntity, '客户项目', {}),
        _page('ctx-trip', '出差', {}),
      ],
      _ => const <Object>[],
    };
    return {
      'type': 'snapshot',
      'results': {
        key: {'rows': rows, 'next': null},
      },
    };
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      Stream.multi((sink) {
        void refresh() {
          read(queries).then((frame) {
            if (!sink.isClosed) sink.add(frame);
          });
        }

        _windows[sink] = refresh;
        sink.onCancel = () async {
          _windows.remove(sink);
        };
        refresh();
      });

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    final hold = holdEntity;
    if (hold != null) await hold.future;
    final stored = entities[id];
    if (stored != null) return stored;
    return {
      'id': id,
      'schema': 'std/context@1',
      'traits': {
        'std/Titled@1': {'title': id == _contextEntity ? '客户项目' : '出差'},
        'std/Context@1': {
          'members': [
            for (final member in members[id] ?? const <String>[])
              {r'$ref': member},
          ],
        },
      },
      'heads': 1,
      'fields': const {},
      'history': const [],
    };
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    if (trait == 'std/Context@1' && method == 'add_member') {
      final member = args['member'];
      final ref = member is Map ? member[r'$ref'] as String? : null;
      if (ref != null) {
        members.putIfAbsent(id, () => <String>[]).add(ref);
      }
      return;
    }
    fail('Unexpected $trait.$method');
  }

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    if (writeError != null) throw writeError!;
    if (schema == workspaceContextSchema) {
      expect(draft, 'draft');
      return 'ctx-2';
    }
    if (schema == workspacePageSchema) {
      expect(draft, 'draft');
      _pending = _page('trip', args['title'], args);
      return 'trip';
    }
    writes.add({'schema': schema, ...args, 'draft': ?draft});
    final id = 'rec-${++nextRecord}';
    entities[id] = {
      'id': id,
      'schema': schema,
      'traits': {
        'std/Titled@1': {
          'title': args['title'] ?? args['body'] ?? args['text'] ?? id,
        },
      },
      'heads': 1,
      'fields': const {},
      'history': const [],
    };
    return id;
  }

  @override
  Future<Map<String, dynamic>> captureDraft(
    String action, [
    String? id,
  ]) async => {'id': 'draft', 'root': 'root'};

  @override
  Future<Map<String, dynamic>> applyReviewedDraft(
    String draft,
    String root,
  ) async {
    if (_pending != null) {
      _pages.add(_pending!);
      _pending = null;
    }
    for (final refresh in _windows.values) {
      refresh();
    }
    return {'applied': true};
  }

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
  Future<void> close() async {
    for (final window in _windows.keys.toList()) {
      window.close();
    }
  }
}

const _catalog = {
  'plugins': <Object>[],
  'schemas': [
    {'id': 'std/record@1'},
    {'id': 'synap.workspace/note@1'},
    {'id': 'std/context@1'},
  ],
  'traits': <Object>[],
  'projections': [
    {'name': 'sys/timeline'},
    {'name': workspacePages},
    {'name': workspaceAllPages},
    {'name': workspaceContextPages},
    {'name': workspaceContexts},
  ],
};

class _Session extends LiveSessionController {
  _Session()
    : super(
        initialNodeUrl: 'http://fake',
        initialMode: BackendMode.remoteHttp,
        autoConnect: false,
      );

  late _Backend fake;
  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) =>
      fake = _Backend();
}

Future<_Session> _open(WidgetTester tester, {required Size size}) async {
  debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
  addTearDown(() => debugDefaultTargetPlatformOverride = null);
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  final session = _Session();
  addTearDown(session.dispose);
  await session.connect();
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
  return session;
}

/// 底部终端和录入面板是同一份写作的两个界面，这里只看面板。
Finder _sheet(String text) => find.descendant(
  of: find.byType(MobileCaptureSheet),
  matching: find.textContaining(text),
);

void main() {
  testWidgets('手机目录按能力分组，未列出的页仍可搜到', (tester) async {
    await _open(tester, size: const Size(390, 844));

    expect(find.text('今天'), findsNothing);
    expect(find.text('同步与设备'), findsNothing);
    expect(find.byTooltip(RegExp(r'^同步与设备')), findsNothing);
    expect(find.text('视图'), findsOneWidget);
    expect(find.text('情景'), findsOneWidget);
    expect(find.text('浏览'), findsNothing);
    expect(find.text('待处理'), findsNothing);
    expect(find.text('隐藏的页面'), findsOneWidget);
    expect(find.text('最近'), findsWidgets);
    expect(find.text('今日'), findsOneWidget);
    expect(find.text('待办'), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('最近').first).dy,
      lessThan(tester.getTopLeft(find.text('今日')).dy),
    );
    expect(
      tester.getTopLeft(find.text('今日')).dy,
      lessThan(tester.getTopLeft(find.text('待办')).dy),
    );

    await tester.enterText(find.byType(CupertinoSearchTextField), '待处');
    await tester.pump();
    expect(find.text('搜索结果'), findsOneWidget);
    expect(find.text('待处理'), findsOneWidget);
    expect(find.text('今日'), findsNothing);

    await tester.enterText(find.byType(CupertinoSearchTextField), '');
    await tester.pump();
    await tester.tap(find.text('隐藏的页面'));
    await tester.pump();
    expect(find.text('待处理'), findsOneWidget);
  });

  testWidgets('长按情景只打开入口菜单，旧节点不展示换图标', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.longPress(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    expect(find.text('重命名'), findsOneWidget);
    expect(find.text('更换图标'), findsNothing);
    expect(find.text('从侧栏移除'), findsOneWidget);
    expect(session.workspace.viewport.currentPage?.id, 'recent');
  });

  testWidgets('手机目录切换远端工作区后选中项和连接一致', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    final previous = session.currentWorkspace;
    await session.switchMode(
      BackendMode.remoteHttp,
      nodeUrl: 'https://work.example',
      workspaceName: '学习资料',
    );
    await tester.pumpAndSettle();
    expect(find.text('学习资料'), findsOneWidget);
    await tester.tap(find.byTooltip('切换工作区'));
    await tester.pumpAndSettle();
    await tester.tap(find.text(previous.location));
    await tester.pumpAndSettle();
    expect(session.nodeUrl, previous.location);
    expect(session.currentWorkspace.id, previous.id);
    expect(find.text(previous.name), findsOneWidget);
    expect(find.text('学习资料'), findsNothing);
  });

  testWidgets('打开页面后可返回目录', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));

    await tester.tap(find.text('待办').hitTestable());
    await tester.pumpAndSettle();
    expect(session.workspace.viewport.currentPage?.id, 'todos');
    expect(find.byTooltip('返回'), findsOneWidget);

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.byTooltip('返回'), findsNothing);
    expect(find.byTooltip('新建情景'), findsOneWidget);
  });

  testWidgets('新建情景交给工作区，录入按需读取情景投影', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));

    await tester.tap(find.byTooltip('新建情景'));
    await tester.pumpAndSettle();
    final dialog = find.byType(AlertDialog);
    await tester.enterText(
      find.descendant(of: dialog, matching: find.byType(EditableText)).first,
      '出差',
    );
    await tester.tap(find.descendant(of: dialog, matching: find.text('创建')));
    await tester.pumpAndSettle();
    expect(session.workspace.viewport.currentPage?.title, '出差');
    expect(session.workspace.viewport.currentPage?.entityId, 'ctx-2');
    expect(session.fake.reads, isNot(contains(workspaceContexts)));
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();

    expect(
      tester
          .widget<MobileCaptureSheet>(find.byType(MobileCaptureSheet))
          .initialContext,
      _contextEntity,
    );
    expect(find.text('客户项目').hitTestable(), findsWidgets);
    expect(session.fake.reads, contains(workspaceContexts));
  });

  testWidgets('宽屏同时显示目录和当前页面', (tester) async {
    final session = await _open(tester, size: const Size(900, 700));

    expect(find.text('最近'), findsWidgets);
    expect(find.text('隐藏的页面'), findsOneWidget);
    expect(session.workspace.viewport.currentPage?.id, 'recent');
    expect(find.byTooltip('返回'), findsNothing);
  });

  testWidgets('情景根显示记入范围，取消后仍保留本页草稿', (tester) async {
    await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();

    expect(find.text('将记入「客户项目」'), findsOneWidget);
    expect(find.text('更多创建'), findsOneWidget);
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '还没写完',
    );
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();
    expect(find.byType(MobileCaptureSheet), findsNothing);

    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(_sheet('还没写完'), findsOneWidget);
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('换页不带走草稿，下钻记录另存一份', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '情景草稿',
    );
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('待办').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(find.text('情景草稿'), findsNothing);
    expect(find.text('将记入「客户项目」'), findsNothing);
    expect(find.text('将记入资料库'), findsOneWidget);
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '待办草稿',
    );
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(_sheet('情景草稿'), findsOneWidget);
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(session.workspace.viewport.currentEntityId, isNull);
    expect(find.text('已记入「客户项目」'), findsOneWidget);
    expect(session.fake.members[_contextEntity], ['rec-1']);
    await tester.tap(find.text('查看'));
    await tester.pumpAndSettle();
    expect(session.workspace.viewport.currentEntityId, 'rec-1');

    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<MobileCaptureSheet>(find.byType(MobileCaptureSheet))
          .writing
          .text
          .text,
      isEmpty,
    );
    expect(find.text('将记入「客户项目」'), findsNothing);
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '下钻草稿',
    );
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(find.text('下钻草稿'), findsNothing);
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();
    session.workspace.viewport.openEntity('rec-1');
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(_sheet('下钻草稿'), findsOneWidget);
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('保存失败保留输入，成功后清空且停在当前页', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('待办').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '过滤页里的新记录',
    );
    session.fake.writeError = StateError('连接中断');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(_sheet('连接中断'), findsOneWidget);
    expect(_sheet('过滤页里的新记录'), findsOneWidget);
    expect(find.byType(MobileCaptureSheet), findsOneWidget);

    session.fake.writeError = null;
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.byType(MobileCaptureSheet), findsNothing);
    expect(session.workspace.viewport.currentPage?.id, 'todos');
    expect(session.workspace.viewport.currentEntityId, isNull);
    expect(session.fake.writes.single['schema'], 'std/record@1');
    expect(find.text('已记入资料库'), findsOneWidget);
    await tester.tap(find.text('查看'));
    await tester.pumpAndSettle();
    expect(session.workspace.viewport.currentEntityId, 'rec-1');

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(find.text('过滤页里的新记录'), findsNothing);
  });

  testWidgets('解析情景时页面已切换则不打开录入，原草稿仍在', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '不能丢',
    );
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();

    session.fake.holdEntity = Completer<void>();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pump();
    session.workspace.viewport.selectPage('todos');
    await tester.pump();
    session.fake.holdEntity!.complete();
    session.fake.holdEntity = null;
    await tester.pumpAndSettle();
    expect(find.byType(MobileCaptureSheet), findsNothing);
    expect(find.textContaining('当前页面已变化'), findsOneWidget);

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(_sheet('不能丢'), findsOneWidget);
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('断线重连接着写，换到别的库不带过去，换回来还在', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '旧库草稿',
    );
    await tester.tap(find.byTooltip('关闭'));
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    final oldBackend = session.fake;
    expect(oldBackend._windows, isNotEmpty);
    await session.connect();
    await tester.pumpAndSettle();
    expect(oldBackend._windows, isEmpty);
    expect(session.connecting, isFalse);
    expect(session.fake, isNot(same(oldBackend)));
    Future<void> capture() async {
      await tester.tap(find.text('客户项目').hitTestable());
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('记一条').hitTestable());
      await tester.pumpAndSettle();
    }

    Future<void> leave() async {
      await tester.tap(find.byTooltip('关闭'));
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('返回'));
      await tester.pumpAndSettle();
    }

    await capture();
    expect(_sheet('旧库草稿'), findsOneWidget);
    await leave();
    await session.switchMode(BackendMode.remoteHttp, nodeUrl: 'http://other');
    await tester.pumpAndSettle();
    await capture();
    expect(find.text('旧库草稿'), findsNothing);
    await leave();
    await session.switchMode(BackendMode.remoteHttp, nodeUrl: 'http://fake');
    await tester.pumpAndSettle();
    await capture();
    expect(_sheet('旧库草稿'), findsOneWidget);
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('切走再回到同一情景，旧录入面板保留文字但不能提交', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    final viewport = session.workspace.viewport;
    final original = viewport.currentPage!.id;
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '未提交的记录',
    );
    viewport.selectPage('todos');
    viewport.selectPage(original);
    await tester.pumpAndSettle();
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.textContaining('当前页面已变化'), findsOneWidget);
    expect(_sheet('未提交的记录'), findsOneWidget);
    expect(session.fake.writes, isEmpty);
    await tester.pump(const Duration(seconds: 5));
  });
  testWidgets('录入面板打开后切库，旧面板不能把新输入写到另一个库', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    final original = session.fake;
    await session.connect();
    await tester.pumpAndSettle();
    expect(session.fake, isNot(same(original)));
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '旧面板输入',
    );
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.textContaining('当前页面已变化'), findsOneWidget);
    expect(original.writes, isEmpty);
    expect(session.fake.writes, isEmpty);
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('临时改归属只影响这一次，失败保留选择可重试', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));
    await tester.tap(find.text('客户项目').hitTestable());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(find.text('将记入「客户项目」'), findsOneWidget);

    await tester.tap(find.byType(DropdownButtonFormField<String>));
    await tester.pumpAndSettle();
    await tester.tap(find.text('不指定情景').last);
    await tester.pumpAndSettle();
    expect(find.text('将记入资料库'), findsOneWidget);

    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '先不挂情景',
    );
    session.fake.writeError = StateError('连接中断');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(_sheet('连接中断'), findsOneWidget);
    expect(_sheet('先不挂情景'), findsOneWidget);
    expect(find.text('将记入资料库'), findsOneWidget);
    expect(session.fake.members[_contextEntity], isNull);

    session.fake.writeError = null;
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.byType(MobileCaptureSheet), findsNothing);
    expect(session.fake.members[_contextEntity], isNull);
    expect(session.fake.writes.single['schema'], 'std/record@1');
    expect(find.text('已记入资料库'), findsOneWidget);

    await tester.tap(find.byTooltip('记一条').hitTestable());
    await tester.pumpAndSettle();
    expect(find.text('将记入「客户项目」'), findsOneWidget);
    await tester.tap(find.byType(DropdownButtonFormField<String>));
    await tester.pumpAndSettle();
    await tester.tap(find.text('出差').last);
    await tester.pumpAndSettle();
    expect(find.text('将记入「出差」'), findsOneWidget);
    await tester.enterText(
      find.descendant(
        of: find.byType(MobileCaptureSheet),
        matching: find.byType(TextField),
      ),
      '改记到出差',
    );
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(session.fake.members['ctx-trip'], ['rec-2']);
    expect(session.fake.members[_contextEntity], isNull);
    expect(find.text('已记入「出差」'), findsOneWidget);
  });
}
