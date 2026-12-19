import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/scene/synap_frame.dart';

const _notebook = 'notebook-1';
const _other = 'notebook-2';
const _log = 'lab/log';
const _open = 'lab/open';
const _conclusions = 'lab/conclusions';
const _boardView = 'lab/notebook_board@1';
const _plainView = 'lab/plain_note@1';
const _stringPrefixView = 'lab/plain_prefix@1';
const _revision = 'r';

Map<String, dynamic> _ref(String id) => {r'$ref': id};

Map<String, dynamic> _streamRow({
  required String id,
  required String context,
  required String title,
  required int atMs,
  String kind = 'log',
  bool? done,
}) => {
  'key': '${(-atMs).toString().padLeft(16, '0')}/$id',
  'value': {
    'id': _ref(id),
    'context': _ref(context),
    'at_ms': atMs,
    'kind': kind,
    'schema': 'lab/entry@1',
    'title': title,
    'excerpt': title,
    'traits': {
      'std/Titled@1': {'title': title},
      'std/HasText@1': {'body': title},
      if (done != null) 'std/Checkable@1': {'done': done},
    },
  },
};

Map<String, dynamic> _tabSection(String title, String projection) => {
  r'$node': 'section',
  'title': title,
  'child': {
    r'$node': 'container',
    'projection': projection,
    'lens': 'tab',
    'item_density': 'row',
    'key_prefix': {r'$node': 'param', 'name': 'entity_ref'},
  },
};

Map<String, dynamic> _boardAst() => {
  r'$node': 'col',
  'align': 'stretch',
  'children': [
    _tabSection('日志', _log),
    _tabSection('待核', _open),
    _tabSection('结论', _conclusions),
  ],
};

Map<String, dynamic> _plainAst() => {r'$node': 'text', 'value': '普通根视图'};

Map<String, dynamic> _stringPrefixAst() => {
  r'$node': 'container',
  'projection': _log,
  'lens': 'row',
  'item_density': 'row',
  'key_prefix': {r'$node': 'get', 'path': 'id'},
};

Map<String, dynamic> _viewIndex({
  required String id,
  required String label,
  String? schema,
  List<String> traits = const ['std/Context@1'],
}) => {
  'id': id,
  'plugin': 'lab',
  'revision': _revision,
  'slot': 'root',
  'density': ['page'],
  'label': label,
  'match': {'schema': ?schema, 'traits': traits},
};

class _Watch {
  _Watch(this.controller, this.query);
  final StreamController<WatchFrame> controller;
  final Map<String, dynamic> query;
  bool closed = false;
}

class _StreamBackend extends SynapBackend {
  _StreamBackend({
    required this.rowsByProjection,
    Map<String, dynamic>? entity,
    Map<String, dynamic>? catalog,
    Map<String, Map<String, dynamic>>? views,
  }) : entity = entity ?? notebookEntity,
       catalogValue = catalog ?? _labCatalog,
       views = views ?? {_boardView: _boardAst()};

  final Map<String, List<Map<String, dynamic>>> rowsByProjection;
  final Map<String, dynamic> entity;
  final Map<String, dynamic> catalogValue;
  final Map<String, Map<String, dynamic>> views;
  final reads = <String>[];
  final queries = <Map<String, dynamic>>[];
  final watches = <_Watch>[];
  String? opened;

  int get openWatches => watches.where((watch) => !watch.closed).length;

  Set<String> get openProjections => {
    for (final watch in watches)
      if (!watch.closed) watch.query['projection'] as String? ?? '',
  };

  static Map<String, dynamic> get notebookEntity => {
    'id': _notebook,
    'schema': 'lab/notebook@1',
    'heads': 1,
    'deleted': false,
    'writable': true,
    'traits': {
      'std/Titled@1': {'title': '实验台'},
      'std/Context@1': {
        'members': [_ref('log-000')],
      },
      'lab/Board@1': {'subject': '培养皿'},
    },
    'history': <dynamic>[],
  };

  static Map<String, dynamic> get streamShapedEntity => {
    'id': _notebook,
    'schema': 'project/space@1',
    'heads': 1,
    'deleted': false,
    'writable': true,
    'traits': {
      'std/Titled@1': {'title': '合成情景'},
      'std/Context@1': {
        'members': [_ref('feed-000')],
      },
      'project/Stream@1': {
        'subject': '合成主题',
        'tabs': [
          {'label': '记录', 'projection': 'project/feed'},
          {'label': '未解决', 'projection': 'project/open'},
          {'label': '决策', 'projection': 'project/decisions'},
        ],
        'actions': [
          {
            'label': '记下决定',
            'schema': 'mem/note@1',
            'args': {'kind': 'decision'},
            'primary': 'text',
          },
        ],
      },
    },
    'history': <dynamic>[],
  };

