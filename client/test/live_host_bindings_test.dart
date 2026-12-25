import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/writing/writing.dart';

import 'support/host_backend.dart';

const _items = 'lab/items';
const _host = 'lab/Host@1';
const _check = 'std/Checkable@1';

List<Object?> _done(String id, {bool done = true}) => [
  id,
  _check,
  'set_done',
  {'done': done},
];

/// 一份只有待办 B 的库；ID 和行键在每份库里都一样。
HostBackend _todoLibrary({String title = 'B'}) => HostBackend(
  catalogValue: catalogOf(),
  entities: {
    'B': entity('B', {
      _check: {'done': false},
    }),
  },
  tables: {
    todos: {
      'b': {'id': ref('B'), 'title': title, 'done': false},
    },
  },
);

Future<void> _bind(WorkspaceController workspace, HostBackend backend) =>
    workspace.bind(
      backend,
      const [],
      initialPage: null,
      remember: (_) {},
      onDirectoryChanged: () {},
      onError: (_) {},
    );

Future<WorkspaceController> _workspace(HostBackend backend) async {
  final workspace = WorkspaceController();
  addTearDown(workspace.dispose);
  await _bind(workspace, backend);
  return workspace;
}

HostBackend _recordLibrary(String title) => HostBackend(
  catalogValue: catalogOf(),
  entities: {
    'A': entity('A', {
      'std/Titled@1': {'title': title},
      'std/HasText@1': {'body': '$title 的正文'},
      _check: {'done': false},
    }),
  },
  tables: {attachments: {}},
);

/// 行尾一个动作：按 [action] 写 B。
HostBackend _actionLibrary(
  Map<String, dynamic> action, {
  String projection = _items,
  Map<String, dynamic> extra = const {},
}) => HostBackend(
  catalogValue: catalogOf(
    views: [
      viewMeta('lab/act', slot: 'trail', traits: [_check], density: ['row']),
    ],
  ),
  entities: {
    'B': entity('B', {
      _check: {'done': false},
      if (projection == attachments) 'std/AttachedTo@1': {'subject': ref('A')},
    }),
  },
  tables: {
    projection: {
      'b': {
        'id': ref('B'),
        'title': 'B',
        'done': false,
        if (projection != attachments)
          'traits': {
            _check: {'done': false},
          },
        ...extra,
      },
    },
  },
  views: {'lab/act': action},
);

final _tick = callButton('完成', _check, 'set_done', {'done': true});

