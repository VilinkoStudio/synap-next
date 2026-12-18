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

class _Backend extends SynapBackend with DraftWrites {
  final reads = <String>[];
  final _changes = StreamController<void>.broadcast();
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
      workspaceContexts => [_page(_contextEntity, '客户项目', {})],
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
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield await read(queries);
    await for (final _ in _changes.stream) {
      yield await read(queries);
    }
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {
    'id': id,
    'schema': 'std/context@1',
    'traits': {
      'std/Titled@1': {'title': id == _contextEntity ? '客户项目' : '出差'},
      'std/Context@1': {'members': <Object>[]},
    },
    'heads': 1,
    'fields': const {},
    'history': const [],
  };

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async => fail('Unexpected $trait.$method');

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    expect(draft, 'draft');
    if (schema == workspaceContextSchema) return 'ctx-2';
    expect(schema, workspacePageSchema);
    _pending = _page('trip', args['title'], args);
    return 'trip';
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
    _pages.add(_pending!);
    _changes.add(null);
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
  Future<void> close() => _changes.close();
}

const _catalog = {
  'plugins': <Object>[],
  'schemas': [
    {'id': 'synap.workspace/note@1'},
    {'id': 'std/context@1'},
  ],
  'traits': <Object>[],
  'projections': [
    {'name': 'sys/timeline'},
    {'name': workspacePages},
    {'name': workspaceAllPages},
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

  final fake = _Backend();
  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) => fake;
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

void main() {
  testWidgets('手机目录按页面顺序平铺，未列出的页仍可搜到', (tester) async {
    await _open(tester, size: const Size(390, 844));

    expect(find.text('今天'), findsNothing);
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

  testWidgets('打开页面后可返回目录', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));

    await tester.tap(find.text('待办').hitTestable());
    await tester.pumpAndSettle();
    expect(session.workspace.currentPage?.id, 'todos');
    expect(find.byTooltip('返回'), findsOneWidget);

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.byTooltip('返回'), findsNothing);
    expect(find.text('新建情景'), findsOneWidget);
  });

  testWidgets('新建情景交给工作区，录入按需读取情景投影', (tester) async {
    final session = await _open(tester, size: const Size(390, 844));

    await tester.tap(find.text('新建情景'));
    await tester.pumpAndSettle();
    final dialog = find.byType(AlertDialog);
    await tester.enterText(
      find.descendant(of: dialog, matching: find.byType(EditableText)).first,
      '出差',
    );
    await tester.tap(find.descendant(of: dialog, matching: find.text('创建')));
    await tester.pumpAndSettle();
    expect(session.workspace.currentPage?.title, '出差');
    expect(session.workspace.currentPage?.entityId, 'ctx-2');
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
    expect(session.workspace.currentPage?.id, 'recent');
    expect(find.byTooltip('返回'), findsNothing);
  });
}