  List<Map<String, dynamic>> _dataset(Map<String, dynamic> query) {
    final projection = query['projection'] as String? ?? '';
    final prefix = query['prefix'] as List?;
    final first = prefix != null && prefix.isNotEmpty ? prefix.first : null;
    final want = first is Map ? first[r'$ref'] : first;
    return [
      for (final row in rowsByProjection[projection] ?? const [])
        if (want == null ||
            ((row['value'] as Map)['context'] as Map)[r'$ref'] == want)
          row,
    ];
  }

  Map<String, dynamic> _result(Map<String, dynamic> query) {
    final window = (query['window'] as Map).cast<String, dynamic>();
    final all = _dataset(query);
    if (window['kind'] == 'page') {
      final limit = window['limit'] as int? ?? 40;
      final after = window['after'] as String?;
      final backward = query['direction'] == 'backward';
      var start = 0;
      var end = all.length;
      if (after != null) {
        final index = all.indexWhere((row) => row['key'] == after);
        if (index < 0) {
          return {'rows': <Map<String, dynamic>>[], 'next': null};
        }
        if (backward) {
          end = index;
          start = (index - limit).clamp(0, index);
        } else {
          start = index + 1;
        }
      }
      if (!backward) {
        end = (start + limit).clamp(0, all.length);
      }
      final rows = all.sublist(start, end);
      final next = !backward && end < all.length && rows.isNotEmpty
          ? rows.last['key'] as String
          : null;
      return {'rows': rows, 'next': next};
    }
    final lower = window['lower'] as String?;
    final upper = window['upper'] as String?;
    final lo = lower == null ? 0 : all.indexWhere((row) => row['key'] == lower);
    final hi = upper == null
        ? all.length - 1
        : all.indexWhere((row) => row['key'] == upper);
    if (lo < 0 || hi < lo) {
      return {'rows': <Map<String, dynamic>>[], 'next': null};
    }
    return {'rows': all.sublist(lo, hi + 1), 'next': null};
  }

  WatchFrame _frame(Map<String, dynamic> query) => {
    'type': 'snapshot',
    'snapshot': 's',
    'results': {'main': _result(query)},
  };

  void push(String projection) {
    for (final watch in watches) {
      if (watch.closed) continue;
      if (watch.query['projection'] != projection) continue;
      watch.controller.add(_frame(watch.query));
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
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    final query = (queries['main'] as Map).cast<String, dynamic>();
    queriesRecord(query);
    return {
      'snapshot': 's',
      'results': {'main': _result(query)},
    };
  }

  void queriesRecord(Map<String, dynamic> query) => queries.add(query);

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final query = (queries['main'] as Map).cast<String, dynamic>();
    this.queries.add(query);
    final controller = StreamController<WatchFrame>();
    late final _Watch entry;
    controller.onListen = () {
      scheduleMicrotask(() {
        if (!entry.closed) controller.add(_frame(query));
      });
    };
    controller.onCancel = () {
      entry.closed = true;
    };
    watches.add(entry = _Watch(controller, query));
    return controller.stream;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    reads.add(id);
    if (id == _notebook) return entity;
    return {'id': id, 'error': 'missing'};
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {}

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async =>
      'created';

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
    'revision': _revision,
    'render': views[id] ?? {r'$node': 'text', 'value': id},
  };

  @override
  Future<void> close() async {
    for (final watch in watches) {
      if (watch.closed) continue;
      watch.closed = true;
      await watch.controller.close();
    }
  }
}

const _labCatalog = <String, dynamic>{
  'plugins': <dynamic>[],
  'traits': [
    {'id': 'std/Titled@1'},
    {'id': 'std/HasText@1'},
    {'id': 'std/Context@1'},
    {'id': 'std/Checkable@1'},
    {'id': 'lab/Board@1'},
  ],
  'schemas': [
    {
      'id': 'lab/notebook@1',
      'traits': ['std/Titled@1', 'std/Context@1', 'lab/Board@1'],
    },
    {
      'id': 'lab/entry@1',
      'traits': ['std/Titled@1', 'std/HasText@1'],
    },
  ],
  'projections': [
    {'name': _log},
    {'name': _open},
    {'name': _conclusions},
  ],
  'views': [
    {
      'id': _boardView,
      'plugin': 'lab',
      'revision': _revision,
      'slot': 'root',
      'density': ['page'],
      'label': '实验台账',
      'match': {
        'schema': 'lab/notebook@1',
        'traits': ['std/Context@1'],
      },
    },
  ],
  'issues': <dynamic>[],
};

Map<String, dynamic> _catalogWithViews(List<Map<String, dynamic>> views) => {
  ..._labCatalog,
  'views': views,
};

