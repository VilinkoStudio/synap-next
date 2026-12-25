import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/store/range_store.dart';

typedef _Call = ({
  String id,
  String trait,
  String method,
  Map<String, dynamic> args,
});

typedef _Watch = ({
  String projection,
  Map<String, dynamic> queries,
  StreamController<WatchFrame> controller,
});

class _ViewBackend extends SynapBackend {
  _ViewBackend({
    required this.catalogValue,
    required this._entities,
    this._snapshots = const {},
    this._viewAsts = const {},
  });

  final Map<String, dynamic> catalogValue;
  final Map<String, Map<String, dynamic>> _entities;
  final Map<String, List<Map<String, dynamic>>> _snapshots;
  final Map<String, Map<String, dynamic>> _viewAsts;
  final List<Map<String, dynamic>> watchedQueries = [];
  final List<_Call> calls = [];
  final List<_Watch> _watches = [];

  Map<String, dynamic> _frame(Map<String, dynamic> queries) {
    final results = <String, dynamic>{};
    for (final entry in queries.entries) {
      final q = entry.value is Map ? entry.value as Map : const {};
      final projection = q['projection'] is String
          ? q['projection'] as String
          : '';
      final prefix = q['prefix'] is List ? q['prefix'] as List : null;
      results[entry.key] = {'rows': _rows(projection, prefix), 'next': null};
    }
    return {'type': 'snapshot', 'snapshot': 's', 'results': results};
  }

  List<Map<String, dynamic>> _rows(String projection, List? prefix) {
    if (projection == 'synap.workspace/previews') {
      final ref = prefix != null && prefix.isNotEmpty && prefix.first is Map
          ? (prefix.first as Map)[r'$ref']
          : null;
      if (ref is! String) return const [];
      final entity = _entities[ref];
      if (entity == null) return const [];
      final traits = entity['traits'];
      return [
        {
          'key': ref,
          'value': {
            'id': {r'$ref': ref},
            'schema': entity['schema'],
            'traits': traits is Map ? traits : const <String, dynamic>{},
          },
        },
      ];
    }
    return _snapshots[projection] ?? const [];
  }

  void push(String projection) {
    for (final watch in _watches) {
      if (watch.projection == projection && !watch.controller.isClosed) {
        watch.controller.add(_frame(watch.queries));
      }
    }
  }

  @override
  Future<Map<String, dynamic>> status() async => {
    'server_name': 'fake',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => catalogValue;

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      _frame(queries);

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    watchedQueries.add(queries);
    final main = queries['main'];
    final projection = main is Map && main['projection'] is String
        ? main['projection'] as String
        : '';
    final controller = StreamController<WatchFrame>();
    _watches.add((
      projection: projection,
      queries: queries,
      controller: controller,
    ));
    controller.add(_frame(queries));
    return controller.stream;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async =>
      _entities[id] ?? {'id': id, 'error': 'missing'};

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    calls.add((
      id: id,
      trait: trait,
      method: method,
      args: Map<String, dynamic>.of(args),
    ));
    final entity = _entities[id];
    final traits = entity?['traits'];
    if (traits is! Map) return;
    final value = traits[trait];
    if (value is! Map) return;
    if (trait == 'std/Titled@1' && method == 'set_title') {
      value['title'] = args['title'];
    } else if (trait == 'std/HasText@1' && method == 'set_body') {
      value['body'] = args['body'];
    } else if (trait == 'std/Tagged@1' && method == 'set_tags') {
      value['tags'] = args['tags'];
    }
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async =>
      'created-entity';

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {
    'id': id,
    'traits': const <String>[],
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
    'revision': 'r-$id',
    'render': _viewAsts[id] ?? <String, dynamic>{r'$node': 'text', 'value': id},
  };

  @override
  Future<void> close() async {
    for (final watch in _watches) {
      unawaited(watch.controller.close());
    }
    _watches.clear();
  }
}

class _TestViewport extends WorkspaceViewport {
  _TestViewport(super.workspace, {required this.page, this._store});

