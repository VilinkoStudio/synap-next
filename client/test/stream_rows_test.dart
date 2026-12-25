import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/store/range_store.dart';

typedef _Watch = ({
  Map<String, dynamic> queries,
  StreamController<WatchFrame> controller,
});

class _StreamBackend extends Fake implements SynapBackend {
  _StreamBackend({
    required this.rows,
    this.attachments = const {},
    this.catalogValue = _catalog,
    this.holdAttachments = false,
  });

  List<Map<String, dynamic>> rows;
  Map<String, List<Map<String, dynamic>>> attachments;
  final Map<String, dynamic> catalogValue;
  final bool holdAttachments;
  final hydrated = <String>[];
  String? entityBody;
  final writes = <Map<String, dynamic>>[];
  final watches = <_Watch>[];
  final held = <_Watch>[];

  Map<String, dynamic> _page(List<Map<String, dynamic>> rows) => {
    'rows': rows,
    'next': null,
  };

  Map<String, dynamic> _results(Map<String, dynamic> queries) {
    final results = <String, dynamic>{};
    for (final entry in queries.entries) {
      final query = entry.value is Map ? entry.value as Map : const {};
      final projection = query['projection'];
      if (projection == 'std/attachments') {
        final prefix = query['prefix'];
        final subject =
            prefix is List && prefix.isNotEmpty && prefix.first is Map
            ? (prefix.first as Map)[r'$ref']
            : null;
        results[entry.key] = _page(
          subject is String ? attachments[subject] ?? const [] : const [],
        );
      } else {
        results[entry.key] = _page(rows);
      }
    }
    return {'type': 'snapshot', 'results': results};
  }

  bool _isAttachmentWatch(Map<String, dynamic> queries) => queries.values.any(
    (query) => query is Map && query['projection'] == 'std/attachments',
  );

  void emitAttachments() {
    for (final watch in held) {
      if (!watch.controller.isClosed) {
        watch.controller.add(_results(watch.queries));
      }
    }
    held.clear();
  }

  void emitMain() {
    for (final watch in watches) {
      if (!_isAttachmentWatch(watch.queries) && !watch.controller.isClosed) {
        watch.controller.add(_results(watch.queries));
      }
    }
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    late final StreamController<WatchFrame> controller;
    late final _Watch entry;
    controller = StreamController<WatchFrame>(
      onListen: () {
        if (holdAttachments && _isAttachmentWatch(queries)) {
          held.add(entry);
          return;
        }
        controller.add(_results(queries));
      },
    );
    entry = (queries: queries, controller: controller);
    watches.add(entry);
    return controller.stream;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    hydrated.add(id);
    return {
      'id': id,
      'heads': 1,
      'traits': {
        'std/Checkable@1': {'done': false},
        if (entityBody != null) 'std/HasText@1': {'body': entityBody},
      },
    };
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    writes.add({'id': id, 'trait': trait, 'method': method, 'args': args});
  }

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
    'revision': 'r-$id',
    'render': {r'$node': 'text', 'value': 'MATCHED $id'},
  };

  @override
  Future<void> close() async {
    for (final watch in watches) {
      await watch.controller.close();
    }
  }
}

const _catalog = <String, dynamic>{
  'projections': [
    {'name': 'std/attachments'},
  ],
  'views': <dynamic>[],
};

Map<String, dynamic> _ref(String id) => {r'$ref': id};

Map<String, dynamic> _streamRow({
  required String id,
  required String context,
  String? title,
  String? excerpt,
  String schema = 'std/record@1',
  Map<String, dynamic>? traits,
  String? previous,
  String? source,
  String? subject,
  bool? done,
}) => {
  'id': _ref(id),
  'context': _ref(context),
  'at_ms': 1,
  'schema': schema,
  'title': ?title,
  'excerpt': ?excerpt,
  'traits':
      traits ??
      {
        if (title != null) 'std/Titled@1': {'title': title},
        if (excerpt != null) 'std/HasText@1': {'body': excerpt},
        if (done != null) 'std/Checkable@1': {'done': done},
      },
  if (previous != null) 'previous': _ref(previous),
  if (source != null) 'source': _ref(source),
  if (subject != null) 'subject': _ref(subject),
};

Map<String, dynamic> _attachment(String id, String subject, String title) => {
  'key': id,
  'value': {
    'id': _ref(id),
    'subject': _ref(subject),
    'schema': 'synap.workspace/todo@1',
    'title': title,
    'done': false,
  },
};