const _streamShapedCatalog = <String, dynamic>{
  'plugins': <dynamic>[],
  'traits': [
    {'id': 'std/Titled@1'},
    {'id': 'std/HasText@1'},
    {'id': 'std/Context@1'},
    {'id': 'std/Checkable@1'},
    {'id': 'project/Stream@1'},
  ],
  'schemas': [
    {
      'id': 'project/space@1',
      'traits': ['std/Titled@1', 'std/Context@1', 'project/Stream@1'],
    },
    {
      'id': 'mem/note@1',
      'traits': ['std/Titled@1', 'std/HasText@1'],
    },
  ],
  'projections': [
    {'name': 'project/feed'},
    {'name': 'project/open'},
    {'name': 'project/decisions'},
  ],
  'views': <dynamic>[],
  'issues': <dynamic>[],
};

List<Map<String, dynamic>> _logRows(int count) => [
  for (var i = 0; i < count; i++)
    _streamRow(
      id: 'log-${i.toString().padLeft(3, '0')}',
      context: _notebook,
      title: '日志 ${i.toString().padLeft(3, '0')}',
      atMs: 1_800_000_000_000 - i * 1000,
    ),
  _streamRow(
    id: 'other-log',
    context: _other,
    title: '其他台账日志',
    atMs: 1_800_000_000_000,
  ),
];

