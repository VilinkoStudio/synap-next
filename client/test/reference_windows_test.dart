import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/store/range_store.dart';

import 'support/host_backend.dart';

/// 预览与挂载是两种来源，但分组、去重、归属和失效的规则相同，
/// 所以同一组用例对两种来源各跑一遍。
class _Source {
  const _Source({
    required this.label,
    required this.projection,
    required this.host,
    required this.limit,
    required this.rowFor,
    required this.answer,
    required this.shows,
  });

  final String label;

  /// 被订阅的窗口。
  final String projection;

  /// 顶层页面读的投影。
  final String host;
  final int limit;

  /// 引用 [id] 的一条顶层行。
  final Map<String, dynamic> Function(String id, int index) rowFor;

  /// 目标 [id] 的合格结果，界面上读作 [label]。
  final List<Map<String, dynamic>> Function(String id, String label) answer;
  final Finder Function(String label) shows;
}

final _sources = [
  _Source(
    label: '来源预览',
    projection: previews,
    host: todos,
    limit: 1,
    rowFor: (id, i) => {
      'id': ref('todo-$i'),
      'subject': ref(id),
      'done': false,
    },
    answer: (id, label) => [
      row('opaque', {
        'id': ref(id),
        'traits': {
          'std/Titled@1': {'title': label},
        },
      }),
    ],
    shows: find.text,
  ),
  _Source(
    label: '直接挂载',
    projection: attachments,
    host: 'lab/feed',
    limit: 8,
    rowFor: (id, i) => {
      'id': ref(id),
      'context': ref('space'),
      'at_ms': 1,
      'title': '行 $id',
      'traits': <String, dynamic>{},
    },
    answer: (id, label) => [
      row('opaque', {'id': ref('$id-use'), 'subject': ref(id), 'title': label}),
    ],
    shows: find.text,
  ),
];

HostBackend _backend(_Source source, List<String> ids) => HostBackend(
  catalogValue: catalogOf(),
  tables: {
    source.host: {
      for (final (i, id) in ids.indexed) 'row-$i': source.rowFor(id, i),
    },
  },
);

void _setRows(HostBackend backend, _Source source, List<String> ids) {
  backend.tables[source.host] = {
    for (final (i, id) in ids.indexed) 'row-$i': source.rowFor(id, i),
  };
  backend.push(source.host);
}

List<String> _ids(int count, [String prefix = 'T']) => [
  for (var i = 0; i < count; i++) '$prefix$i',
];

