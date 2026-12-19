import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/scene/synap_frame.dart';

const _space = 'space-1';
const _other = 'space-2';
const _feed = 'project/feed';
const _open = 'project/open';
const _decisions = 'project/decisions';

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
    'schema': 'mem/note@1',
    'title': title,
    'excerpt': title,
    'traits': {
      'std/Titled@1': {'title': title},
      'std/HasText@1': {'body': title},
      if (done != null) 'std/Checkable@1': {'done': done},
    },
  },
};

class _Watch {
  _Watch(this.controller, this.query);
  final StreamController<WatchFrame> controller;
  final Map<String, dynamic> query;
  bool closed = false;
}

class _StreamBackend extends SynapBackend {
  _StreamBackend({required this.rowsByProjection});

  final Map<String, List<Map<String, dynamic>>> rowsByProjection;
  final reads = <String>[];
  final queries = <Map<String, dynamic>>[];
  final watches = <_Watch>[];
  String? opened;

  int get openWatches => watches.where((watch) => !watch.closed).length;

  Map<String, dynamic> get spaceEntity => {
    'id': _space,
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
          {'label': '记录', 'projection': _feed},
          {'label': '未解决', 'projection': _open},
          {'label': '决策', 'projection': _decisions},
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
    final want = prefix != null && prefix.isNotEmpty && prefix.first is Map
        ? (prefix.first as Map)[r'$ref']
        : null;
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
  Future<Map<String, dynamic>> catalog() async => _catalog;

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
    if (id == _space) return spaceEntity;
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
    'revision': 'r',
    'render': {r'$node': 'text', 'value': id},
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

const _catalog = <String, dynamic>{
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
    {'name': _feed},
    {'name': _open},
    {'name': _decisions},
  ],
  'views': <dynamic>[],
  'issues': <dynamic>[],
};

List<Map<String, dynamic>> _feedRows(int count) => [
  for (var i = 0; i < count; i++)
    _streamRow(
      id: 'feed-${i.toString().padLeft(3, '0')}',
      context: _space,
      title: '记录 ${i.toString().padLeft(3, '0')}',
      atMs: 1_800_000_000_000 - i * 1000,
    ),
  _streamRow(
    id: 'other-feed',
    context: _other,
    title: '其他情景记录',
    atMs: 1_800_000_000_000,
  ),
];

Future<void> _pump(
  WidgetTester tester,
  _StreamBackend backend, {
  Size size = const Size(420, 780),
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
          catalog: _catalog,
          entityId: _space,
          onOpenEntity: (id) => backend.opened = id,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('情景流按标签切换投影，并保持同一上下文前缀', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _feed: _feedRows(3),
        _open: [
          _streamRow(
            id: 'open-1',
            context: _space,
            title: '未解决事项',
            atMs: 1_800_000_000_100,
            kind: 'todo',
            done: false,
          ),
        ],
        _decisions: [
          _streamRow(
            id: 'dec-1',
            context: _space,
            title: '一条决策',
            atMs: 1_800_000_000_200,
            kind: 'decision',
          ),
        ],
      },
    );
    await _pump(tester, backend);

    expect(find.text('合成情景'), findsOneWidget);
    expect(find.text('记录'), findsOneWidget);
    expect(find.text('未解决'), findsOneWidget);
    expect(find.text('决策'), findsOneWidget);
    expect(find.text('记录 000'), findsOneWidget);
    expect(find.text('其他情景记录'), findsNothing);
    expect(find.text('未解决事项'), findsNothing);

    await tester.tap(find.text('未解决'));
    await tester.pumpAndSettle();
    expect(find.text('未解决事项'), findsOneWidget);
    expect(find.text('记录 000'), findsNothing);
    expect(backend.opened, isNull);

    backend.rowsByProjection[_open] = [
      _streamRow(
        id: 'open-2',
        context: _space,
        title: '新的未解决',
        atMs: 1_800_000_000_300,
        kind: 'todo',
        done: false,
      ),
      ...backend.rowsByProjection[_open]!,
    ];
    backend.push(_open);
    await tester.pumpAndSettle();
    expect(find.text('新的未解决'), findsOneWidget);

    await tester.tap(find.text('决策'));
    await tester.pumpAndSettle();
    expect(find.text('一条决策'), findsOneWidget);
    expect(find.text('未解决事项'), findsNothing);

    expect(
      backend.queries.every((query) {
        final prefix = query['prefix'];
        return prefix is List &&
            prefix.length == 1 &&
            prefix.first is Map &&
            (prefix.first as Map)[r'$ref'] == _space;
      }),
      isTrue,
    );
    expect(backend.reads, everyElement(_space));
  });

  testWidgets('情景流保持投影顺序，滚动可越过首窗读取更早页', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _feed: _feedRows(160),
        _open: const [],
        _decisions: const [],
      },
    );
    await _pump(tester, backend, size: const Size(390, 720));

    expect(find.text('记录 000'), findsOneWidget);
    expect(find.text('记录 040'), findsNothing);
    final visible = tester
        .widgetList<SynapFrame>(find.byType(SynapFrame))
        .map((frame) => frame.title)
        .where((title) => title.startsWith('记录 '))
        .toList();
    expect(visible, isNotEmpty);
    expect(visible, orderedEquals([...visible]..sort()));

    await tester.scrollUntilVisible(
      find.text('记录 150'),
      400,
      maxScrolls: 120,
      scrollable: find.byType(Scrollable).last,
    );
    await tester.pumpAndSettle();
    expect(find.text('记录 150'), findsOneWidget);
    expect(
      backend.queries.any(
        (query) => (query['window'] as Map)['kind'] == 'span',
      ),
      isTrue,
    );
    expect(
      backend.queries.where((query) => query['projection'] == _feed).length,
      greaterThan(1),
    );
  });

  testWidgets('阅读较早记录时新到达不抢走位置，并可回到最新', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _feed: _feedRows(80),
        _open: const [],
        _decisions: const [],
      },
    );
    await _pump(tester, backend);

    await tester.scrollUntilVisible(
      find.text('记录 020'),
      300,
      scrollable: find.byType(Scrollable).last,
    );
    await tester.pumpAndSettle();
    expect(find.text('记录 020'), findsOneWidget);
    expect(find.text('记录 000'), findsNothing);

    backend.rowsByProjection[_feed] = [
      _streamRow(
        id: 'feed-new',
        context: _space,
        title: '刚刚写下',
        atMs: 1_800_000_001_000,
      ),
      ..._feedRows(80),
    ];
    backend.push(_feed);
    await tester.pumpAndSettle();
    expect(find.text('记录 020'), findsOneWidget);
    expect(find.text('刚刚写下'), findsNothing);
    expect(find.text('回到最新'), findsOneWidget);

    await tester.tap(find.text('回到最新'));
    await tester.pumpAndSettle();
    expect(find.text('刚刚写下'), findsOneWidget);
  });

  testWidgets('离开情景流后取消订阅', (tester) async {
    final backend = _StreamBackend(
      rowsByProjection: {
        _feed: _feedRows(2),
        _open: const [],
        _decisions: const [],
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
}
