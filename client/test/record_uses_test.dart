import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';

const _todo = 'synap.workspace/todo@1';
const _source = {r'$ref': 'A'};
const _catalog = <String, dynamic>{
  'schemas': [
    {
      'id': 'std/record@1',
      'traits': ['std/HasText@1', 'std/Titled@1'],
    },
    {
      'id': _todo,
      'entry': {
        'subject': 'subject',
        'label': '基于此新建待办',
        'prefill': 'title',
        'requires': 'std/HasText@1',
      },
    },
    {
      'id': 'std/check@1',
      'entry': {
        'subject': 'subject',
        'label': '添加勾选',
        'provides': 'std/Checkable@1',
      },
    },
    {
      'id': 'sample/review@1',
      'entry': {'subject': 'source', 'label': '复习', 'requires': 'std/Titled@1'},
    },
  ],
  'projections': [
    {'name': 'std/attachments'},
  ],
};

class _Backend extends Fake implements SynapBackend {
  final frames = StreamController<WatchFrame>();
  final created = <Map<String, dynamic>>[];
  final writes = <Map<String, dynamic>>[];
  Map<String, dynamic>? query;
  String subject = 'A';
  bool done = false;
  int heads = 1;
  String? opened;
  final reads = <String>[];
  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'render': id == 'use-title'
        ? {
            r'$node': 'text',
            'value': {r'$node': 'get', 'path': 'Titled.title'},
          }
        : {
            r'$node': 'button',
            'label': '插件完成',
            'on_tap': {
              r'$node': 'call',
              'trait': 'std/Checkable@1',
              'method': 'set_done',
              'args': {'done': true},
            },
          },
  };

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {
    'id': id,
    if (id == _todo || id == 'std/check@1')
      'construct': {
        'args': {'subject': 'ref?', if (id == _todo) 'title': 'text'},
      },
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    reads.add(id);
    return {
      'id': id,
      'schema': id == 'A' ? 'std/record@1' : _todo,
      'heads': id == 'A' ? 1 : heads,
      'traits': {
        if (id == 'A') ...{
          'std/HasText@1': {'body': 'one two three'},
          'std/Attributes@1': {'attributes': {}},
        } else ...{
          'std/AttachedTo@1': {
            'subject': {r'$ref': subject},
          },
          'std/Checkable@1': {'done': done},
        },
      },
    };
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    created.add({'schema': schema, 'args': args});
    return 'B';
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
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    query = queries.values.single as Map<String, dynamic>;
    return frames.stream;
  }

  void emit({bool attached = true}) {
    frames.add({
      'type': 'local',
      'results': {
        'main': {
          'rows': [
            if (attached)
              {
                'key': 'ab',
                'value': {
                  'subject': _source,
                  'id': {r'$ref': 'B'},
                  'schema': _todo,
                  'title': 'Direct todo',
                  'done': done,
                },
              },
            {
              'key': 'bc',
              'value': {
                'subject': {r'$ref': 'B'},
                'id': {r'$ref': 'C'},
                'schema': _todo,
                'title': 'Indirect todo',
              },
            },
          ],
        },
      },
    });
  }
}