  final WorkspacePage page;
  final RangeStore? _store;
  String _lens = 'row';

  @override
  WorkspacePage? get currentPage => page;

  @override
  RangeStore? get store => _store;

  @override
  String get projectionLens => _lens;

  @override
  void setProjectionLens(String lens) {
    _lens = lens;
    notifyListeners();
  }
}

class _TestWorkspace extends WorkspaceController {
  _TestWorkspace({required this.page, this._store});

  final WorkspacePage page;
  final RangeStore? _store;

  late final WorkspaceViewport _viewport = _TestViewport(
    this,
    page: page,
    store: _store,
  )..addListener(notifyListeners);

  @override
  WorkspaceViewport get viewport => _viewport;
}

class _TestSession extends LiveSessionController {
  _TestSession({required this.fake, required this.page, this.rangeStore})
    : super(
        initialNodeUrl: 'http://fake',
        initialMode: BackendMode.localFfi,
        autoConnect: false,
      );

  final _ViewBackend fake;
  final WorkspacePage page;
  final RangeStore? rangeStore;

  late final WorkspaceController _workspace = _TestWorkspace(
    page: page,
    store: rangeStore,
  )..addListener(notifyListeners);

  @override
  WorkspaceController get workspace => _workspace;

  @override
  SynapBackend get backend => fake;

  @override
  bool get connecting => false;

  @override
  String? get error => null;

  @override
  Map<String, dynamic>? get catalog => fake.catalogValue;
}

Widget _host(_TestSession session) => ListenableBuilder(
  listenable: session,
  builder: (_, _) => LiveHostStage(
    session: session,
    viewport: session.workspace.viewport,
    onOpenSettings: () {},
    onSeedDemo: () async {},
  ),
);

Future<void> _pump(WidgetTester tester, Widget child) async {
  tester.view.physicalSize = const Size(900, 1400);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(body: child),
    ),
  );
  await tester.pumpAndSettle();
}

Map<String, dynamic> _entity(
  String id, {
  required String title,
  String body = '',
  String? schema,
  Map<String, dynamic>? extraTraits,
}) => {
  'id': id,
  'schema': schema ?? 'demo/note@1',
  'heads': 1,
  'deleted': false,
  'traits': <String, dynamic>{
    'std/Titled@1': {'title': title},
    'std/HasText@1': {'body': body},
    ...?extraTraits,
  },
  'history': <dynamic>[],
};

