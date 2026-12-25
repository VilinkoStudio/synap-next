import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/shell/scene_actions.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/writing/writing.dart';

import 'support/writing_host_fixture.dart';

const _pageA = 'page-a';
const _pageB = 'page-b';
const _spaceA = 'space-a';
const _spaceB = 'space-b';
const _row = 'note-1';
const _todo = 'synap.workspace/todo@1';
const _book = 'project/book@1';
const _feed = 'project/feed';
const _unresolved = 'project/open';
const _decisions = 'project/decisions';

Map<String, dynamic> _ref(String id) => {r'$ref': id};

Map<String, dynamic> _param(String name) => {r'$node': 'param', 'name': name};

Map<String, dynamic> _get(String path) => {r'$node': 'get', 'path': path};

Map<String, dynamic> _tab(String title, String projection) => {
  r'$node': 'section',
  'title': title,
  'collapsible': false,
  'child': {
    r'$node': 'container',
    'projection': projection,
    'lens': 'tab',
    'item_density': 'row',
    'key_prefix': _param('entity_ref'),
  },
};

Map<String, dynamic> _createButton(
  String label,
  String kind, {
  String schema = 'mem/note@1',
}) => {
  r'$node': 'button',
  'label': label,
  'on_tap': {
    r'$node': 'construct',
    'schema': schema,
    'args': {
      'text': _param('input'),
      'kind': kind,
      'subject': _get('Stream.subject'),
    },
  },
};

Map<String, dynamic> _bookRender({bool includeDecision = true}) => {
  r'$node': 'col',
  'align': 'stretch',
  'children': [
    _tab('记录', _feed),
    _tab('未解决', _unresolved),
    _tab('决策', _decisions),
    if (includeDecision) _createButton('决策', 'decision'),
    _createButton('摩擦', 'friction'),
    _createButton('待办', 'todo'),
    _createButton('不该出现', 'secret', schema: 'ghost/hidden@1'),
  ],
};

Map<String, dynamic> _page(String id, String title, String entity) => {
  'key': id,
  'value': {'id': _ref(id), 'title': title, 'entity': _ref(entity)},
};

class _Backend extends SynapBackend with DraftWrites, WritingHostFixture {
  final writes = <Map<String, dynamic>>[];
  final members = <Map<String, dynamic>>[];
  final searches = <String>[];
  final deleted = <String>[];
  var noteIsMember = false;
  Future<void> Function(String id)? beforeRead;
  final _windows = <MultiStreamController<WatchFrame>>{};
  var _next = 0;

  final pages = [_page(_pageA, '项目甲', _spaceA), _page(_pageB, '项目乙', _spaceB)];
  var revision = 'r';
  var includeDecision = true;

  Map<String, dynamic> _space(String id, String subject) => {
    'id': id,
    'schema': 'project/space@1',
    'heads': 1,
    'writable': true,
    'traits': {
      'std/Titled@1': {'title': id},
      'std/Context@1': {
        'members': [if (id == _spaceA && noteIsMember) _ref(_row)],
      },
      'project/Stream@1': {'subject': subject},
    },
  };

  Map<String, dynamic> get catalogValue => {
    'schemas': [
      {'id': 'std/record@1'},
      {'id': 'mem/note@1'},
      {'id': 'lab/secret@1'},
      {
        'id': _todo,
        'entry': {
          'subject': 'subject',
          'label': '基于此新建待办',
          'prefill': 'title',
          'requires': 'std/HasText@1',
        },
      },
    ],
    'projections': [
      {'name': workspacePages},
      {'name': workspaceAllPages},
      {'name': _feed},
      {'name': _unresolved},
      {'name': _decisions},
    ],
    'views': [
      {
        'id': _book,
        'plugin': 'project',
        'revision': revision,
        'slot': 'root',
        'density': ['page'],
        'label': '项目',
        'match': {
          'schema': 'project/space@1',
          'traits': ['std/Titled@1', 'std/Context@1', 'project/Stream@1'],
        },
      },
    ],
  };

  Map<String, dynamic> _results(Map<String, dynamic> queries) {
    final results = <String, dynamic>{};
    for (final entry in queries.entries) {
      final query = entry.value is Map ? entry.value as Map : const {};
      final projection = query['projection'];
      results[entry.key] = {
        'rows': projection == workspacePages || projection == workspaceAllPages
            ? pages
            : const <dynamic>[],
        'next': null,
      };
    }
    return {'type': 'snapshot', 'snapshot': 's', 'results': results};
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
      _results(queries);

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      Stream.multi((sink) {
        _windows.add(sink);
        sink.onCancel = () async {
          _windows.remove(sink);
        };
        sink.add(_results(queries));
      });

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    if (beforeRead != null) await beforeRead!(id);
    if (id == _spaceA) return _space(_spaceA, '主题甲');
    if (id == _spaceB) return _space(_spaceB, '主题乙');
    if (id == _row) {
      return {
        'id': _row,
        'schema': 'std/record@1',
        'heads': 1,
        'writable': true,
        'traits': {
          'std/HasText@1': {'body': '原文'},
          'std/Titled@1': {'title': '原文'},
        },
      };
    }
    return {'id': id, 'error': 'missing'};
  }

