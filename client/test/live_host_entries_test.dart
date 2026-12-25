import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/scene/live_host_views.dart';

import 'support/host_backend.dart';

const _items = 'lab/items';
const _rated = 'lab/Rated@1';
const _host = 'lab/Host@1';

Map<String, dynamic> _b({Object? score = 3, String title = 'B'}) => {
  'std/Titled@1': {'title': title},
  _rated: {'score': score},
};

/// 尾槽视图：读分数、标出自己被分到的密度，并能写分。
final _scoreView = column([
  text(
    fmt('{0} 分 · {1}', [
      get('Rated.score'),
      {r'$node': 'density'},
    ]),
  ),
  callButton('加分', _rated, 'set_score', {'score': 9}),
]);

const _plusOne = [
  [
    'B',
    _rated,
    'set_score',
    {'score': 9},
  ],
];

/// P 的正文由 [nest] 决定，其余目标都是 B。
HostBackend _library({
  required Object? nest,
  List<Map<String, dynamic>> extraViews = const [],
  Map<String, Object?> extraAsts = const {},
  Object? score = 3,
}) => HostBackend(
  catalogValue: catalogOf(
    views: [
      viewMeta('lab/score', slot: 'trail', traits: [_rated]),
      viewMeta('lab/nest', density: ['page'], traits: [_host]),
      ...extraViews,
    ],
  ),
  entities: {
    'P': entity('P', {
      'std/Titled@1': {'title': 'P'},
      _host: <String, dynamic>{},
    }),
    'B': entity('B', _b(score: score)),
  },
  tables: {
    _items: {
      'P/1': {'id': ref('B'), 'title': 'B', 'traits': _b(score: score)},
      'Q/1': {'id': ref('Z'), 'title': '别处的行'},
    },
  },
  views: {'lab/score': _scoreView, 'lab/nest': nest, ...extraAsts},
);

/// 同一条 B 的四个入口。每个入口只说明自己怎样把 B 摆上来、分到什么密度。
final _entries = <(String, String, Object?, Widget Function(HostBackend))>[
  (
    '顶层投影',
    'row',
    null,
    (backend) {
      backend.tables[_items]!.remove('Q/1');
      return projectionPage(backend, openStore(backend, _items));
    },
  ),
  (
    '带前缀的嵌套容器',
    'row',
    container(_items, prefix: param('entity_ref')),
    (backend) => entityPage(backend, 'P'),
  ),
  ('实体详情', 'page', null, (backend) => entityPage(backend, 'B')),
  ('显式嵌入', 'card', embed(ref('B')), (backend) => entityPage(backend, 'P')),
];