void main() {
  group('普通行快捷操作', () {
    for (final (label, current, writes, message)
        in <(String, Map<String, dynamic>, bool, String?)>[
          (
            '原值未变则写入',
            entity('B', {
              _check: {'done': false},
            }),
            true,
            null,
          ),
          (
            '已是新值不重复写',
            entity('B', {
              _check: {'done': true},
            }),
            false,
            null,
          ),
          ('失去能力不写', entity('B', {}), false, '记录不支持修改该字段'),
          (
            '抽取失败不写',
            entity('B', {
              _check: {'error': '坏了'},
            }),
            false,
            '记录不支持修改该字段',
          ),
          (
            '已删除不写',
            {
              ...entity('B', {
                _check: {'done': false},
              }),
              'deleted': true,
            },
            false,
            '记录已删除或有冲突',
          ),
          (
            '多 Head 不写',
            {
              ...entity('B', {
                _check: {'done': false},
              }),
              'heads': 2,
            },
            false,
            '记录已删除或有冲突',
          ),
        ]) {
      testWidgets(label, (tester) async {
        final backend = _todoLibrary()..entities['B'] = current;
        await show(tester, projectionPage(backend, openStore(backend, todos)));
        await tester.tap(find.byTooltip('标记完成'));
        await tester.pumpAndSettle();
        expect(backend.writes, writes ? [_done('B')] : isEmpty);
        expect(
          find.textContaining('写入失败'),
          message == null ? findsNothing : findsOneWidget,
        );
        if (message != null) {
          expect(find.textContaining(message), findsOneWidget);
        }
      });
    }

    testWidgets('原值过时不覆盖', (tester) async {
      final backend = HostBackend(
        catalogValue: catalogOf(),
        entities: {
          'B': entity('B', {
            'std/Attention@1': {'reason': '别处改过'},
          }),
        },
        tables: {
          _items: {
            for (final (id, reason) in [('B', '待核实'), ('C', '待整理')])
              id: {
                'id': ref(id),
                'title': id,
                'reason': reason,
                'traits': ['std/Attention@1'],
              },
          },
        },
      );
      await show(
        tester,
        projectionPage(backend, openStore(backend, _items), lens: 'kanban'),
      );
      await tester.tap(find.byTooltip('移至其他列').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('待整理').last);
      await tester.pumpAndSettle();
      expect(find.textContaining('字段已更新'), findsOneWidget);
      expect(backend.writes, isEmpty);

      backend.entities['B'] = entity('B', {
        'std/Attention@1': {'reason': '待核实'},
      });
      await tester.tap(find.byTooltip('移至其他列').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('待整理').last);
      await tester.pumpAndSettle();
      expect(backend.writes, [
        [
          'B',
          'std/Attention@1',
          'set_reason',
          {'reason': '待整理'},
        ],
      ]);
    });

    testWidgets('预检期间行换序、目录刷新都不算失效，写入照常发出且只发一次', (tester) async {
      final backend = _todoLibrary();
      final store = openStore(backend, todos);
      await show(tester, projectionPage(backend, store));
      final read = backend.heldReads['B'] = Completer<void>();
      await tester.tap(find.byTooltip('标记完成'));
      await tester.pump();
      backend.tables[todos] = {
        'a': {'id': ref('N'), 'title': '新来的', 'done': false},
        ...backend.tables[todos]!,
      };
      backend.push(todos);
      backend.catalogValue = catalogOf();
      await show(tester, projectionPage(backend, store));
      read.complete();
      await tester.pumpAndSettle();
      expect(backend.writes, [_done('B')]);
    });

    for (final lens in ['row', 'kanban']) {
      testWidgets('$lens 预检期间切库：新旧两份库都不写', (tester) async {
        final first = _todoLibrary(title: '旧库的 B');
        final second = _todoLibrary(title: '新库的 B');
        for (final library in [first, second]) {
          library.tables[todos]!['c'] = {
            'id': ref('C'),
            'title': 'C',
            'done': true,
          };
        }
        final before = openStore(first, todos);
        final after = openStore(second, todos);
        await show(tester, projectionPage(first, before, lens: lens));
        final read = first.heldReads['B'] = Completer<void>();
        await tester.tap(
          lens == 'row' ? find.byTooltip('标记完成') : find.text('标记完成'),
        );
        await tester.pump();
        await show(tester, projectionPage(second, after, lens: lens));
        read.complete();
        await tester.pumpAndSettle();
        expect(first.writes, isEmpty);
        expect(second.writes, isEmpty);
        expect(find.textContaining('写入失败'), findsNothing);
        await tester.tap(
          lens == 'row' ? find.byTooltip('标记完成') : find.text('标记完成'),
        );
        await tester.pumpAndSettle();
        expect(second.writes, [_done('B')]);
      });
    }

    testWidgets('离开页面但仍在同一份库，已经点下的勾选不丢', (tester) async {
      final backend = _todoLibrary();
      final workspace = await _workspace(backend);
      await show(
        tester,
        projectionPage(
          backend,
          openStore(backend, todos),
          viewport: workspace.viewport,
        ),
      );
      final read = backend.heldReads['B'] = Completer<void>();
      await tester.tap(find.byTooltip('标记完成'));
      await tester.pump();
      await show(tester, const SizedBox.shrink());
      read.complete();
      await tester.pumpAndSettle();
      expect(backend.writes, [_done('B')]);
      expect(tester.takeException(), isNull);
    });
  });

  for (final (label, library, projection, tap) in [
    ('快捷操作', _todoLibrary(), todos, find.byTooltip('标记完成')),
    ('声明式动作', _actionLibrary(_tick), _items, find.text('完成')),
  ]) {
    testWidgets('$label：工作区已换库而页面还没重建时，等待中的写入不发出', (tester) async {
      final workspace = await _workspace(library);
      await show(
        tester,
        projectionPage(
          library,
          openStore(library, projection),
          viewport: workspace.viewport,
        ),
      );
      final read = library.heldReads['B'] = Completer<void>();
      await tester.tap(tap);
      await tester.pump();
      await _bind(workspace, _todoLibrary());
      read.complete();
      await tester.pumpAndSettle();
      expect(library.writes, isEmpty);
      expect(find.textContaining('写入失败'), findsNothing);
    });
  }

  group('流式行勾选', () {
    HostBackend library(String title) => HostBackend(
      catalogValue: catalogOf(),
      tables: {
        'lab/feed': {
          'b': {
            'id': ref('B'),
            'context': ref('space'),
            'at_ms': 1,
            'title': title,
            'traits': {
              _check: {'done': false},
            },
          },
        },
        attachments: {},
      },
    );

    testWidgets('不水合实体；旧库的失败不报到新库，也不解锁新库的操作', (tester) async {
      final first = library('旧库');
      final second = library('新库');
      final before = openStore(first, 'lab/feed');
      final after = openStore(second, 'lab/feed');
      await show(tester, projectionPage(first, before));
      final old = first.heldWrites['B'] = Completer<void>();
      await tester.tap(find.byTooltip('标记完成'));
      await tester.pump();
      expect(first.writes, [_done('B')]);

      await show(tester, projectionPage(second, after));
      final next = second.heldWrites['B'] = Completer<void>();
      await tester.tap(find.byTooltip('标记完成'));
      await tester.pump();
      old.completeError(StateError('旧库断开'));
      await tester.pumpAndSettle();
      expect(find.textContaining('写入失败'), findsNothing);
      await tester.tap(find.byTooltip('标记完成'));
      await tester.pump();
      expect(second.writes, [_done('B')], reason: '新库的写入仍在进行');
      next.complete();
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('标记完成'));
      await tester.pumpAndSettle();
      expect(second.writes, [_done('B'), _done('B')]);
      expect([...first.reads, ...second.reads], isEmpty);
    });
  });

  testWidgets('流式行上的声明式动作按行自带能力直接写，不逐行取实体', (tester) async {
    final backend = _actionLibrary(
      _tick,
      projection: 'lab/feed',
      extra: {'context': ref('space'), 'at_ms': 1},
    );
    backend.catalogValue = catalogOf(
      views: [
        viewMeta('lab/act', slot: 'trail', traits: [_check], density: ['card']),
      ],
    );
    await show(tester, projectionPage(backend, openStore(backend, 'lab/feed')));
    await tester.tap(find.text('完成'));
    await tester.pumpAndSettle();
    expect(backend.writes, [_done('B')]);
    expect(backend.reads, isEmpty);
  });

  group('声明式动作', () {
    for (final (label, projection, change)
        in <(String, String, void Function(Map<String, dynamic>))>[
          ('已删除', _items, (b) => b['deleted'] = true),
          ('读取报错', _items, (b) => b['error'] = '定义缺失'),
          ('只读', _items, (b) => b['writable'] = false),
          ('版本落后', _items, (b) => b['stale'] = true),
          ('多 Head', _items, (b) => b['heads'] = 2),
          ('失去能力', _items, (b) => b['traits'] = <String, dynamic>{}),
          (
            '抽取失败',
            _items,
            (b) => b['traits'] = {
              _check: {'error': '坏了'},
            },
          ),
          (
            '勾选已变',
            _items,
            (b) => b['traits'] = {
              _check: {'done': true},
            },
          ),
          (
            '挂载改到别处',
            attachments,
            (b) => b['traits'] = {
              _check: {'done': false},
              'std/AttachedTo@1': {'subject': ref('elsewhere')},
            },
          ),
        ]) {
      testWidgets('预检期间$label则拒绝', (tester) async {
        final backend = _actionLibrary(
          _tick,
          projection: projection,
          extra: {if (projection == attachments) 'subject': ref('A')},
        );
        await show(
          tester,
          projectionPage(backend, openStore(backend, projection)),
        );
        final read = backend.heldReads['B'] = Completer<void>();
        await tester.tap(find.text('完成'));
        await tester.pump();
        change(backend.entities['B']!);
        read.complete();
        await tester.pumpAndSettle();
        expect(backend.writes, isEmpty);
        expect(find.textContaining('写入失败'), findsOneWidget);
      });
    }

    testWidgets('重复点击只写一次；预检期间切库不写，新库照常可写', (tester) async {
      final first = _actionLibrary(_tick);
      final second = _actionLibrary(_tick);
      final before = openStore(first, _items);
      final after = openStore(second, _items);
      await show(tester, projectionPage(first, before));
      final slow = first.heldReads['B'] = Completer<void>();
      await tester.tap(find.text('完成'));
      await tester.pump();
      await tester.tap(find.text('完成'), warnIfMissed: false);
      await tester.pump();
      slow.complete();
      await tester.pumpAndSettle();
      expect(first.writes, [_done('B')]);

      first.writes.clear();
      final read = first.heldReads['B'] = Completer<void>();
      await tester.tap(find.text('完成'));
      await tester.pump();
      await show(tester, projectionPage(second, after));
      read.complete();
      await tester.pumpAndSettle();
      expect(first.writes, isEmpty);
      expect(second.writes, isEmpty);
      await tester.tap(find.text('完成'));
      await tester.pumpAndSettle();
      expect(second.writes, [_done('B')]);
    });

    for (final phase in ['等参数', '等回执', '正常']) {
      testWidgets('无需表单的新建：$phase，按发起时的工作区决定写入和导航', (tester) async {
        final first = _actionLibrary({
          r'$node': 'button',
          'label': '直接新建',
          'on_tap': {
            r'$node': 'construct',
            'schema': 'lab/item@1',
            'args': {'from': get('id')},
          },
        });
        final workspace = await _workspace(first);
        final opened = <String>[];
        await show(
          tester,
          projectionPage(
            first,
            openStore(first, _items),
            viewport: workspace.viewport,
            onOpen: opened.add,
          ),
        );
        final pause = Completer<void>();
        if (phase == '等参数') {
          first.heldSchema = pause;
        } else {
          first.heldCreate = pause;
        }
        await tester.tap(find.text('直接新建'));
        await tester.pump();
        final other = _todoLibrary();
        if (phase != '正常') await _bind(workspace, other);
        pause.complete();
        await tester.pumpAndSettle();
        expect(first.created, [
          if (phase != '等参数')
            [
              'lab/item@1',
              {'from': 'B'},
            ],
        ]);
        expect(other.created, isEmpty);
        expect(opened, [if (phase == '正常') 'created']);
        expect(
          find.text('已新建记录'),
          phase == '正常' ? findsOneWidget : findsNothing,
        );
      });
    }

    testWidgets('切库后，旧调用失败不在尚未重建的页面报错', (tester) async {
      final backend = _actionLibrary(_tick);
      final workspace = await _workspace(backend);
      await show(
        tester,
        projectionPage(
          backend,
          openStore(backend, _items),
          viewport: workspace.viewport,
        ),
      );
      final write = backend.heldWrites['B'] = Completer<void>();
      await tester.tap(find.text('完成'));
      await tester.pump();
      expect(backend.writes, [_done('B')]);
      await _bind(workspace, _todoLibrary());
      write.completeError(StateError('旧库已关闭'));
      await tester.pumpAndSettle();
      expect(find.textContaining('旧库已关闭'), findsNothing);
    });

    testWidgets('新建表单打开期间切库，提交不写任何一份库', (tester) async {
      final construct = {
        r'$node': 'button',
        'label': '再来一份',
        'on_tap': {
          r'$node': 'construct',
          'schema': 'lab/item@1',
          'args': {'from': get('id')},
        },
      };
      final first = _actionLibrary(construct);
      final second = _actionLibrary(construct);
      for (final library in [first, second]) {
        library.schemaValue = {
          'construct': {
            'args': {'from': 'text', 'name': 'text'},
          },
        };
      }
      final before = openStore(first, _items);
      final after = openStore(second, _items);
      await show(tester, projectionPage(first, before));
      await tester.tap(find.text('再来一份'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '旧表单');
      await show(tester, projectionPage(second, after));
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      expect(first.created, isEmpty);
      expect(second.created, isEmpty);
      expect(find.text('旧表单'), findsOneWidget, reason: '输入留着，用户还能取走');
    });

    testWidgets('新建表单打开期间行更新不算失效，提交成功并打开新记录', (tester) async {
      final backend =
          _actionLibrary({
              r'$node': 'button',
              'label': '再来一份',
              'on_tap': {
                r'$node': 'construct',
                'schema': 'lab/item@1',
                'args': {'from': get('id')},
              },
            })
            ..schemaValue = {
              'construct': {
                'args': {'from': 'text', 'name': 'text'},
              },
            };
      final opened = <String>[];
      await show(
        tester,
        projectionPage(backend, openStore(backend, _items), onOpen: opened.add),
      );
      await tester.tap(find.text('再来一份'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '新的');
      backend.tables[_items] = {
        'a': {'id': ref('N'), 'title': '新来的'},
        ...backend.tables[_items]!,
      };
      backend.push(_items);
      await tester.pumpAndSettle();
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      expect(backend.created, [
        [
          'lab/item@1',
          {'from': 'B', 'name': '新的'},
        ],
      ]);
      expect(opened, ['created']);
    });
  });

  group('实体详情', () {
    testWidgets('旧库的写入晚到，不解锁也不刷新新库的同名记录', (tester) async {
      final first = _recordLibrary('旧库');
      final second = _recordLibrary('新库');
      await show(tester, entityPage(first, 'A'));
      final old = first.heldWrites['A'] = Completer<void>();
      await tester.tap(find.byType(SynapCheckbox).first);
      await tester.pump();
      expect(first.writes, [_done('A')]);

      await show(tester, entityPage(second, 'A'));
      final next = second.heldWrites['A'] = Completer<void>();
      await tester.tap(find.byType(SynapCheckbox).first);
      await tester.pump();
      old.complete();
      await tester.pumpAndSettle();
      expect(find.text('已标记完成'), findsNothing);
      expect(second.reads, ['A']);
      await tester.tap(find.byType(SynapCheckbox).first);
      await tester.pump();
      expect(second.writes, [_done('A')], reason: '新库的写入仍在进行');

      next.complete();
      await tester.pumpAndSettle();
      expect(find.text('已标记完成'), findsOneWidget);
      expect(second.reads, ['A', 'A'], reason: '自己的写入完成后重读一次');
    });

    testWidgets('已切库但详情未重建时，旧勾选不能再写', (tester) async {
      final first = _recordLibrary('旧库');
      final second = _recordLibrary('新库');
      final workspace = await _workspace(first);
      await show(tester, entityPage(first, 'A', viewport: workspace.viewport));
      await _bind(workspace, second);
      await tester.tap(find.byType(SynapCheckbox).first);
      await tester.pumpAndSettle();
      expect(first.writes, isEmpty);
      expect(second.writes, isEmpty);
    });

    testWidgets('标题对话框打开期间切库，保存不写新库的同名记录', (tester) async {
      final first = _recordLibrary('旧库');
      final second = _recordLibrary('新库');
      await show(tester, entityPage(first, 'A'));
      await tester.tap(find.byTooltip('编辑标题'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '旧对话框');
      await show(tester, entityPage(second, 'A'));
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(first.writes, isEmpty);
      expect(second.writes, isEmpty);
      expect(find.text('旧对话框'), findsOneWidget, reason: '输入留着，用户还能取走');
    });

    testWidgets('标题对话框里的合法保存仍写原记录', (tester) async {
      final backend = _recordLibrary('A');
      await show(tester, entityPage(backend, 'A'));
      await tester.tap(find.byTooltip('编辑标题'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '新标题');
      await show(tester, entityPage(backend, 'A'));
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(backend.writes, [
        [
          'A',
          'std/Titled@1',
          'set_title',
          {'title': '新标题'},
        ],
      ]);
      expect(find.byType(TextField), findsNothing);
    });

    testWidgets('全屏正文编辑期间切库，保存不写新库的同名记录', (tester) async {
      final first = _recordLibrary('旧库');
      final second = _recordLibrary('新库');
      await show(tester, entityPage(first, 'A'));
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('专注全屏'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).last, '旧编辑器');
      await WritingShelf.release(first);
      await show(tester, entityPage(second, 'A'));
      await tester.tap(find.text('保存').last);
      await tester.pumpAndSettle();
      expect(first.writes, isEmpty);
      expect(second.writes, isEmpty);
      expect(find.text('旧编辑器'), findsOneWidget, reason: '输入留着，用户还能取走');
      await tester.tap(find.byTooltip('收起').last);
      await tester.pumpAndSettle();
      expect(find.text('旧编辑器'), findsNothing);
      expect(find.text('新库 的正文'), findsOneWidget);
      expect(second.writes, isEmpty);
    });

    testWidgets('详情页销毁后全屏仍能继续写，不能提交到已切换的库', (tester) async {
      final first = _recordLibrary('旧库');
      final second = _recordLibrary('新库');
      final workspace = await _workspace(first);
      await show(tester, entityPage(first, 'A', viewport: workspace.viewport));
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('专注全屏'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).last, '正在写');
      await _bind(workspace, second);
      await WritingShelf.release(first);
      await show(tester, entityPage(second, 'A', viewport: workspace.viewport));
      expect(find.text('正在写'), findsOneWidget);
      await tester.enterText(find.byType(TextField).last, '正在写的后半句');
      await tester.tap(find.text('保存').last);
      await tester.pumpAndSettle();
      expect(find.text('正在写的后半句'), findsOneWidget);
      expect(find.textContaining('没有连接到它所在的资料库'), findsOneWidget);
      await tester.tap(find.byTooltip('收起').last);
      await tester.pumpAndSettle();
      expect(find.text('新库 的正文'), findsOneWidget);
      expect(first.writes, isEmpty);
      expect(second.writes, isEmpty);
    });

    testWidgets('退出全屏保留正文，再次全屏保存只提交最后的文字', (tester) async {
      final backend = _recordLibrary('原文');
      await show(tester, entityPage(backend, 'A'));
      await tester.tap(find.text('编辑正文'));
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('专注全屏'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).last, '第一句');
      await tester.tap(find.byTooltip('收起').last);
      await tester.pumpAndSettle();
      expect(find.text('第一句'), findsOneWidget);
      expect(backend.writes, isEmpty);
      await tester.tap(find.byTooltip('专注全屏'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).last, '最终正文');
      await tester.tap(find.text('保存').last);
      await tester.pumpAndSettle();
      expect(backend.writes, [
        [
          'A',
          'std/HasText@1',
          'set_body',
          {'body': '最终正文'},
        ],
      ]);
    });

    testWidgets('对话框打开期间刷新目录或重读同一条记录，保存仍有效', (tester) async {
      final backend = _recordLibrary('A');
      await show(tester, entityPage(backend, 'A'));
      await tester.tap(find.byTooltip('编辑标题'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '新标题');
      backend.catalogValue = catalogOf(views: [viewMeta('lab/new')]);
      await show(tester, entityPage(backend, 'A'));
      expect(backend.reads, ['A', 'A']);
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(backend.writes, [
        [
          'A',
          'std/Titled@1',
          'set_title',
          {'title': '新标题'},
        ],
      ]);
    });

    testWidgets('旧详情回读晚于新目标，仍显示新目标', (tester) async {
      final backend = HostBackend(
        catalogValue: catalogOf(),
        entities: {
          for (final id in ['A', 'B'])
            id: entity(id, {
              'std/Titled@1': {'title': '记录 $id'},
            }),
        },
        tables: {attachments: {}},
      );
      final slow = backend.heldReads['A'] = Completer<void>();
      await show(tester, entityPage(backend, 'A'), settle: false);
      await show(tester, entityPage(backend, 'B'));
      expect(find.text('记录 B'), findsOneWidget);
      slow.complete();
      await tester.pumpAndSettle();
      expect(find.text('记录 B'), findsOneWidget);
      expect(find.text('记录 A'), findsNothing);
    });
  });

  group('用途', () {
    HostBackend library() => HostBackend(
      catalogValue: catalogOf(),
      entities: {
        'A': entity('A', {
          'std/Titled@1': {'title': 'A'},
        }),
        'B': entity('B', {
          _check: {'done': false},
          'std/AttachedTo@1': {'subject': ref('A')},
        }),
      },
      tables: {
        attachments: {
          'A/b': {
            'id': ref('B'),
            'subject': ref('A'),
            'schema': 'lab/item@1',
            'title': 'B',
            'done': false,
          },
        },
      },
    );

    testWidgets('用途创建复核来源时工作区解绑，旧页面未重建也不能写', (tester) async {
      final backend = library();
      backend.catalogValue['schemas'] = [
        {
          'id': 'lab/item@1',
          'entry': {'label': '增加用途', 'subject': 'subject'},
        },
      ];
      backend.schemaValue = {
        'construct': {
          'args': {'subject': 'ref'},
        },
      };
      final workspace = await _workspace(backend);
      await show(
        tester,
        entityPage(backend, 'A', viewport: workspace.viewport),
      );
      final read = backend.heldReads['A'] = Completer<void>();
      await tester.tap(find.text('增加用途'));
      await tester.pump();
      expect(backend.reads, ['A', 'A']);
      await _bind(workspace, library());
      read.complete();
      await tester.pumpAndSettle();
      expect(backend.created, isEmpty);
      expect(find.textContaining('操作失败'), findsNothing);
    });

    for (final (label, tap, write) in <(String, Finder, List<Object?>)>[
      ('勾选', find.byType(SynapCheckbox), _done('B')),
      (
        '解除',
        find.byTooltip('解除挂载'),
        ['B', 'std/AttachedTo@1', 'detach', <String, dynamic>{}],
      ),
    ]) {
      testWidgets('$label：条件都成立时写 B 一次，重复点击不重发', (tester) async {
        final backend = library();
        await show(tester, entityPage(backend, 'A'));
        final read = backend.heldReads['B'] = Completer<void>();
        await tester.tap(tap);
        await tester.pump();
        await tester.tap(tap, warnIfMissed: false);
        await tester.pump();
        read.complete();
        await tester.pumpAndSettle();
        expect(backend.writes, [write]);
      });

      for (final (reason, change) in <(String, void Function(HostBackend))>[
        (
          '改挂',
          (b) => b.entities['B']!['traits'] = {
            _check: {'done': false},
            'std/AttachedTo@1': {'subject': ref('elsewhere')},
          },
        ),
        ('B 被删除', (b) => b.entities['B']!['deleted'] = true),
        ('B 冲突', (b) => b.entities['B']!['heads'] = 2),
        ('B 换了类型', (b) => b.entities['B']!['schema'] = 'lab/other@1'),
        ('窗口离线', (b) => b.live(attachments).single.fail(StateError('断开'))),
        (
          'B 退出窗口',
          (b) {
            b.tables[attachments] = {};
            b.push(attachments);
          },
        ),
      ]) {
        testWidgets('$label：预检期间$reason则拒绝', (tester) async {
          final backend = library();
          await show(tester, entityPage(backend, 'A'));
          final read = backend.heldReads['B'] = Completer<void>();
          await tester.tap(tap);
          await tester.pump();
          change(backend);
          read.complete();
          await tester.pumpAndSettle();
          expect(backend.writes, isEmpty);
          expect(find.textContaining('操作失败'), findsOneWidget);
        });
      }

      testWidgets('$label：用途预检期间解绑，页面重建前也不写', (tester) async {
        final backend = library();
        final workspace = await _workspace(backend);
        await show(
          tester,
          entityPage(backend, 'A', viewport: workspace.viewport),
        );
        final read = backend.heldReads['B'] = Completer<void>();
        await tester.tap(tap);
        await tester.pump();
        expect(backend.reads.last, 'B');
        await _bind(workspace, library());
        read.complete();
        await tester.pumpAndSettle();
        expect(backend.writes, isEmpty);
        expect(find.textContaining('操作失败'), findsNothing);
      });

      testWidgets('$label：来源换版或切库后不写', (tester) async {
        final backend = library();
        backend.entities['A']!['history'] = [
          {'block': 'v1'},
        ];
        await show(tester, entityPage(backend, 'A'));
        backend.entities['A']!['history'] = [
          {'block': 'v2'},
        ];
        await tester.tap(tap);
        await tester.pumpAndSettle();
        expect(find.textContaining('来源已更新'), findsOneWidget);
        expect(backend.writes, isEmpty);

        final first = library();
        final second = library();
        await show(tester, const SizedBox.shrink());
        await show(tester, entityPage(first, 'A'));
        final read = first.heldReads['B'] = Completer<void>();
        await tester.tap(tap);
        await tester.pump();
        await show(tester, entityPage(second, 'A'));
        read.complete();
        await tester.pumpAndSettle();
        expect(first.writes, isEmpty);
        expect(second.writes, isEmpty);
      });
    }
  });

  group('视图和窗口的先后', () {
    HostBackend library() => HostBackend(
      catalogValue: catalogOf(
        views: [
          viewMeta(
            'lab/nest',
            density: ['page'],
            traits: [_host],
            revision: 'r1',
          ),
        ],
      ),
      entities: {
        'P': entity('P', {
          _host: {'box': 'one'},
        }),
      },
      tables: {attachments: {}},
      views: {'lab/nest': container(_items, prefix: get('Host.box'))},
    );

    testWidgets('旧修订的 AST 晚到，不与新目录拼在一起', (tester) async {
      final backend = library()..views['lab/nest'] = text('第一版');
      final slow = backend.heldViews['lab/nest'] = Completer<void>();
      await show(tester, entityPage(backend, 'P'));
      expect(find.text('第一版'), findsNothing);
      backend.heldViews.clear();
      backend.views['lab/nest'] = text('第二版');
      backend.catalogValue = catalogOf(
        views: [
          viewMeta(
            'lab/nest',
            density: ['page'],
            traits: [_host],
            revision: 'r2',
          ),
        ],
      );
      await show(tester, entityPage(backend, 'P'));
      expect(find.text('第二版'), findsOneWidget);
      backend.views['lab/nest'] = text('第一版');
      slow.complete();
      await tester.pumpAndSettle();
      expect(find.text('第二版'), findsOneWidget);
      expect(find.text('第一版'), findsNothing);
    });

    testWidgets('写入后容器前缀变化或换成另一条记录：旧窗口释放，迟到帧无效', (tester) async {
      final backend = library()
        ..views['lab/nest'] = column([
          container(_items, prefix: get('Host.box')),
          callButton('换箱', _host, 'set_box', {'box': 'two'}),
        ])
        ..entities['Q'] = entity('Q', {
          _host: {'box': 'three'},
        });
      List<Map<String, dynamic>> box(String title) => [
        row('1', {'title': title}),
      ];
      await show(tester, entityPage(backend, 'P'));
      final one = backend.live(_items).single;
      expect(one.subjects.values, ['one']);
      one.answer((_) => box('一号箱'));
      await tester.pump();
      expect(find.text('一号箱'), findsOneWidget);

      backend.entities['P']!['traits'] = {
        _host: {'box': 'two'},
      };
      await tester.tap(find.text('换箱'));
      await tester.pumpAndSettle();
      expect(backend.reads, ['P', 'P'], reason: '写入完成后重读一次');
      expect(one.cancelled, isTrue);
      final two = backend.live(_items).single;
      expect(two.subjects.values, ['two']);
      one.answer((_) => box('一号箱'));
      await tester.pump();
      expect(find.text('一号箱'), findsNothing, reason: '前缀变了，旧行不能留着');
      two.answer((_) => box('二号箱'));
      await tester.pump();
      expect(find.text('二号箱'), findsOneWidget);

      await show(tester, entityPage(backend, 'Q'));
      expect(two.cancelled, isTrue);
      final three = backend.live(_items).single;
      expect(three.subjects.values, ['three']);
      three.answer((_) => box('三号箱'));
      two.answer((_) => box('二号箱'));
      await tester.pump();
      expect(find.text('三号箱'), findsOneWidget);
      expect(find.text('二号箱'), findsNothing);
      expect(backend.viewLoads, ['lab/nest'], reason: '同一修订不重取');
    });

    testWidgets('根视图取不到时，重试期间页面和正在编辑的正文都留着', (tester) async {
      final backend = HostBackend(
        catalogValue: catalogOf(
          views: [
            viewMeta(
              'lab/board',
              slot: 'root',
              density: ['page'],
              traits: ['std/Context@1'],
            ),
          ],
        ),
        entities: {
          'K': entity('K', {
            'std/Titled@1': {'title': '情景'},
            'std/HasText@1': {'body': '情景正文'},
            'std/Context@1': {'members': <dynamic>[]},
          }),
        },
        tables: {attachments: {}},
      );
      await show(tester, entityPage(backend, 'K'));
      expect(find.text('情景正文'), findsOneWidget);
      final retry = backend.heldViews['lab/board'] = Completer<void>();
      await tester.tap(find.text('编辑正文'));
      await tester.pump();
      expect(find.byType(TextField), findsOneWidget);
      expect(backend.of(attachments), hasLength(1), reason: '用途窗口不重开');
      retry.complete();
      await tester.pumpAndSettle();
      expect(find.byType(TextField), findsOneWidget);
    });

    testWidgets('离开再进入只留一条订阅；页面借来的窗口不被子树关掉', (tester) async {
      final backend = library()
        ..catalogValue = catalogOf(
          views: [
            viewMeta(
              'lab/nest',
              slot: 'children',
              density: ['card'],
              projection: 'lab/top',
            ),
          ],
        )
        ..views['lab/nest'] = container(_items)
        ..tables['lab/top'] = {
          'P': {'id': ref('P'), 'title': '外层'},
        };
      final store = openStore(backend, 'lab/top');
      for (var i = 0; i < 3; i++) {
        await show(tester, projectionPage(backend, store, lens: 'card'));
        expect(backend.live(_items), hasLength(1));
        backend.push('lab/top');
        await show(tester, projectionPage(backend, store, lens: 'card'));
        expect(backend.live(_items), hasLength(1), reason: '重建不重复订阅');
        await show(tester, const SizedBox.shrink());
        expect(backend.live(_items), isEmpty);
      }
      expect(backend.of(_items), hasLength(3));
      expect(backend.of('lab/top'), hasLength(1));
      expect(backend.live('lab/top'), hasLength(1));
      for (final watch in backend.of(_items)) {
        watch.answer(
          (_) => [
            row('1', {'title': '迟到'}),
          ],
        );
      }
      await tester.pump();
      expect(tester.takeException(), isNull);
    });

    testWidgets('新行让窗口开始需要预览时，正在读的位置不变', (tester) async {
      final backend = HostBackend(
        catalogValue: catalogOf(),
        tables: {
          todos: {
            for (var i = 10; i < 50; i++)
              'k$i': {'id': ref('T$i'), 'title': '待办 $i', 'done': false},
          },
        },
      );
      final store = openStore(backend, todos);
      await show(
        tester,
        projectionPage(backend, store),
        size: const Size(900, 700),
      );
      await tester.drag(find.text('待办 14'), const Offset(0, -400));
      await tester.pumpAndSettle();
      ScrollPosition position() =>
          tester.state<ScrollableState>(find.byType(Scrollable).first).position;
      final before = position().pixels;
      expect(before, greaterThan(100));
      backend.tables[todos]!['k60'] = {
        'id': ref('T60'),
        'subject': ref('A'),
        'done': false,
      };
      backend.push(todos);
      await tester.pumpAndSettle();
      expect(position().pixels, before);
    });
  });
}