void main() {
  testWidgets('实体页根目标使用页面 viewId 固定视图，进入详情栈后不再固定', (tester) async {
    final backend = _ViewBackend(
      catalogValue: {
        'plugins': const <dynamic>[],
        'traits': [
          {'id': 'std/Titled@1'},
        ],
        'schemas': [
          {
            'id': 'demo/note@1',
            'traits': ['std/Titled@1'],
          },
        ],
        'projections': const <dynamic>[],
        'views': [
          {
            'id': 'other-card',
            'slot': 'body',
            'density': ['page'],
            'match': {
              'traits': ['std/Titled@1'],
            },
          },
          {
            'id': 'pinned-card',
            'slot': 'body',
            'density': ['page'],
            'match': {
              'traits': ['std/Titled@1'],
            },
          },
        ],
        'issues': const <dynamic>[],
      },
      entities: {
        'root-id': _entity('root-id', title: '根记录'),
        'detail-id': _entity('detail-id', title: '详情记录'),
      },
      viewAsts: {
        'other-card': {r'$node': 'text', 'value': 'OTHER VIEW'},
        'pinned-card': {r'$node': 'text', 'value': 'PINNED VIEW'},
      },
    );
    final session = _TestSession(
      fake: backend,
      page: WorkspacePage(
        id: 'root-page',
        title: '根的页面',
        entityId: 'root-id',
        viewId: 'pinned-card',
      ),
    );
    addTearDown(session.dispose);
    addTearDown(backend.close);

    await _pump(tester, _host(session));
    expect(find.text('根记录'), findsOneWidget);
    expect(find.text('PINNED VIEW'), findsOneWidget);
    expect(find.text('OTHER VIEW'), findsNothing);

    session.workspace.viewport.openEntity('detail-id');
    await tester.pumpAndSettle();
    expect(find.text('详情记录'), findsOneWidget);
    expect(find.text('OTHER VIEW'), findsOneWidget);
    expect(find.text('PINNED VIEW'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('投影页直接消费 workspace.store，不再按 today 二次过滤行', (tester) async {
    final old = DateTime(2000, 1, 1).millisecondsSinceEpoch;
    final now = DateTime.now().millisecondsSinceEpoch;
    final backend = _ViewBackend(
      catalogValue: {
        'plugins': const <dynamic>[],
        'traits': const <dynamic>[],
        'schemas': const <dynamic>[],
        'projections': [
          {'name': 'sys/timeline'},
        ],
        'views': const <dynamic>[],
        'issues': const <dynamic>[],
      },
      entities: const {},
      snapshots: {
        'sys/timeline': [
          {
            'key': 'old',
            'value': {
              'id': {r'$ref': 'old-id'},
              'title': '旧日记录',
              'at_ms': old,
            },
          },
          {
            'key': 'now',
            'value': {
              'id': {r'$ref': 'now-id'},
              'title': '今日记录',
              'at_ms': now,
            },
          },
        ],
      },
    );
    final page = WorkspacePage(
      id: 'today-page',
      title: '今日',
      projection: 'sys/timeline',
      window: 'today',
    );
    final store = page.openStore(backend)!;
    addTearDown(store.dispose);
    final session = _TestSession(fake: backend, page: page, rangeStore: store);
    addTearDown(session.dispose);
    addTearDown(backend.close);

    await _pump(
      tester,
      ListenableBuilder(
        listenable: Listenable.merge([session, store]),
        builder: (_, _) => LiveHostStage(
          session: session,
          viewport: session.workspace.viewport,
          onOpenSettings: () {},
          onSeedDemo: () async {},
        ),
      ),
    );
    expect(find.text('今日记录'), findsOneWidget);
    expect(find.text('旧日记录'), findsOneWidget);
    final main = backend.watchedQueries.first['main'] as Map;
    expect(main['prefix'], isNull);
    expect(main['range'], isA<Map>());
    expect((main['range'] as Map)['start'], isA<int>());
    expect((main['range'] as Map)['end'], isA<int>());
    expect(tester.takeException(), isNull);
  });

  testWidgets('投影页 prefix 随页面 store 进入查询', (tester) async {
    final backend = _ViewBackend(
      catalogValue: {
        'plugins': const <dynamic>[],
        'traits': const <dynamic>[],
        'schemas': const <dynamic>[],
        'projections': [
          {'name': 'custom/rows'},
        ],
        'views': const <dynamic>[],
        'issues': const <dynamic>[],
      },
      entities: const {},
      snapshots: {
        'custom/rows': [
          {
            'key': 'r1',
            'value': {
              'id': {r'$ref': 'scoped-id'},
              'title': '前缀记录',
            },
          },
        ],
      },
    );
    final page = WorkspacePage(
      id: 'prefix-page',
      title: '带前缀',
      projection: 'custom/rows',
      prefix: [
        {r'$ref': 'scope-id'},
      ],
    );
    final store = page.openStore(backend)!;
    addTearDown(store.dispose);
    final session = _TestSession(fake: backend, page: page, rangeStore: store);
    addTearDown(session.dispose);
    addTearDown(backend.close);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: Listenable.merge([session, store]),
        builder: (_, _) => LiveHostStage(
          session: session,
          viewport: session.workspace.viewport,
          onOpenSettings: () {},
          onSeedDemo: () async {},
        ),
      ),
    );
    expect(find.text('前缀记录'), findsOneWidget);
    expect((backend.watchedQueries.first['main'] as Map)['prefix'], [
      {r'$ref': 'scope-id'},
    ]);
    expect(tester.takeException(), isNull);
  });

  testWidgets('情景实体的编辑与成员作为普通 Trait 内容组合，成员订阅实时刷新', (tester) async {
    final backend = _ViewBackend(
      catalogValue: {
        'plugins': const <dynamic>[],
        'traits': [
          {'id': 'std/Titled@1'},
          {'id': 'std/HasText@1'},
          {'id': 'std/Tagged@1'},
          {'id': 'std/Context@1'},
        ],
        'schemas': [
          {
            'id': 'std/context@1',
            'traits': [
              'std/Titled@1',
              'std/HasText@1',
              'std/Tagged@1',
              'std/Context@1',
            ],
          },
        ],
        'projections': [
          {'name': 'synap.workspace/members'},
          {'name': 'synap.workspace/previews'},
        ],
        'views': const <dynamic>[],
        'issues': const <dynamic>[],
      },
      entities: {
        'ctx-1': _entity(
          'ctx-1',
          title: '读书',
          body: '收藏摘录',
          schema: 'std/context@1',
          extraTraits: {
            'std/Tagged@1': {
              'tags': ['日常'],
            },
            'std/Context@1': {
              'members': [
                {r'$ref': 'm1'},
              ],
            },
          },
        ),
        'm1': _entity('m1', title: '成员甲'),
        'm2': _entity('m2', title: '成员乙'),
      },
      snapshots: {
        'synap.workspace/members': [
          {
            'key': 'ctx-1/0',
            'value': {
              'id': {r'$ref': 'm1'},
              'context': {r'$ref': 'ctx-1'},
            },
          },
        ],
      },
    );
    final opened = <String>[];
    addTearDown(backend.close);
    await _pump(
      tester,
      LiveEntityPageView(
        backend: backend,
        catalog: backend.catalogValue,
        entityId: 'ctx-1',
        onOpenEntity: opened.add,
      ),
    );
    expect(find.text('读书'), findsOneWidget);
    expect(find.text('成员 · 1'), findsOneWidget);
    expect(find.text('成员甲'), findsOneWidget);
    expect(find.byTooltip('编辑标题'), findsOneWidget);
    expect(find.text('编辑正文'), findsOneWidget);
    await tester.tap(find.byTooltip('更多操作'));
    await tester.pumpAndSettle();
    expect(find.text('编辑标签'), findsOneWidget);
    expect(find.text('删除情景'), findsNothing);
    expect(find.text('移出情景'), findsNothing);
    await tester.tap(find.byTooltip('更多操作'));
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('编辑标题'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '新读书');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(
      backend.calls.any(
        (call) =>
            call.id == 'ctx-1' &&
            call.trait == 'std/Titled@1' &&
            call.method == 'set_title' &&
            call.args['title'] == '新读书',
      ),
      isTrue,
    );
    expect(find.text('新读书'), findsOneWidget);

    backend._snapshots['synap.workspace/members'] = [
      {
        'key': 'ctx-1/0',
        'value': {
          'id': {r'$ref': 'm1'},
          'context': {r'$ref': 'ctx-1'},
        },
      },
      {
        'key': 'ctx-1/1',
        'value': {
          'id': {r'$ref': 'm2'},
          'context': {r'$ref': 'ctx-1'},
        },
      },
    ];
    backend.push('synap.workspace/members');
    await tester.pumpAndSettle();
    expect(find.text('成员 · 2'), findsOneWidget);
    expect(find.text('成员乙'), findsOneWidget);

    await tester.tap(find.text('成员甲'));
    await tester.pumpAndSettle();
    expect(opened, ['m1']);
    expect(tester.takeException(), isNull);
  });
}