  @override
  Future<List<dynamic>> search(
    String query, {
    int? limit,
    String? draft,
  }) async {
    searches.add(query);
    return [
      {'id': _ref('other-doc'), 'title': '无关纪要', 'excerpt': '另一条'},
      {'id': _ref('doc-9'), 'title': '会议纪要', 'excerpt': '上周结论'},
    ];
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {
    'id': id,
    'construct': {
      'args': switch (id) {
        'mem/note@1' => {'text': 'text', 'kind': 'text', 'subject': 'text'},
        _todo => {'subject': 'ref?', 'title': 'text'},
        'std/record@1' => {'body': 'text'},
        _ => {'text': 'text'},
      },
    },
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
    'revision': revision,
    'render': id == _book
        ? _bookRender(includeDecision: includeDecision)
        : const <String, dynamic>{},
  };

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    final id = 'new-${++_next}';
    writes.add({
      'id': id,
      'schema': schema,
      'args': Map<String, dynamic>.from(args),
      'draft': draft,
    });
    return id;
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    members.add({
      'id': id,
      'trait': trait,
      'method': method,
      'args': Map<String, dynamic>.from(args),
      'draft': draft,
    });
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
  ) async => {'applied': true};

  @override
  Future<void> deleteEntity(String id, {String? draft}) async {
    deleted.add(id);
  }

  @override
  Future<void> close() async {
    for (final window in _windows.toList()) {
      window.close();
    }
  }
}

class _Host extends StatefulWidget {
  const _Host({
    required this.backend,
    required this.viewport,
    required this.initialText,
  });

  final _Backend backend;
  final WorkspaceViewport viewport;
  final String initialText;

  @override
  State<_Host> createState() => _HostState();
}

class _HostState extends State<_Host> {
  String? result;
  String? error;