Future<void> _pump(
  WidgetTester tester,
  _StreamBackend backend, {
  Size size = const Size(420, 780),
  String? pinnedViewId,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  addTearDown(backend.close);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(
        body: LiveEntityPageView(
          backend: backend,
          catalog: backend.catalogValue,
          entityId: _notebook,
          pinnedViewId: pinnedViewId,
          onOpenEntity: (id) => backend.opened = id,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('匹配根视图按标签切换投影，并保持同一上下文前缀', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _log: _logRows(3),
        _open: [
          _streamRow(
            id: 'open-1',
            context: _notebook,
            title: '待核事项',
            atMs: 1_800_000_000_100,
            kind: 'todo',
            done: false,
          ),
        ],
        _conclusions: [
          _streamRow(
            id: 'dec-1',
            context: _notebook,
            title: '一条结论',
            atMs: 1_800_000_000_200,
            kind: 'decision',
          ),
        ],
      },
    );
    await _pump(tester, backend);

    expect(find.text('实验台'), findsOneWidget);
    expect(find.text('日志'), findsOneWidget);
    expect(find.text('待核'), findsOneWidget);
    expect(find.text('结论'), findsOneWidget);
    expect(find.text('日志 000'), findsOneWidget);
    expect(find.text('其他台账日志'), findsNothing);
    expect(find.text('待核事项'), findsNothing);
    expect(backend.openProjections, {_log});

    await tester.tap(find.text('待核'));
    await tester.pumpAndSettle();
    expect(find.text('待核事项'), findsOneWidget);
    expect(find.text('日志 000'), findsNothing);
    expect(backend.opened, isNull);
    expect(backend.openProjections, {_open});

    backend.rowsByProjection[_open] = [
      _streamRow(
        id: 'open-2',
        context: _notebook,
        title: '新的待核',
        atMs: 1_800_000_000_300,
        kind: 'todo',
        done: false,
      ),
      ...backend.rowsByProjection[_open]!,
    ];
    backend.push(_open);
    await tester.pumpAndSettle();
    expect(find.text('新的待核'), findsOneWidget);

    await tester.tap(find.text('结论'));
    await tester.pumpAndSettle();
    expect(find.text('一条结论'), findsOneWidget);
    expect(find.text('待核事项'), findsNothing);
    expect(backend.openProjections, {_conclusions});

    expect(
      backend.queries.every((query) {
        final prefix = query['prefix'];
        return prefix is List &&
            prefix.length == 1 &&
            prefix.first is Map &&
            (prefix.first as Map)[r'$ref'] == _notebook;
      }),
      isTrue,
    );
    expect(backend.reads, everyElement(_notebook));
  });

  testWidgets('匹配根视图保持投影顺序，滚动可越过首窗读取更早页', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _log: _logRows(160),
        _open: const [],
        _conclusions: const [],
      },
    );
    await _pump(tester, backend, size: const Size(390, 720));

    expect(find.text('日志 000'), findsOneWidget);
    expect(find.text('日志 040'), findsNothing);
    final visible = tester
        .widgetList<SynapFrame>(find.byType(SynapFrame))
        .map((frame) => frame.title)
        .where((title) => title.startsWith('日志 '))
        .toList();
    expect(visible, isNotEmpty);
    expect(visible, orderedEquals([...visible]..sort()));

    await tester.scrollUntilVisible(
      find.text('日志 150'),
      400,
      maxScrolls: 120,
      scrollable: find.byType(Scrollable).last,
    );
    await tester.pumpAndSettle();
    expect(find.text('日志 150'), findsOneWidget);
    expect(
      backend.queries.any(
        (query) => (query['window'] as Map)['kind'] == 'span',
      ),
      isTrue,
    );
    expect(
      backend.queries.where((query) => query['projection'] == _log).length,
      greaterThan(1),
    );
  });

  testWidgets('阅读较早记录时新到达不抢走位置，并可回到最新', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _log: _logRows(80),
        _open: const [],
        _conclusions: const [],
      },
    );
    await _pump(tester, backend);

    await tester.scrollUntilVisible(
      find.text('日志 020'),
      300,
      scrollable: find.byType(Scrollable).last,
    );
    await tester.pumpAndSettle();
    expect(find.text('日志 020'), findsOneWidget);
    expect(find.text('日志 000'), findsNothing);

    backend.rowsByProjection[_log] = [
      _streamRow(
        id: 'log-new',
        context: _notebook,
        title: '刚刚写下',
        atMs: 1_800_000_001_000,
      ),
      ..._logRows(80),
    ];
    backend.push(_log);
    await tester.pumpAndSettle();
    expect(find.text('日志 020'), findsOneWidget);
    expect(find.text('刚刚写下'), findsNothing);
    expect(find.text('回到最新'), findsOneWidget);

    await tester.tap(find.text('回到最新'));
    await tester.pumpAndSettle();
    expect(find.text('刚刚写下'), findsOneWidget);
  });

  testWidgets('离开匹配根视图后取消订阅', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _log: _logRows(2),
        _open: const [],
        _conclusions: const [],
      },
    );
    await _pump(tester, backend);
    expect(backend.openWatches, greaterThan(0));

    await tester.pumpWidget(
      MaterialApp(
        theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
        home: const Scaffold(body: SizedBox.shrink()),
      ),
    );
    await tester.pumpAndSettle();
    expect(backend.openWatches, 0);
  });

  testWidgets('旧 project/Stream@1 数据在没有匹配视图时不进入标签模式也不订阅', (tester) async {
    final backend = _StreamBackend(
      entity: _StreamBackend.streamShapedEntity,
      catalog: _streamShapedCatalog,
      views: const {},
      rowsByProjection: {
        'project/feed': [
          _streamRow(
            id: 'feed-000',
            context: _notebook,
            title: '记录 000',
            atMs: 1_800_000_000_000,
          ),
        ],
        'project/open': const [],
        'project/decisions': const [],
      },
    );
    await _pump(tester, backend);

    expect(find.text('合成情景'), findsOneWidget);
    expect(find.text('记录 000'), findsNothing);
    expect(backend.openWatches, 0);
    expect(
      backend.queries.where(
        (query) =>
            query['projection'] == 'project/feed' ||
            query['projection'] == 'project/open' ||
            query['projection'] == 'project/decisions',
      ),
      isEmpty,
    );
  });

  testWidgets('固定另一普通根视图时不进入标签模式', (tester) async {
    final backend = _StreamBackend(
      catalog: _catalogWithViews([
        _viewIndex(id: _boardView, label: '实验台账', schema: 'lab/notebook@1'),
        _viewIndex(id: _plainView, label: '普通笔记', schema: 'lab/notebook@1'),
      ]),
      views: {_boardView: _boardAst(), _plainView: _plainAst()},
      rowsByProjection: {
        _log: _logRows(2),
        _open: const [],
        _conclusions: const [],
      },
    );
    await _pump(tester, backend, pinnedViewId: _plainView);

    expect(find.text('普通根视图'), findsOneWidget);
    expect(find.text('日志 000'), findsNothing);
    expect(find.text('待核'), findsNothing);
    expect(backend.openWatches, 0);
  });

  testWidgets('普通根容器继续用字符串 id 作为前缀', (tester) async {
    final backend = _StreamBackend(
      catalog: _catalogWithViews([
        _viewIndex(
          id: _stringPrefixView,
          label: '普通前缀',
          schema: 'lab/notebook@1',
        ),
      ]),
      views: {_stringPrefixView: _stringPrefixAst()},
      rowsByProjection: {
        _log: _logRows(2),
        _open: const [],
        _conclusions: const [],
      },
    );
    await _pump(tester, backend);

    expect(find.text('日志 000'), findsOneWidget);
    expect(
      backend.queries.every((query) {
        final prefix = query['prefix'];
        return prefix is List &&
            prefix.length == 1 &&
            prefix.first == _notebook;
      }),
      isTrue,
    );
  });
}