Future<void> _pump(WidgetTester tester, Widget child) async {
  tester.view.physicalSize = const Size(900, 1400);
  tester.view.devicePixelRatio = 1;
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

void main() {
  testWidgets('流式行不整实体水合，展示 Trait 勾选和直接挂载', (tester) async {
    final backend = _StreamBackend(
      rows: [
        {
          'key': 'n1',
          'value': _streamRow(
            id: 'note-1',
            context: 'space-1',
            title: '决策草稿',
            excerpt: '这是一段未加样式、需要完整阅读的摘录。\n第二行也要看见。',
            done: false,
            previous: 'note-0',
            source: 'doc-1',
          ),
        },
      ],
      attachments: {
        'note-1': [_attachment('todo-1', 'note-1', '跟进待办')],
      },
    );
    addTearDown(backend.close);
    final store = RangeStore(backend: backend, projection: 'project/feed')
      ..start();
    addTearDown(store.dispose);
    final opened = <String>[];
    await _pump(
      tester,
      ListenableBuilder(
        listenable: store,
        builder: (_, _) => LiveProjectionView(
          store: store,
          catalog: backend.catalogValue,
          lens: 'row',
          onOpenEntity: opened.add,
        ),
      ),
    );

    expect(backend.hydrated, isEmpty);
    expect(find.text('决策草稿'), findsOneWidget);
    expect(find.textContaining('这是一段未加样式、需要完整阅读的摘录。'), findsOneWidget);
    expect(find.textContaining('第二行也要看见。'), findsOneWidget);
    expect(find.byTooltip('标记完成'), findsOneWidget);
    expect(find.text('跟进待办'), findsOneWidget);
    expect(find.text('上一条'), findsOneWidget);
    expect(find.text('关联资料'), findsOneWidget);
    expect(find.byTooltip('记录操作'), findsOneWidget);
    expect(find.text('接着写'), findsNothing);
    expect(find.text('添加待办'), findsNothing);

    final attachmentWatches = backend.watches.where(
      (watch) => watch.queries.values.any(
        (query) => query is Map && query['projection'] == 'std/attachments',
      ),
    );
    expect(attachmentWatches, hasLength(1));
    expect(attachmentWatches.single.queries.length, 1);
    expect((attachmentWatches.single.queries.values.single as Map)['prefix'], [
      _ref('note-1'),
    ]);

    await tester.tap(find.byTooltip('标记完成'));
    await tester.pumpAndSettle();
    expect(backend.writes, [
      {
        'id': 'note-1',
        'trait': 'std/Checkable@1',
        'method': 'set_done',
        'args': {'done': true},
      },
    ]);
    expect(backend.hydrated, isEmpty);

    await tester.tap(find.text('上一条'));
    await tester.tap(find.text('关联资料'));
    expect(opened, ['note-0', 'doc-1']);
    expect(tester.takeException(), isNull);
  });

  testWidgets('同一段字，凭证据决定按 Markdown 读、照字面读，还是按需读全文', (tester) async {
    final long = '# 雪\n\n${List.generate(60, (i) => '第 $i 段').join('\n\n')}';
    final backend = _StreamBackend(
      rows: [
        for (final (id, row) in [
          ('body', _streamRow(id: 'body', context: 's', excerpt: '今天**下雪**')),
          ('long', _streamRow(id: 'long', context: 's', excerpt: long)),
          (
            'cut',
            {
              ..._streamRow(id: 'cut', context: 's', title: '# 摘录'),
              'excerpt': '```\n半截 **围栏',
            },
          ),
        ])
          {'key': id, 'value': row},
      ],
    );
    addTearDown(backend.close);
    final store = RangeStore(backend: backend, projection: 'any/rows')..start();
    addTearDown(store.dispose);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: store,
        builder: (_, _) => LiveProjectionView(
          store: store,
          catalog: backend.catalogValue,
          lens: 'row',
          onOpenEntity: (_) {},
        ),
      ),
    );
    expect(find.text('今天下雪'), findsOneWidget, reason: '完整正文直接读，标记不露出来');
    expect(find.text('雪'), findsOneWidget);
    expect(find.text('第 59 段'), findsNothing, reason: '长文先放开头');
    expect(find.text('# 摘录'), findsOneWidget, reason: '标题照字面');
    expect(find.text('```\n半截 **围栏'), findsOneWidget, reason: '摘录照字面');
    expect(backend.hydrated, isEmpty);

    backend.entityBody = '```\n半截 **围栏\n```\n\n后半篇';
    await tester.ensureVisible(find.text('展开全文').last);
    await tester.tap(find.text('展开全文').last);
    await tester.pumpAndSettle();
    expect(backend.hydrated, ['cut'], reason: '只读人点开的那一条');
    expect(find.text('半截 **围栏'), findsOneWidget);
    expect(find.text('后半篇'), findsOneWidget);
    expect(find.text('# 摘录'), findsOneWidget);
    await tester.ensureVisible(find.text('展开全文').first);
    await tester.tap(find.text('展开全文').first);
    await tester.pumpAndSettle();
    expect(find.text('第 59 段', skipOffstage: false), findsOneWidget);
    expect(backend.hydrated, ['cut']);
    expect(tester.takeException(), isNull);
  });

  testWidgets('无匹配视图时回落到默认可读卡片，时间线行不走流式挂载', (tester) async {
    final backend = _StreamBackend(
      rows: [
        {
          'key': 'plain',
          'value': _streamRow(
            id: 'note-2',
            context: 'space-1',
            excerpt: '没有标题时仍应完整读到这段摘录',
          ),
        },
      ],
    );
    addTearDown(backend.close);
    final store = RangeStore(backend: backend, projection: 'custom/stream')
      ..start();
    addTearDown(store.dispose);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: store,
        builder: (_, _) => LiveProjectionView(
          store: store,
          catalog: backend.catalogValue,
          lens: 'card',
          onOpenEntity: (_) {},
        ),
      ),
    );
    expect(find.textContaining('没有标题时仍应完整读到这段摘录'), findsWidgets);
    expect(backend.hydrated, isEmpty);

    final timeline = _StreamBackend(
      rows: [
        {
          'key': 't1',
          'value': {'id': _ref('old-id'), 'title': '时间线记录', 'at_ms': 1},
        },
      ],
    );
    addTearDown(timeline.close);
    final timelineStore = RangeStore(
      backend: timeline,
      projection: 'sys/timeline',
    )..start();
    addTearDown(timelineStore.dispose);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: timelineStore,
        builder: (_, _) => LiveProjectionView(
          store: timelineStore,
          catalog: timeline.catalogValue,
          lens: 'row',
          onOpenEntity: (_) {},
        ),
      ),
    );
    expect(find.text('时间线记录'), findsOneWidget);
    expect(find.byTooltip('记录操作'), findsNothing);
    expect(
      timeline.watches.where(
        (watch) => watch.queries.values.any(
          (query) => query is Map && query['projection'] == 'std/attachments',
        ),
      ),
      isEmpty,
    );
    expect(timeline.hydrated, isEmpty);
  });

  testWidgets('可见行成组订阅挂载，迟到帧不能写到新行上', (tester) async {
    final backend = _StreamBackend(
      holdAttachments: true,
      rows: [
        {
          'key': 'a',
          'value': _streamRow(id: 'note-a', context: 'space-1', title: '旧行'),
        },
        {
          'key': 'b',
          'value': _streamRow(id: 'note-b', context: 'space-1', title: '同行'),
        },
      ],
      attachments: {
        'note-a': [_attachment('todo-a', 'note-a', '旧挂载')],
        'note-b': [_attachment('todo-b', 'note-b', '同行挂载')],
        'note-c': [_attachment('todo-c', 'note-c', '新挂载')],
      },
    );
    addTearDown(backend.close);
    final store = RangeStore(backend: backend, projection: 'project/feed')
      ..start();
    addTearDown(store.dispose);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: store,
        builder: (_, _) => LiveProjectionView(
          store: store,
          catalog: backend.catalogValue,
          lens: 'row',
          onOpenEntity: (_) {},
        ),
      ),
    );
    expect(find.text('旧行'), findsOneWidget);
    expect(find.text('旧挂载'), findsNothing);
    final grouped = backend.held.single.queries;
    expect(grouped.length, 2);
    expect(grouped.values.map((query) => (query as Map)['prefix']).toSet(), {
      [_ref('note-a')],
      [_ref('note-b')],
    });

    backend.rows = [
      {
        'key': 'c',
        'value': _streamRow(id: 'note-c', context: 'space-1', title: '新行'),
      },
    ];
    backend.emitMain();
    await tester.pumpAndSettle();
    expect(find.text('新行'), findsOneWidget);
    expect(find.text('旧行'), findsNothing);

    backend.emitAttachments();
    await tester.pumpAndSettle();
    expect(find.text('旧挂载'), findsNothing);
    expect(find.text('同行挂载'), findsNothing);
    expect(find.text('新挂载'), findsOneWidget);
    expect(backend.hydrated, isEmpty);
    expect(tester.takeException(), isNull);
  });

  testWidgets('实际 schema/traits 仍匹配投影槽位视图', (tester) async {
    final backend = _StreamBackend(
      catalogValue: {
        'projections': [
          {'name': 'std/attachments'},
        ],
        'views': [
          {
            'id': 'note-title',
            'slot': 'title',
            'density': ['card'],
            'match': {
              'schema': 'std/record@1',
              'traits': ['std/Titled@1'],
            },
          },
        ],
      },
      rows: [
        {
          'key': 'n1',
          'value': _streamRow(
            id: 'note-1',
            context: 'space-1',
            title: '原始标题',
            excerpt: '卡片摘录保持可读',
          ),
        },
      ],
    );
    addTearDown(backend.close);
    final store = RangeStore(backend: backend, projection: 'any/rows')..start();
    addTearDown(store.dispose);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: store,
        builder: (_, _) => LiveProjectionView(
          store: store,
          catalog: backend.catalogValue,
          lens: 'row',
          onOpenEntity: (_) {},
        ),
      ),
    );
    expect(find.text('MATCHED note-title'), findsOneWidget);
    expect(find.text('卡片摘录保持可读'), findsOneWidget);
    expect(backend.hydrated, isEmpty);
  });
}