  Future<void> _run(Future<String?> Function() action) async {
    try {
      final id = await action();
      if (mounted) {
        setState(() {
          result = id;
          error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    }
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    body: Column(
      children: [
        TextButton(
          onPressed: () => _run(
            () => showSceneCreateMenu(
              context,
              backend: widget.backend,
              viewport: widget.viewport,
              initialText: widget.initialText,
              writing: WritingShelf.of(widget.backend).at(
                widget.viewport,
                'here',
              )..text.text = widget.initialText,
            ),
          ),
          child: const Text('打开创建'),
        ),
        TextButton(
          onPressed: () => _run(() async {
            await showSceneRowActions(
              context,
              backend: widget.backend,
              contextId: widget.viewport.currentPage!.entityId!,
              entityId: _row,
              viewport: widget.viewport,
            );
            return null;
          }),
          child: const Text('打开行操作'),
        ),
        if (result != null) Text('结果 $result'),
        if (error != null) Text(error!),
      ],
    ),
  );
}

Future<({_Backend backend, WorkspaceController workspace})> _open(
  WidgetTester tester, {
  required Size size,
  String initialText = '先记下决定',
  String page = _pageA,
  List<String>? protectedPages,
  bool noteIsMember = false,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  final backend = _Backend()..noteIsMember = noteIsMember;
  addTearDown(backend.close);
  final workspace = WorkspaceController();
  addTearDown(workspace.dispose);
  await workspace.bind(
    backend,
    [workspacePages, workspaceAllPages],
    protectedPages: protectedPages,
    initialPage: page,
    remember: (_) {},
    onDirectoryChanged: () {},
    onError: (error) => fail('$error'),
  );
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: _Host(
        backend: backend,
        viewport: workspace.viewport,
        initialText: initialText,
      ),
    ),
  );
  await tester.pumpAndSettle();
  return (backend: backend, workspace: workspace);
}

Map<String, dynamic> _created(_Backend backend, String schema) =>
    backend.writes.where((write) => write['schema'] == schema).single;

void main() {
  const sizes = [Size(1280, 800), Size(390, 844)];

  for (final size in sizes) {
    final label = '${size.width.toInt()}x${size.height.toInt()}';

    testWidgets('$label 创建菜单只列出目录内钉死动作，预设写入当前情景', (tester) async {
      final env = await _open(tester, size: size);
      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();

      expect(find.text('决策'), findsOneWidget);
      expect(find.text('摩擦'), findsOneWidget);
      expect(find.text('待办'), findsOneWidget);
      expect(find.text('关联资料'), findsOneWidget);
      expect(find.text('不该出现'), findsNothing);
      expect(find.text('lab/secret@1'), findsNothing);
      expect(find.text('新建记录'), findsNothing);

      await tester.tap(find.text('决策'));
      await tester.pumpAndSettle();
      expect(find.text('正文'), findsOneWidget);
      expect(find.text('kind'), findsNothing);
      expect(find.text('subject'), findsNothing);
      expect(
        tester.widget<TextField>(find.byType(TextField)).controller!.text,
        '先记下决定',
      );

      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      final write = _created(env.backend, 'mem/note@1');
      expect(write['args'], {
        'text': '先记下决定',
        'kind': 'decision',
        'subject': '主题甲',
      });
      expect(
        env.backend.members.where(
          (call) =>
              call['id'] == _spaceA &&
              call['method'] == 'add_member' &&
              (call['args']['member'] as Map)[r'$ref'] == write['id'],
        ),
        isNotEmpty,
      );
      expect(env.backend.members.any((call) => call['id'] == _spaceB), isFalse);
    });

    testWidgets('$label 取消表单和资料选择都不写入', (tester) async {
      final env = await _open(tester, size: size);
      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('决策'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('取消'));
      await tester.pumpAndSettle();
      expect(env.backend.writes, isEmpty);

      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('关联资料'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('取消'));
      await tester.pumpAndSettle();
      expect(env.backend.writes, isEmpty);
      expect(env.backend.members, isEmpty);
      await tester.pump(const Duration(seconds: 5));
    });

    testWidgets('$label 关联资料按搜索点选，不取第一条命中', (tester) async {
      final env = await _open(tester, size: size);
      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('关联资料'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '纪要');
      await tester.tap(find.byTooltip('搜索'));
      await tester.pumpAndSettle();
      expect(env.backend.searches, ['纪要']);
      expect(find.text('无关纪要'), findsOneWidget);
      await tester.tap(find.text('会议纪要'));
      await tester.pumpAndSettle();

      final write = _created(env.backend, 'std/record@1');
      expect(write['args']['body'], '先记下决定');
      expect(write['args']['attributes'], {
        'source': {r'$ref': 'doc-9'},
      });
      expect(
        env.backend.members.where((call) => call['id'] == _spaceA),
        isNotEmpty,
      );
    });

    testWidgets('$label 换页后旧创建入口不再落到任一情景', (tester) async {
      final env = await _open(tester, size: size);
      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('决策'));
      await tester.pumpAndSettle();
      env.workspace.viewport.selectPage(_pageB);
      await tester.pump();
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      expect(env.backend.writes, isEmpty);
      expect(env.backend.members, isEmpty);
      expect(find.textContaining('记录位置已变化'), findsOneWidget);
      await tester.pump(const Duration(seconds: 5));
    });

    testWidgets('$label 表单打开后匹配根动作消失则不写入', (tester) async {
      final env = await _open(tester, size: size);
      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('决策'));
      await tester.pumpAndSettle();
      env.backend.includeDecision = false;
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      expect(env.backend.writes, isEmpty);
      expect(env.backend.members, isEmpty);
      await tester.pump(const Duration(seconds: 5));
    });

    testWidgets('$label 表单打开后视图换版但同名动作仍在也不写入', (tester) async {
      final env = await _open(tester, size: size);
      await tester.tap(find.text('打开创建'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('决策'));
      await tester.pumpAndSettle();
      env.backend.revision = 'r2';
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      expect(env.backend.writes, isEmpty);
      expect(env.backend.members, isEmpty);
      await tester.pump(const Duration(seconds: 5));
    });

    testWidgets('$label 行操作接着写挂 previous，待办独立挂到来源', (tester) async {
      final env = await _open(tester, size: size, initialText: '');
      await tester.tap(find.text('打开行操作'));
      await tester.pumpAndSettle();
      expect(find.text('接着写'), findsOneWidget);
      expect(find.text('基于此新建待办'), findsOneWidget);

      await tester.tap(find.text('接着写'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '续写一句');
      await tester.pump();
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      final follow = _created(env.backend, 'std/record@1');
      expect(follow['args']['body'], '续写一句');
      expect(follow['args']['attributes'], {
        'previous': {r'$ref': _row},
      });
      expect(
        env.backend.members.where(
          (call) =>
              call['id'] == _spaceA &&
              (call['args']['member'] as Map)[r'$ref'] == follow['id'],
        ),
        isNotEmpty,
      );

      await tester.tap(find.text('打开行操作'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('基于此新建待办'));
      await tester.pumpAndSettle();
      expect(find.text('标题'), findsOneWidget);
      expect(find.textContaining('subject'), findsNothing);
      await tester.enterText(find.byType(TextField), '跟进原文');
      await tester.pump();
      await tester.tap(find.text('创建'));
      await tester.pumpAndSettle();
      final todo = _created(env.backend, _todo);
      expect(todo['args'], {
        'title': '跟进原文',
        'subject': {r'$ref': _row},
      });
      expect(todo['draft'], isNull);
    });

    testWidgets('$label 行操作取消删除笔记不写入', (tester) async {
      final env = await _open(
        tester,
        size: size,
        initialText: '',
        protectedPages: const [],
        noteIsMember: true,
      );
      await tester.tap(find.text('打开行操作'));
      await tester.pumpAndSettle();
      expect(find.text('删除笔记'), findsOneWidget);
      expect(find.text('移出情景'), findsOneWidget);
      await tester.tap(find.text('删除笔记'));
      await tester.pumpAndSettle();
      expect(find.text('删除笔记？'), findsOneWidget);
      await tester.tap(find.text('取消'));
      await tester.pumpAndSettle();
      expect(env.backend.deleted, isEmpty);
      expect(
        env.backend.members.where((call) => call['method'] == 'remove_member'),
        isEmpty,
      );
    });

    testWidgets('$label 行操作确认删除笔记只删记录', (tester) async {
      final env = await _open(
        tester,
        size: size,
        initialText: '',
        protectedPages: const [],
        noteIsMember: true,
      );
      await tester.tap(find.text('打开行操作'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('删除笔记'));
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('删除笔记'),
        ),
      );
      await tester.pumpAndSettle();
      expect(env.backend.deleted, [_row]);
      expect(
        env.backend.members.where((call) => call['method'] == 'remove_member'),
        isEmpty,
      );
    });

    for (final action in ['删除笔记', '移出情景']) {
      testWidgets('$label 确认$action 后读取期间切库不写入', (tester) async {
        final env = await _open(
          tester,
          size: size,
          protectedPages: const [],
          noteIsMember: true,
        );
        await tester.tap(find.text('打开行操作'));
        await tester.pumpAndSettle();
        await tester.tap(find.text(action));
        await tester.pumpAndSettle();
        final next = _Backend();
        addTearDown(next.close);
        final switchingOn = action == '移出情景' ? _spaceA : _row;
        env.backend.beforeRead = (id) async {
          if (id != switchingOn) return;
          env.backend.beforeRead = null;
          await env.workspace.bind(
            next,
            [workspacePages, workspaceAllPages],
            protectedPages: const [],
            initialPage: _pageA,
            remember: (_) {},
            onDirectoryChanged: () {},
            onError: (error) => fail('$error'),
          );
        };
        await tester.tap(
          find.descendant(
            of: find.byType(AlertDialog),
            matching: find.text(action),
          ),
        );
        await tester.pumpAndSettle();
        expect(env.backend._windows, isEmpty);
        expect(env.workspace.isBoundTo(next), isTrue);
        expect(next._windows, isNotEmpty);
        for (final backend in [env.backend, next]) {
          expect(backend.deleted, isEmpty);
          expect(backend.members, isEmpty);
        }
      });
    }

    testWidgets('$label 移出情景与删除分开，旧宿主仍可移出', (tester) async {
      final env = await _open(
        tester,
        size: size,
        initialText: '',
        noteIsMember: true,
      );
      await tester.tap(find.text('打开行操作'));
      await tester.pumpAndSettle();
      expect(find.text('删除笔记'), findsNothing);
      expect(find.text('移出情景'), findsOneWidget);
      await tester.tap(find.text('移出情景'));
      await tester.pumpAndSettle();
      expect(find.text('移出情景？'), findsOneWidget);
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('移出情景'),
        ),
      );
      await tester.pumpAndSettle();
      expect(env.backend.deleted, isEmpty);
      expect(
        env.backend.members.where(
          (call) =>
              call['id'] == _spaceA &&
              call['method'] == 'remove_member' &&
              (call['args']['member'] as Map)[r'$ref'] == _row,
        ),
        isNotEmpty,
      );
    });

    testWidgets('$label 非成员不因行操作上下文提供移出', (tester) async {
      await _open(
        tester,
        size: size,
        initialText: '',
        protectedPages: const [],
      );
      await tester.tap(find.text('打开行操作'));
      await tester.pumpAndSettle();
      expect(find.text('删除笔记'), findsOneWidget);
      expect(find.text('移出情景'), findsNothing);
    });
  }
}
