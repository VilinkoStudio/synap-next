import 'dart:async';

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/host_containers.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/scene/view_types.dart';
import 'package:synap_client/scene/synap_frame.dart';
import 'package:synap_client/store/range_store.dart';

WindowRow _row(String key, Map value) => WindowRow(key: key, value: value);

Widget _frame(WindowRow row, Density density) =>
    SynapFrame(density: density, title: row.key);

Future<void> _pump(
  WidgetTester tester,
  Widget body, {
  double width = 800,
  PlatformStyle style = PlatformStyle.web,
  Brightness brightness = Brightness.light,
  bool settle = true,
}) async {
  await tester.binding.setSurfaceSize(Size(width, 750));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(style, brightness),
      home: adw.AdwTheme(
        data: buildSynapAdwTheme(brightness),
        child: Scaffold(body: body),
      ),
    ),
  );
  if (settle) await tester.pumpAndSettle();
}

void main() {
  testWidgets('窄屏切换菜单提供四种 Lens 并回传持久化用的键', (tester) async {
    final selected = <String>[];
    await _pump(
      tester,
      Align(
        alignment: Alignment.topRight,
        child: HostLensMenu(value: 'row', onChanged: selected.add),
      ),
      width: 320,
    );
    await tester.tap(find.byTooltip('切换视角'));
    await tester.pumpAndSettle();
    for (final label in ['列表', '卡片', '时间线', '看板']) {
      expect(find.text(label), findsOneWidget);
    }
    await tester.tap(find.widgetWithText(CheckedPopupMenuItem<String>, '看板'));
    await tester.pumpAndSettle();
    expect(selected, ['kanban']);
    expect(tester.takeException(), isNull);
  });

  testWidgets('时间线按本地日期连续分段，只折叠相邻短项并原位展开', (tester) async {
    final now = DateTime.now();
    final today = now.millisecondsSinceEpoch;
    final yesterday = DateTime(
      now.year,
      now.month,
      now.day - 1,
      12,
    ).millisecondsSinceEpoch;
    final older = DateTime(now.year - 1, 4, 5).millisecondsSinceEpoch;
    final same = {'at_ms': today, 'kind': '笔记'};
    final rows = [
      for (var i = 1; i <= 4; i++) _row('记录$i', same),
      _row('长文', {...same, 'body': '很长的正文' * 40}),
      _row('穿插前', same),
      _row('昨日一项', {
        'at_ms': 'invalid',
        'at': {
          r'$hlc': [yesterday, 0, 0],
        },
        'created_at_ms': today,
      }),
      _row('穿插后', same),
      _row('旧记录', {
        'at': {r'$hlc': []},
        'created_at_ms': older,
      }),
      _row('无日期', {'at_ms': 8640000000000001}),
    ];
    await _pump(
      tester,
      HostContainer(lens: HostLens.timeline, rows: rows, buildRow: _frame),
    );
    expect(find.text('今天'), findsNWidgets(2));
    expect(find.text('昨天'), findsOneWidget);
    expect(find.text('${now.year - 1} 年 04 月'), findsOneWidget);
    expect(find.text('未标注时间'), findsOneWidget);
    expect(find.text('记录3'), findsNothing);
    expect(find.text('记录4'), findsNothing);
    final expand = find.text('+2 条同类记录 · 展开');
    await tester.tap(expand);
    await tester.pumpAndSettle();
    final visible = tester.widgetList<SynapFrame>(find.byType(SynapFrame));
    expect(visible.map((item) => item.title), rows.map((r) => r.key));
    expect(visible.every((item) => item.density == Density.row), isTrue);
    await tester.tap(find.text('收起同类记录'));
    await tester.pumpAndSettle();
    expect(expand, findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('看板按 status 或 done 分列，保留空值，拦住重复操作并回显错误', (tester) async {
    final rows = [
      _row('甲', {'status': '开始', 'done': false}),
      _row('乙', {'status': '结束', 'done': true}),
      _row('丙', {'status': '开始'}),
    ];
    final pending = Completer<void>();
    var writes = 0;
    await _pump(
      tester,
      HostContainer(
        lens: HostLens.kanban,
        rows: rows,
        buildRow: _frame,
        rowAction: (row, field) => row.key == '甲' && field == 'done'
            ? (
                entityId: row.key,
                quickLabel: '标记完成',
                moveTo: (Object next) {
                  writes++;
                  return pending.future;
                },
              )
            : null,
      ),
      width: 1050,
    );
    expect(find.text('按字段分列 · status'), findsOneWidget);
    expect(find.text('开始'), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('甲')).dx,
      tester.getTopLeft(find.text('丙')).dx,
    );
    await tester.tap(find.byTooltip('按字段分列'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(CheckedPopupMenuItem<String>, 'done'));
    await tester.pumpAndSettle();
    expect(find.text('按字段分列 · done'), findsOneWidget);
    expect(find.text('未设置'), findsOneWidget);
    expect(find.text('true'), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('甲')).dx,
      lessThan(tester.getTopLeft(find.text('丙')).dx),
    );
    expect(
      tester
          .widgetList<SynapFrame>(find.byType(SynapFrame))
          .every((item) => item.density == Density.card),
      isTrue,
    );
    await tester.tap(find.text('标记完成'));
    await tester.tap(find.text('标记完成'));
    expect(writes, 1);
    pending.completeError(StateError('写入被拒绝'));
    await tester.pumpAndSettle();
    expect(find.textContaining('写入被拒绝'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('没有分列字段时可切回列表或卡片', (tester) async {
    final choices = <HostLens>[];
    await _pump(
      tester,
      HostContainer(
        lens: HostLens.kanban,
        rows: [
          for (var i = 0; i < 9; i++) _row('$i', {'status': '相同', 'tag': '$i'}),
        ],
        buildRow: _frame,
        onLensChanged: choices.add,
      ),
      width: 320,
    );
    expect(find.text('当前窗口没有适合分列的字段'), findsOneWidget);
    for (final label in ['列表', '卡片']) {
      await tester.tap(find.text(label));
    }
    expect(choices, [HostLens.row, HostLens.card]);
  });

  testWidgets('瀑布流在 560 / 900 切换列数并使用统一卡片间距', (tester) async {
    final rows = [for (var i = 0; i < 6; i++) _row('卡片$i', {})];
    for (final (width, count) in [
      (320.0, 1),
      (559.0, 1),
      (560.0, 2),
      (899.0, 2),
      (900.0, 3),
    ]) {
      await _pump(
        tester,
        HostContainer(lens: HostLens.card, rows: rows, buildRow: _frame),
        width: width,
      );
      final cards = find.byType(SynapFrame);
      expect(cards, findsNWidgets(6));
      final rects = [for (var i = 0; i < 6; i++) tester.getRect(cards.at(i))];
      final columns = rects.map((rect) => rect.left).toSet();
      expect(columns.length, count);
      final gap = SynapTokens.of(tester.element(cards.first)).gap(SynapGap.sm);
      for (final x in columns) {
        final column = rects.where((rect) => rect.left == x).toList();
        expect(column.length, 6 ~/ count);
        expect(column[1].top - column.first.bottom, closeTo(gap, .01));
      }
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('瀑布流接近底部沿同一窗口游标预读，并用 span 快照替换', (tester) async {
    final backend = _PagedBackend();
    final session = LiveSessionController(
      initialNodeUrl: '',
      initialMode: BackendMode.localFfi,
      autoConnect: false,
    );
    final store = RangeStore(backend: backend, projection: 'cards')..start();
    addTearDown(store.dispose);
    addTearDown(session.dispose);
    await _pump(
      tester,
      ListenableBuilder(
        listenable: store,
        builder: (_, _) => LiveProjectionView(
          session: session,
          store: store,
          previewBackend: backend,
          projection: 'cards',
          lens: 'card',
        ),
      ),
      width: 360,
      settle: false,
    );
    await tester.pump();
    expect(find.byTooltip('加载更多'), findsOneWidget);
    final view = tester.widget<SingleChildScrollView>(
      find.byType(SingleChildScrollView),
    );
    view.controller!.jumpTo(view.controller!.position.maxScrollExtent - 250);
    await tester.pumpAndSettle();
    expect(backend.after, ['cursor-20']);
    expect(store.rows.last.key, 'card-20');
    expect(find.byTooltip('加载更多'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  for (final lens in ['timeline', 'card', 'waterfall', 'kanban', 'list']) {
    testWidgets('ui.container $lens 在父列表内复用匹配器，ui.open 收到覆盖行的实体 ID', (
      tester,
    ) async {
      final backend = _Backend(lens);
      final session = LiveSessionController(
        initialNodeUrl: '',
        initialMode: BackendMode.localFfi,
        autoConnect: false,
      );
      final store = RangeStore(backend: backend, projection: 'parent')..start();
      addTearDown(store.dispose);
      addTearDown(session.dispose);
      final opened = <String>[];
      final density = HostLens.parse(lens).density.name;
      await _pump(
        tester,
        LiveProjectionView(
          session: session,
          projection: 'parent',
          lens: 'row',
          store: store,
          previewBackend: backend,
          previewCatalog: {
            'views': [
              {
                'id': 'parent-view',
                'slot': 'root',
                'density': ['row'],
                'match': {'projection': 'parent'},
              },
              {
                'id': 'item-view',
                'slot': 'root',
                'density': [density],
                'match': {
                  'traits': ['example/Titled@1'],
                },
              },
            ],
          },
          onOpenEntity: opened.add,
        ),
        width: 360,
      );
      final embedded = tester
          .widgetList<HostContainer>(find.byType(HostContainer))
          .singleWhere((c) => c.embedded);
      expect(embedded.lens, HostLens.parse(lens));
      if (lens == 'timeline') expect(find.text('未标注时间'), findsOneWidget);
      await tester.tap(find.text('打开子项'));
      await tester.pumpAndSettle();
      expect(opened, ['entity-1']);
      expect(backend.readIds, isEmpty);
      if (lens == 'kanban') {
        await tester.tap(find.text('标记完成'));
        await tester.pumpAndSettle();
        expect(backend.readIds, ['entity-1']);
        expect(backend.writes, [
          ('entity-1', 'std/Checkable@1', 'set_done', true),
        ]);
      } else {
        await tester.tap(find.text('另一项'));
        await tester.pumpAndSettle();
        expect(opened.last, 'plain-id');
      }
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('同一来源只订阅一次；改名只改预览，写入和导航仍属于 B', (tester) async {
    final backend = _TodoBackend();
    final session = LiveSessionController(
      initialNodeUrl: '',
      initialMode: BackendMode.localFfi,
      autoConnect: false,
    );
    final store = RangeStore(
      backend: backend,
      projection: 'synap.workspace/todos',
    );
    addTearDown(store.dispose);
    addTearDown(session.dispose);
    final opened = <String>[];
    store.rows.addAll([
      for (final id in ['B', 'C'])
        _row(id, {
          'id': {r'$ref': id},
          'subject': {r'$ref': 'A'},
          'done': false,
        }),
    ]);
    await _pump(
      tester,
      LiveProjectionView(
        session: session,
        projection: store.projection,
        lens: 'row',
        store: store,
        previewBackend: backend,
        previewCatalog: const {
          'projections': [
            {'name': 'synap.workspace/previews'},
          ],
        },
        onOpenEntity: opened.add,
      ),
      width: 320,
    );
    expect(backend.queries.values.single['prefix'], [
      {r'$ref': 'A'},
    ]);
    backend.cover('原文第一行');
    await tester.pumpAndSettle();
    expect(find.text('原文第一行'), findsNWidgets(2));
    expect(backend.readIds, isEmpty);
    await tester.tap(find.text('打开来源').first);
    await tester.tap(find.text('原文第一行').first);
    expect(opened, ['A', 'B']);
    await tester.tap(find.byTooltip('标记完成').first);
    await tester.pumpAndSettle();
    expect(backend.writes, [('B', 'std/Checkable@1', 'set_done', true)]);
    backend.cover('新标题');
    await tester.pumpAndSettle();
    expect(find.text('新标题'), findsNWidgets(2));
    expect(find.text('原文第一行'), findsNothing);
    backend.cover(null);
    await tester.pumpAndSettle();
    expect(find.text('来源暂无预览'), findsNWidgets(2));
    expect(find.text('打开来源'), findsNWidgets(2));
    await tester.pumpWidget(const SizedBox.shrink());
    expect(backend.frames.hasListener, isFalse);
    unawaited(backend.frames.close());
  });

  testWidgets('同一份覆盖值按布局匹配，空值和同名字段不能冒充 Trait', (tester) async {
    final backend = _ViewBackend();
    final session = LiveSessionController(
      initialNodeUrl: '',
      initialMode: BackendMode.localFfi,
      autoConnect: false,
    );
    final store = RangeStore(backend: backend, projection: 'example/shelf');
    addTearDown(session.dispose);
    addTearDown(store.dispose);
    store.rows.addAll([
      _row('1', {
        'id': {r'$ref': 'A'},
        'title': '普通标题',
        'traits': {
          'example/Book@1': {'name': '真正书名'},
        },
      }),
      _row('2', {
        'title': '失败行',
        'traits': {
          'example/Book@1': {'error': '不可用'},
        },
      }),
      _row('3', {
        'id': 'text',
        'title': '仅同名字段',
        'done': false,
        'name': '伪造书名',
      }),
    ]);
    final opened = <String>[];
    Future<void> show(String lens) => _pump(
      tester,
      LiveProjectionView(
        session: session,
        projection: store.projection,
        lens: lens,
        store: store,
        previewBackend: backend,
        onOpenEntity: opened.add,
        previewCatalog: backend.catalogValue,
      ),
      width: 390,
    );
    await show('row');
    expect(find.text('真正书名'), findsOneWidget);
    expect(find.text('普通标题'), findsNothing);
    expect(find.text('失败行'), findsOneWidget);
    expect(find.text('仅同名字段'), findsOneWidget);
    await tester.tap(find.text('仅同名字段'));
    expect(opened, isEmpty);
    expect(backend.loaded, ['row-title']);
    await show('card');
    expect(find.text('普通标题'), findsOneWidget);
    expect(find.text('真正书名'), findsOneWidget);
    expect(backend.loaded, ['row-title', 'card-body']);
    expect(backend.readIds, isEmpty);
  });

  testWidgets('两个兄弟都能展开 B，B 指回 A 只留链接', (tester) async {
    final backend = _ViewBackend();
    final session = LiveSessionController(
      initialNodeUrl: '',
      initialMode: BackendMode.localFfi,
      autoConnect: false,
    );
    final store = RangeStore(backend: backend, projection: 'example/tree');
    addTearDown(session.dispose);
    addTearDown(store.dispose);
    store.rows.add(
      _row('1', {
        'id': {r'$ref': 'A'},
        'title': '根',
      }),
    );
    final opened = <String>[];
    await _pump(
      tester,
      LiveProjectionView(
        session: session,
        projection: store.projection,
        lens: 'card',
        store: store,
        previewBackend: backend,
        onOpenEntity: opened.add,
        previewCatalog: backend.catalogValue,
      ),
      width: 390,
    );
    expect(find.text('子项 B'), findsNWidgets(2));
    expect(find.text('打开已展开的记录'), findsNWidgets(2));
    expect(backend.readIds, ['B', 'B']);
    await tester.tap(find.text('打开已展开的记录').first);
    expect(opened, ['A']);
    expect(backend.loaded.where((s) => s == 'nested'), ['nested']);
  });

  testWidgets('五套风格在窄屏明暗模式下均能绘制四种容器', (tester) async {
    final rows = [
      _row('甲', {'done': false}),
      _row('乙', {'done': true}),
    ];
    for (final style in PlatformStyle.values.where(
      (s) => s != PlatformStyle.auto,
    )) {
      for (final brightness in Brightness.values) {
        for (final lens in HostLens.values) {
          await _pump(
            tester,
            HostContainer(lens: lens, rows: rows, buildRow: _frame),
            width: 320,
            style: style,
            brightness: brightness,
          );
          expect(
            tester.takeException(),
            isNull,
            reason: '$style / $brightness / $lens',
          );
        }
      }
    }
  });
}

class _Backend extends Fake implements SynapBackend {
  _Backend(this.lens);
  final String lens;
  final readIds = <String>[];
  final writes = <(String, String, String, Object?)>[];

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    readIds.add(id);
    return {
      'traits': {
        'std/Checkable@1': {'done': false},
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
    writes.add((id, trait, method, args['done']));
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    final isParent = queries['main']['projection'] == 'parent';
    yield {
      'type': 'snapshot',
      'results': {
        'main': {
          'rows': [
            if (isParent)
              {'key': 'parent-row', 'value': {}}
            else ...[
              {
                'key': 'child',
                'value': {
                  'id': {r'$ref': 'entity-1'},
                  'traits': ['example/Titled@1', 'std/Checkable@1'],
                  'done': false,
                },
              },
              {
                'key': 'other',
                'value': {
                  'id': {r'$ref': 'plain-id'},
                  'title': '另一项',
                  'kind': '长分类名称' * 30,
                  'done': true,
                },
              },
            ],
          ],
        },
      },
    };
  }

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'render': id == 'parent-view'
        ? {r'$node': 'container', 'projection': 'children', 'lens': lens}
        : {
            r'$node': 'button',
            'label': '打开子项',
            'on_tap': {
              r'$node': 'open',
              'ref': {r'$node': 'get', 'path': 'id'},
            },
          },
  };
}

class _TodoBackend extends _Backend {
  _TodoBackend() : super('row');
  final frames = StreamController<WatchFrame>();
  late Map<String, dynamic> queries;
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    this.queries = queries;
    return frames.stream;
  }

  void cover(String? title) => frames.add({
    'type': 'snapshot',
    'results': {
      queries.keys.single: {
        'rows': [
          if (title != null)
            {
              'key': 'opaque',
              'value': {
                'id': {r'$ref': 'A'},
                'traits': {
                  'std/Titled@1': {'title': title},
                },
              },
            },
        ],
      },
    },
  });
}

class _ViewBackend extends _Backend {
  _ViewBackend() : super('row');
  final loaded = <String>[];
  final catalogValue = <String, dynamic>{
    'views': [
      for (final (id, slot, density) in [
        ('row-title', 'title', 'row'),
        ('card-body', 'body', 'card'),
        ('denied', 'body', 'row'),
      ])
        {
          'id': id,
          'slot': slot,
          'density': [density],
          'match': {
            'traits': ['example/Book@1'],
          },
        },
      {
        'id': 'tree',
        'slot': 'children',
        'density': ['card'],
        'match': {'projection': 'example/tree'},
      },
      {
        'id': 'nested',
        'slot': 'body',
        'density': ['card'],
        'match': {
          'traits': ['std/Titled@1'],
        },
      },
    ],
  };
  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    readIds.add(id);
    return {
      'id': id,
      'traits': {
        'std/Titled@1': {'title': '子项 $id'},
      },
    };
  }

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    loaded.add(id);
    return {
      'render': switch (id) {
        'tree' => {
          r'$node': 'col',
          'children': [
            for (var i = 0; i < 2; i++)
              {r'$node': 'embed', 'ref': 'B', 'density': 'card'},
          ],
        },
        'nested' => {r'$node': 'embed', 'ref': 'A', 'density': 'row'},
        _ => {
          r'$node': 'text',
          'value': {r'$node': 'get', 'path': 'Book.name'},
        },
      },
    };
  }
}

class _PagedBackend extends Fake implements SynapBackend {
  final after = <String>[];
  Map<String, dynamic> _row(int i) => {
    'key': 'card-$i',
    'value': {'title': '卡片 $i'},
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    final first = queries['main']['window']['kind'] == 'page';
    yield {
      'type': 'snapshot',
      'results': {
        'main': {
          'rows': [for (var i = 0; i < (first ? 20 : 21); i++) _row(i)],
          'next': first ? 'cursor-20' : null,
        },
      },
    };
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    after.add(queries['main']['window']['after'] as String);
    return {
      'results': {
        'main': {
          'rows': [_row(20)],
          'next': null,
        },
      },
    };
  }
}