void main() {
  for (final (label, density, nest, open) in _entries) {
    testWidgets('$label：B 用同一套数据、同一个视图，写入仍属于 B', (tester) async {
      final backend = _library(nest: nest);
      await show(tester, open(backend));
      expect(find.text('B'), findsOneWidget);
      expect(find.text('3 分 · $density'), findsOneWidget);
      expect(find.text('别处的行'), findsNothing);
      await tester.tap(find.text('加分'));
      await tester.pumpAndSettle();
      expect(backend.writes, _plusOne);
      expect(tester.takeException(), isNull);
    });

    testWidgets('$label：撤下视图后，B 仍可读、可打开', (tester) async {
      final backend = _library(nest: nest);
      final child = open(backend);
      await show(tester, child);
      expect(find.text('加分'), findsOneWidget);
      backend.catalogValue = catalogOf(
        views: [
          viewMeta('lab/nest', density: ['page'], traits: [_host]),
        ],
      );
      final reopened = <String>[];
      await show(tester, switch (label) {
        '顶层投影' => projectionPage(
          backend,
          openStore(backend, _items),
          onOpen: reopened.add,
        ),
        '实体详情' => entityPage(backend, 'B', onOpen: reopened.add),
        _ => entityPage(backend, 'P', onOpen: reopened.add),
      });
      expect(find.text('加分'), findsNothing);
      expect(find.text('B'), findsOneWidget);
      if (label != '实体详情') {
        await tester.tap(find.text('B'));
        expect(reopened, ['B']);
      }
      expect(tester.takeException(), isNull);
    });

    testWidgets('$label：B 只读时视图动作不写', (tester) async {
      final backend = _library(nest: nest);
      await show(tester, open(backend));
      backend.entities['B']!['writable'] = false;
      if (label == '实体详情') {
        await show(tester, const SizedBox.shrink());
        await show(tester, open(backend));
      }
      await tester.tap(find.text('加分'));
      await tester.pumpAndSettle();
      expect(backend.writes, isEmpty);
    });
  }

  testWidgets('详情比行多出编辑入口；嵌入的默认卡片不多出写入口', (tester) async {
    final backend = HostBackend(
      catalogValue: catalogOf(
        views: [
          viewMeta('lab/nest', density: ['page'], traits: [_host]),
        ],
      ),
      entities: {
        'P': entity('P', {_host: <String, dynamic>{}}),
        'B': entity('B', {
          'std/Titled@1': {'title': 'B'},
          'std/Checkable@1': {'done': false},
        }),
      },
      views: {'lab/nest': embed(ref('B'))},
    );
    await show(tester, entityPage(backend, 'P'));
    expect(find.text('B'), findsOneWidget);
    expect(find.byTooltip('标记完成'), findsNothing);
    expect(find.byTooltip('编辑标题'), findsNothing);
    await show(tester, const SizedBox.shrink());
    await show(tester, entityPage(backend, 'B'));
    expect(find.byTooltip('编辑标题'), findsOneWidget);
  });

  testWidgets('只报 Trait 名称的行能匹配和写入，但不凭空读出值', (tester) async {
    final backend = _library(nest: null)
      ..tables[_items] = {
        '1': {
          'id': ref('B'),
          'title': 'B',
          'score': 7,
          'traits': [_rated],
        },
      };
    await show(tester, projectionPage(backend, openStore(backend, _items)));
    expect(find.text(' 分 · row'), findsOneWidget, reason: '名称不是值');
    await tester.tap(find.text('加分'));
    await tester.pumpAndSettle();
    expect(backend.writes, _plusOne);
  });

  group('固定视图', () {
    final alt = text('另一个尾槽');
    HostBackend library(List<String> density, {Object? nest}) => _library(
      nest: nest,
      extraViews: [
        viewMeta('lab/z', slot: 'trail', traits: [_rated], density: density),
      ],
      extraAsts: {'lab/z': alt},
    );

    testWidgets('兼容时在顶层行生效，不兼容时回到自动匹配', (tester) async {
      final fits = library(['row']);
      fits.tables[_items]!.remove('Q/1');
      await show(
        tester,
        projectionPage(fits, openStore(fits, _items), viewId: 'lab/z'),
      );
      expect(find.text('另一个尾槽'), findsOneWidget);
      expect(find.text('加分'), findsNothing);

      final wrongDensity = library(['page']);
      wrongDensity.tables[_items]!.remove('Q/1');
      await show(tester, const SizedBox.shrink());
      await show(
        tester,
        projectionPage(
          wrongDensity,
          openStore(wrongDensity, _items),
          viewId: 'lab/z',
        ),
      );
      expect(find.text('另一个尾槽'), findsNothing);
      expect(find.text('加分'), findsOneWidget);
    });

    testWidgets('根上固定的视图不传给嵌套行和嵌入目标', (tester) async {
      for (final nest in [
        container(_items, prefix: param('entity_ref')),
        embed(ref('B'), density: 'row'),
      ]) {
        final backend = library(['row', 'page'], nest: nest);
        await show(tester, entityPage(backend, 'P', viewId: 'lab/z'));
        expect(find.text('加分'), findsOneWidget);
        expect(find.text('另一个尾槽'), findsNothing);
        await show(tester, const SizedBox.shrink());
      }
    });

    testWidgets('显式默认卡框跳过插件视图，内容和打开入口仍在', (tester) async {
      final backend = library(['row']);
      backend.tables[_items]!.remove('Q/1');
      final opened = <String>[];
      await show(
        tester,
        projectionPage(
          backend,
          openStore(backend, _items),
          viewId: kDefaultFrameLens,
          onOpen: opened.add,
        ),
      );
      expect(find.text('加分'), findsNothing);
      expect(find.text('另一个尾槽'), findsNothing);
      await tester.tap(find.text('B'));
      expect(opened, ['B']);
      expect(backend.viewLoads, isEmpty);
    });
  });

  testWidgets('一个槽加载中、一个槽失败，不影响其他槽和默认内容', (tester) async {
    final backend = _library(
      nest: null,
      extraViews: [
        viewMeta('lab/title', slot: 'title', traits: [_rated]),
        viewMeta('lab/meta', slot: 'meta', traits: [_rated]),
      ],
      extraAsts: {'lab/meta': text('正常的 meta')},
    );
    backend.tables[_items] = {
      '1': {'id': ref('B'), 'title': 'B', 'traits': _b()},
      '2': {'id': ref('C'), 'title': 'C', 'traits': _b(title: 'C')},
    };
    final trail = backend.heldViews['lab/score'] = Completer<void>();
    final store = openStore(backend, _items);
    await show(tester, projectionPage(backend, store));
    expect(find.text('B'), findsOneWidget, reason: '失败的 title 回到默认标题');
    expect(find.text('正常的 meta'), findsNWidgets(2));
    expect(find.text('加分'), findsNothing);
    expect(find.byIcon(Icons.chevron_right_rounded), findsNWidgets(2));

    trail.complete();
    backend.heldViews.clear();
    await tester.pumpAndSettle();
    expect(find.text('加分'), findsNWidgets(2));
    expect(backend.viewLoads.where((id) => id == 'lab/score'), [
      'lab/score',
    ], reason: '同一修订两行只取一次');
    expect(backend.viewLoads.where((id) => id == 'lab/meta'), ['lab/meta']);

    // 失败不缓存：定义补上之后，下一次重建就能用。
    backend.views['lab/title'] = text(fmt('视图标题 {0}', [get('id')]));
    backend.push(_items);
    await tester.pumpAndSettle();
    expect(find.text('视图标题 B'), findsOneWidget);
    expect(find.text('视图标题 C'), findsOneWidget);
  });

  testWidgets('root 接管整卡；root 失败时按槽匹配的内容仍完整', (tester) async {
    final backend = _library(
      nest: null,
      extraViews: [
        viewMeta('lab/root', slot: 'root', traits: [_rated], density: ['row']),
      ],
    );
    backend.tables[_items]!.remove('Q/1');
    final store = openStore(backend, _items);
    await show(tester, projectionPage(backend, store));
    expect(find.text('B'), findsOneWidget);
    expect(find.text('加分'), findsOneWidget);

    backend.views['lab/root'] = text('整卡');
    backend.push(_items);
    await tester.pumpAndSettle();
    expect(find.text('整卡'), findsOneWidget);
    expect(find.text('B'), findsNothing);
    expect(find.text('加分'), findsNothing);
  });

  testWidgets('行内容器最多取 12 行，页面容器取整窗', (tester) async {
    final rows = {
      for (var i = 0; i < 20; i++) 'P/$i': {'id': ref('r$i'), 'title': '行 $i'},
    };
    final backend = _library(
      nest: container(_items, prefix: param('entity_ref')),
    )..tables[_items] = rows;
    await show(tester, entityPage(backend, 'P'));
    expect(find.textContaining('行 '), findsNWidgets(20));
    expect(backend.live(_items).single.windows, [
      {'kind': 'page', 'limit': 32},
    ]);

    await show(tester, const SizedBox.shrink());
    expect(backend.live(_items), isEmpty);
    backend.catalogValue = catalogOf(
      views: [
        viewMeta(
          'lab/nest',
          slot: 'children',
          density: ['card'],
          projection: 'lab/top',
        ),
      ],
    );
    backend.tables['lab/top'] = {
      'P': {'id': ref('P'), 'title': 'P'},
    };
    await show(
      tester,
      projectionPage(backend, openStore(backend, 'lab/top'), lens: 'card'),
    );
    expect(find.textContaining('行 '), findsNWidgets(12));
    expect(backend.live(_items).single.windows, [
      {'kind': 'page', 'limit': 12},
    ]);
  });

  testWidgets('记录用途里的 B 指回来源 A 时只留链接', (tester) async {
    final backend = HostBackend(
      catalogValue: catalogOf(
        views: [viewMeta('lab/back', slot: 'title', projection: attachments)],
      ),
      entities: {
        'A': entity('A', {
          'std/Titled@1': {'title': 'A'},
        }),
      },
      tables: {
        attachments: {
          'A/B': {
            'id': ref('B'),
            'subject': ref('A'),
            'schema': 'lab/item@1',
            'title': 'B',
          },
        },
      },
      views: {'lab/back': embed(get('row.subject'), density: 'row')},
    );
    await show(tester, entityPage(backend, 'A'));
    expect(find.text('打开已展开的记录'), findsOneWidget);
    expect(backend.reads, ['A']);
  });

  testWidgets('流式行下方的挂载指回这一行时只留链接', (tester) async {
    final backend = HostBackend(
      catalogValue: catalogOf(
        views: [viewMeta('lab/back', slot: 'title', projection: attachments)],
      ),
      entities: {
        'A': entity('A', {
          'std/Titled@1': {'title': 'A 又展开了一次'},
        }),
      },
      tables: {
        'lab/feed': {
          '1': {
            'id': ref('A'),
            'context': ref('space'),
            'at_ms': 1,
            'title': 'A',
            'traits': <String, dynamic>{},
          },
        },
        attachments: {
          'A/B': {'id': ref('B'), 'subject': ref('A'), 'title': 'B'},
        },
      },
      views: {'lab/back': embed(get('row.subject'), density: 'row')},
    );
    await show(tester, projectionPage(backend, openStore(backend, 'lab/feed')));
    expect(find.text('打开已展开的记录'), findsOneWidget);
    expect(find.text('A 又展开了一次'), findsNothing);
    expect(backend.reads, isEmpty);
  });

  for (final (label, _, nest, open) in _entries) {
    testWidgets('$label：抽取失败的 Trait 不参与匹配，也读不出值', (tester) async {
      final backend = _library(
        nest: nest,
        extraViews: [
          viewMeta('lab/broken', slot: 'title', traits: ['lab/Broken@1']),
          viewMeta('lab/meta', slot: 'meta', traits: [_rated]),
        ],
        extraAsts: {
          'lab/broken': text('不该匹配'),
          'lab/meta': {
            r'$node': 'when',
            'cond': get('Broken'),
            'then': text('读到了失败值'),
            'else': text('没有这个能力'),
          },
        },
      );
      final traits = {
        ..._b(),
        'lab/Broken@1': {'error': '坏了'},
      };
      backend.entities['B']!['traits'] = traits;
      backend.tables[_items]!['P/1']['traits'] = traits;
      await show(tester, open(backend));
      expect(find.text('没有这个能力'), findsOneWidget);
      expect(find.text('读到了失败值'), findsNothing);
      expect(find.text('不该匹配'), findsNothing);
    });
  }
}