Future<void> _show(
  WidgetTester tester,
  _Backend backend, {
  Map<String, dynamic> catalog = _catalog,
}) async {
  addTearDown(() {
    unawaited(backend.frames.close());
  });
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(
        body: LiveEntityPageView(
          backend: backend,
          catalog: catalog,
          entityId: 'A',
          onOpenEntity: (id) => backend.opened = id,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('挂载能力只来自直接行，插件操作先检查是否改挂', (tester) async {
    final backend = _Backend()..emit();
    await _show(
      tester,
      backend,
      catalog: {
        ..._catalog,
        'views': [
          {
            'id': 'use-title',
            'slot': 'title',
            'density': ['row'],
            'match': {
              'traits': ['std/Titled@1', 'std/AttachedTo@1'],
            },
          },
          {
            'id': 'use-check',
            'slot': 'lead',
            'density': ['row'],
            'match': {
              'traits': ['std/Checkable@1'],
            },
          },
        ],
      },
    );
    expect(find.text('Direct todo'), findsOneWidget);
    expect(find.text('插件完成'), findsOneWidget);
    expect(find.text('Indirect todo'), findsNothing);
    expect(backend.reads, ['A']);
    await tester.tap(find.text('插件完成'));
    await tester.pumpAndSettle();
    expect(backend.writes.single['id'], 'B');
    backend.subject = 'elsewhere';
    await tester.tap(find.text('插件完成'));
    await tester.pumpAndSettle();
    expect(backend.writes, hasLength(1));
  });
  testWidgets(
    'selection seeds only the editable title; the source stays bound',
    (tester) async {
      final backend = _Backend();
      await _show(tester, backend);
      expect(find.text('复习'), findsNothing);
      expect(find.text('one two three'), findsOneWidget);
      expect(find.text('std/Attributes@1'), findsNothing);
      expect(find.text('删除笔记'), findsNothing);
      expect(find.text('移出情景'), findsNothing);
      final body = tester.widget<SelectableText>(find.byType(SelectableText));
      body.onSelectionChanged!(
        const TextSelection(baseOffset: 7, extentOffset: 4),
        SelectionChangedCause.drag,
      );
      await tester.tap(find.text('基于此新建待办'));
      await tester.pumpAndSettle();
      expect(find.byType(TextField), findsOneWidget);
      expect(find.textContaining('subject'), findsNothing);
      expect(find.text('类型'), findsNothing);
      expect(
        tester.widget<TextField>(find.byType(TextField)).controller!.text,
        'two',
      );
      await tester.enterText(find.byType(TextField), 'Edited');
      await tester.pump();
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      expect(backend.created.single, {
        'schema': _todo,
        'args': {'title': 'Edited', 'subject': _source},
      });
      expect(backend.writes, isEmpty);
    },
  );

  testWidgets('a provided check needs only one tap and does not edit A', (
    tester,
  ) async {
    final backend = _Backend();
    await _show(tester, backend);
    await tester.tap(find.text('添加勾选'));
    await tester.pumpAndSettle();
    expect(backend.created.single, {
      'schema': 'std/check@1',
      'args': {'subject': _source},
    });
    expect(backend.writes, isEmpty);
  });

  testWidgets('only direct rows react, open, toggle and detach B', (
    tester,
  ) async {
    final backend = _Backend()..emit();
    await _show(tester, backend);
    expect(backend.query!['projection'], 'std/attachments');
    expect(backend.query!['prefix'], [_source]);
    expect(find.text('Indirect todo'), findsNothing);
    await tester.tap(find.text('Direct todo'));
    expect(backend.opened, 'B');
    await tester.tap(find.byType(SynapCheckbox));
    await tester.pumpAndSettle();
    expect(backend.writes.single, {
      'id': 'B',
      'trait': 'std/Checkable@1',
      'method': 'set_done',
      'args': {'done': true},
    });
    backend.done = true;
    backend.emit();
    await tester.pumpAndSettle();
    expect(
      tester.widget<SynapCheckbox>(find.byType(SynapCheckbox)).value,
      isTrue,
    );
    await tester.tap(find.byTooltip('解除挂载'));
    await tester.pumpAndSettle();
    expect(backend.writes.last, {
      'id': 'B',
      'trait': 'std/AttachedTo@1',
      'method': 'detach',
      'args': {},
    });
    backend.emit(attached: false);
    await tester.pumpAndSettle();
    expect(find.text('Direct todo'), findsNothing);
    expect(find.byType(SynapCheckbox), findsNothing);
  });

  testWidgets('moved or conflicted B refuses stale actions', (tester) async {
    final backend = _Backend()..emit();
    await _show(tester, backend);
    backend.subject = 'elsewhere';
    await tester.tap(find.byTooltip('解除挂载'));
    await tester.pumpAndSettle();
    expect(find.textContaining('操作失败'), findsOneWidget);
    backend.subject = 'A';
    backend.heads = 2;
    await tester.tap(find.byType(SynapCheckbox));
    await tester.pumpAndSettle();
    expect(backend.writes, isEmpty);
  });

  testWidgets('a dialog cannot create after switching to another backend', (
    tester,
  ) async {
    final first = _Backend();
    final next = _Backend();
    await _show(tester, first);
    await tester.tap(find.text('基于此新建待办'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'Old draft');
    await _show(tester, next);
    await tester.tap(find.text('创建'));
    await tester.pumpAndSettle();
    expect(find.textContaining('来源已切换'), findsOneWidget);
    expect(first.frames.hasListener, isFalse);
    expect(first.created, isEmpty);
    expect(next.created, isEmpty);
  });

  testWidgets('old catalog does not infer uses from schema names', (
    tester,
  ) async {
    final backend = _Backend();
    await _show(
      tester,
      backend,
      catalog: const {
        'schemas': [
          {'id': _todo},
          {'id': 'std/check@1'},
        ],
      },
    );
    expect(find.text('添加勾选'), findsNothing);
    expect(find.text('基于此新建待办'), findsNothing);
    expect(find.textContaining('无法列出挂载用途'), findsOneWidget);
    expect(backend.query, isNull);
  });
}