void main() {
  for (final source in _sources) {
    group(source.label, () {
      for (final (count, sizes) in const [
        (0, <int>[]),
        (1, [1]),
        (32, [32]),
        (33, [32, 1]),
        (64, [32, 32]),
        (65, [32, 32, 1]),
      ]) {
        testWidgets('$count 个目标按每组最多 32 个订阅，结果按请求归属', (tester) async {
          final ids = _ids(count);
          // 每个目标出现两次：重复不多占名额。
          final backend = _backend(source, [...ids, ...ids.reversed]);
          final store = openStore(backend, source.host);
          await show(
            tester,
            projectionPage(backend, store),
            size: const Size(900, 24000),
          );
          final groups = backend.of(source.projection).toList();
          expect([for (final group in groups) group.queries.length], sizes);
          expect([
            for (final group in groups) ...group.subjects.values,
          ], unorderedEquals(ids));
          for (final group in groups) {
            for (final window in group.windows) {
              expect(window, {'kind': 'page', 'limit': source.limit});
            }
          }

          // 后发的组先回答，每组内的结果倒序排列。
          for (final group in groups.reversed) {
            group.answer((id) => source.answer(id!, '属于 $id'));
          }
          await tester.pump();
          for (final id in ids) {
            expect(source.shows('属于 $id'), findsNWidgets(2), reason: id);
          }
          expect(backend.reads, isEmpty);
          expect(tester.takeException(), isNull);
        });
      }

      testWidgets('目标集合不变就不重订，换序和重复都不算变化', (tester) async {
        final backend = _backend(source, ['A', 'B', 'C']);
        final store = openStore(backend, source.host);
        await show(tester, projectionPage(backend, store));
        _setRows(backend, source, ['C', 'A', 'B', 'A']);
        await tester.pumpAndSettle();
        expect(backend.of(source.projection), hasLength(1));
        expect(backend.live(source.projection), hasLength(1));

        backend
            .of(source.projection)
            .single
            .answer((id) => source.answer(id!, '属于 $id'));
        await tester.pump();
        expect(source.shows('属于 A'), findsNWidgets(2));
        expect(source.shows('属于 B'), findsOneWidget);
      });

      testWidgets('换目标后只清走退出窗口的结果，旧帧迟到不生效', (tester) async {
        final backend = _backend(source, ['A', 'B']);
        final store = openStore(backend, source.host);
        await show(tester, projectionPage(backend, store));
        final old = backend.of(source.projection).single;
        old.answer((id) => source.answer(id!, '旧 $id'));
        await tester.pump();

        _setRows(backend, source, ['B', 'C']);
        await tester.pumpAndSettle();
        expect(old.cancelled, isTrue);
        final next = backend.live(source.projection).single;
        expect(next.subjects.values, unorderedEquals(['B', 'C']));
        expect(source.shows('旧 A'), findsNothing);
        expect(source.shows('旧 B'), findsOneWidget, reason: '仍在窗口里的结果留到新帧');

        old.answer((id) => source.answer(id!, '迟到 $id'));
        await tester.pump();
        expect(find.textContaining('迟到'), findsNothing);
        next.answer((id) => source.answer(id!, '新 $id'));
        await tester.pump();
        expect(source.shows('新 B'), findsOneWidget);
        expect(source.shows('新 C'), findsOneWidget);
        expect(source.shows('旧 B'), findsNothing);
      });

      testWidgets('换库后同名同 ID 也不复用旧结果，旧库的帧和错误都不生效', (tester) async {
        final first = _backend(source, ['A']);
        final second = _backend(source, ['A']);
        final before = openStore(first, source.host);
        final after = openStore(second, source.host);
        await show(tester, projectionPage(first, before));
        final old = first.of(source.projection).single;
        old.answer((id) => source.answer(id!, '旧库'));
        await tester.pump();
        expect(source.shows('旧库'), findsOneWidget);

        await show(tester, projectionPage(second, after));
        expect(old.cancelled, isTrue);
        expect(source.shows('旧库'), findsNothing);
        second
            .of(source.projection)
            .single
            .answer((id) => source.answer(id!, '新库'));
        await tester.pump();
        old.answer((id) => source.answer(id!, '旧库'));
        old.emit({'type': 'error'});
        old.fail(StateError('旧库断开'));
        await tester.pump();
        expect(source.shows('新库'), findsOneWidget);
        expect(source.shows('旧库'), findsNothing);
      });

      testWidgets('错误、流错误、缺项和错误来源只清掉自己那组', (tester) async {
        final ids = _ids(33);
        final backend = _backend(source, ids);
        final store = openStore(backend, source.host);
        await show(
          tester,
          projectionPage(backend, store),
          size: const Size(900, 12000),
        );
        final [first, second] = backend.of(source.projection).toList();
        void fill() {
          first.answer((id) => source.answer(id!, '属于 $id'));
          second.answer((id) => source.answer(id!, '属于 $id'));
        }

        fill();
        await tester.pump();
        expect(find.textContaining('属于 '), findsNWidgets(33));

        first.emit({
          'type': 'error',
          'error': {'code': 'internal', 'message': '坏了'},
        });
        await tester.pump();
        expect(find.textContaining('属于 '), findsOneWidget);
        expect(source.shows('属于 T32'), findsOneWidget);

        fill();
        second.fail(StateError('断开'));
        await tester.pump();
        expect(find.textContaining('属于 '), findsNWidgets(32));
        expect(source.shows('属于 T32'), findsNothing);

        // 缺项、空窗口、别人的结果：都不能显示成这个目标的。
        first.answer(
          (id) => switch (id) {
            'T0' => null,
            'T1' => const [],
            'T2' => source.answer('T3', '张冠李戴'),
            'T3' => [row('opaque', 'not a map')],
            _ => source.answer(id!, '属于 $id'),
          },
        );
        await tester.pump();
        expect(find.textContaining('属于 '), findsNWidgets(28));
        expect(find.textContaining('张冠李戴'), findsNothing);

        // 未知帧不是结果，不清也不改。
        first.emit({'type': 'progress'});
        await tester.pump();
        expect(find.textContaining('属于 '), findsNWidgets(28));
        expect(tester.takeException(), isNull);
      });

      testWidgets('草稿本地帧照常更新；离开后取消订阅，迟到帧不报错', (tester) async {
        final backend = _backend(source, ['A']);
        final store = openStore(backend, source.host);
        await show(tester, projectionPage(backend, store));
        final watch = backend.of(source.projection).single;
        watch.answer((id) => source.answer(id!, '快照'));
        await tester.pump();
        watch.answer((id) => source.answer(id!, '草稿'), type: 'local');
        await tester.pump();
        expect(source.shows('草稿'), findsOneWidget);
        expect(source.shows('快照'), findsNothing);

        await show(tester, const SizedBox.shrink());
        expect(backend.live(source.projection), isEmpty);
        watch.answer((id) => source.answer(id!, '迟到'));
        watch.fail(StateError('迟到'));
        await tester.pump();
        expect(tester.takeException(), isNull);
        expect(backend.live(source.host), hasLength(1), reason: '页面的窗口不归行管');
      });
    });
  }

  testWidgets('B、C 共用 A 的预览；B 自己又是别人的来源时仍用自己的证据', (tester) async {
    final backend = HostBackend(
      catalogValue: catalogOf(),
      entities: {
        for (final id in ['A', 'B', 'C', 'D'])
          id: entity(id, {
            'std/Checkable@1': {'done': false},
          }),
      },
      tables: {
        todos: {
          'b': {'id': ref('B'), 'subject': ref('A'), 'done': false},
          'c': {'id': ref('C'), 'subject': ref('A'), 'done': false},
          'd': {'id': ref('D'), 'subject': ref('B'), 'done': false},
        },
      },
    );
    final store = openStore(backend, todos);
    final opened = <String>[];
    await show(tester, projectionPage(backend, store, onOpen: opened.add));
    final watch = backend.of(previews).single;
    expect(watch.subjects.values, unorderedEquals(['A', 'B']));

    List<Map<String, dynamic>> cover(String id, String title, bool done) => [
      row('opaque', {
        'id': ref(id),
        'schema': 'lab/other@1',
        'traits': {
          'std/Titled@1': {'title': title},
          'std/Checkable@1': {'done': done},
        },
      }),
    ];
    watch.answer(
      (id) => id == 'A' ? cover('A', '原笔记', true) : cover('B', 'B 的预览', true),
    );
    await tester.pump();
    expect(find.text('原笔记'), findsNWidgets(2), reason: 'B 的行不被 B 的预览顶替');
    expect(find.text('B 的预览'), findsOneWidget);
    expect(find.byTooltip('标记完成'), findsNWidgets(3), reason: '完成状态来自行自己');

    watch.answer((id) => id == 'A' ? cover('A', '改名', true) : const []);
    await tester.pump();
    expect(find.text('改名'), findsNWidgets(2));
    expect(find.text('来源暂无预览'), findsOneWidget);

    await tester.tap(find.text('改名').first);
    await tester.tap(find.text('打开来源').first);
    expect(opened, ['B', 'A']);
    await tester.tap(find.byTooltip('标记完成').first);
    await tester.pumpAndSettle();
    expect(backend.writes, [
      [
        'B',
        'std/Checkable@1',
        'set_done',
        {'done': true},
      ],
    ]);
    expect(backend.reads, ['B'], reason: '不替来源和兄弟取实体');
  });

  testWidgets('汇总值、裸 ID 和时间线行可读，但不获得动作、预览或挂载', (tester) async {
    const uuid = '01a263a0-0000-7000-8000-0000000000a1';
    final backend = HostBackend(
      catalogValue: catalogOf(),
      tables: {
        todos: {
          '1': {'id': uuid, 'title': '裸 ID', 'done': false},
          '2': {'title': '没有 ID', 'done': false},
        },
        'lab/summary': {
          '1': {'label': '合计', 'done': false, 'total': 8},
          '2': 42,
          '3': {
            'id': uuid,
            'context': ref('space'),
            'at_ms': 1,
            'title': '不是流式行',
            'traits': <String, dynamic>{},
          },
        },
        'sys/timeline': {
          '1': {'id': ref('E'), 'title': '时间线', 'at_ms': 1, 'done': false},
        },
      },
    );
    final opened = <String>[];
    for (final (projection, labels) in const [
      (todos, ['裸 ID', '没有 ID']),
      ('lab/summary', ['合计', '42', '不是流式行']),
      ('sys/timeline', ['时间线']),
    ]) {
      final store = openStore(backend, projection);
      await show(
        tester,
        projectionPage(
          backend,
          store,
          key: ValueKey(projection),
          onOpen: opened.add,
        ),
      );
      for (final label in labels) {
        expect(find.text(label), findsOneWidget, reason: '$projection $label');
        await tester.tap(find.text(label));
      }
      expect(find.byTooltip('标记完成'), findsNothing);
      expect(find.byTooltip('记录操作'), findsNothing);
    }
    expect(opened, ['E'], reason: '只有类型化 ID 能打开');
    expect(backend.of(previews), isEmpty);
    expect(backend.of(attachments), isEmpty);
    expect(backend.reads, isEmpty);
    expect(backend.writes, isEmpty);
  });

  testWidgets('按 done 分列时，同名字段不给汇总行移动入口', (tester) async {
    final backend = HostBackend(
      catalogValue: catalogOf(),
      tables: {
        'lab/summary': {
          '1': {'id': ref('E'), 'title': '开着', 'done': false},
          '2': {'id': ref('F'), 'title': '完成', 'done': true},
        },
      },
    );
    final RangeStore store = openStore(backend, 'lab/summary');
    await show(tester, projectionPage(backend, store, lens: 'kanban'));
    expect(find.text('开着'), findsOneWidget);
    expect(find.text('标记完成'), findsNothing);
    expect(find.text('重新打开'), findsNothing);
  });
}
