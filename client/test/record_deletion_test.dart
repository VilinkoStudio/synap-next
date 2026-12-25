import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';

const _page = 'page-a';
const _space = 'space-a';
const _note = 'note-1';
const _todo = 'todo-1';

Map<String, dynamic> _ref(String id) => {r'$ref': id};

Map<String, dynamic> _pageRow() => {
  'key': _page,
  'value': {'id': _ref(_page), 'title': '项目甲', 'entity': _ref(_space)},
};

class _Backend extends SynapBackend with DraftWrites {
  final deleted = <String>[];
  final calls = <Map<String, dynamic>>[];
  final _changes = StreamController<void>.broadcast();
  var heads = 1;
  var writable = true;
  var noteIsMember = false;
  var noteSchema = 'std/record@1';

  Map<String, dynamic> get catalogValue => {
    'schemas': [
      {'id': 'std/record@1'},
      {'id': 'synap.workspace/todo@1'},
      {'id': 'std/context@1'},
    ],
    'projections': [
      {'name': workspacePages},
      {'name': workspaceAllPages},
    ],
    'views': const <dynamic>[],
  };

  Map<String, dynamic> _results(Map<String, dynamic> queries) {
    final results = <String, dynamic>{};
    for (final entry in queries.entries) {
      final query = entry.value is Map ? entry.value as Map : const {};
      final projection = query['projection'];
      results[entry.key] = {
        'rows': projection == workspacePages || projection == workspaceAllPages
            ? [_pageRow()]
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
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield _results(queries);
    await for (final _ in _changes.stream) {
      yield _results(queries);
    }
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    if (id == _space) {
      return {
        'id': _space,
        'schema': 'std/context@1',
        'heads': 1,
        'writable': true,
        'traits': {
          'std/Titled@1': {'title': '项目甲'},
          'std/Context@1': {
            'members': [if (noteIsMember) _ref(_note)],
          },
        },
      };
    }
    if (id == _note) {
      return {
        'id': _note,
        'schema': noteSchema,
        'heads': heads,
        'writable': writable,
        'traits': {
          'std/Titled@1': {'title': '原文'},
          'std/HasText@1': {'body': '原文'},
        },
      };
    }
    if (id == _todo) {
      return {
        'id': _todo,
        'schema': 'synap.workspace/todo@1',
        'heads': 1,
        'writable': true,
        'traits': {
          'std/Titled@1': {'title': '跟进'},
          'std/Checkable@1': {'done': false},
        },
      };
    }
    return {'id': id, 'error': 'missing'};
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {
    'id': id,
    'construct': {
      'args': {'body': 'text'},
    },
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
    'revision': 'r',
    'render': const <String, dynamic>{},
  };

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async => 'new';

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    calls.add({
      'id': id,
      'trait': trait,
      'method': method,
      'args': Map<String, dynamic>.from(args),
    });
  }

  @override
  Future<void> deleteEntity(String id, {String? draft}) async {
    deleted.add(id);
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
  Future<void> close() => _changes.close();
}

Future<({_Backend backend, WorkspaceController workspace})> _open(
  WidgetTester tester, {
  required Size size,
  List<String>? protectedPages = const [],
  bool bindWorkspace = true,
  bool noteIsMember = false,
  int heads = 1,
  bool writable = true,
  bool openNote = true,
  String entityId = _note,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  final backend = _Backend()
    ..noteIsMember = noteIsMember
    ..heads = heads
    ..writable = writable;
  addTearDown(backend.close);
  final workspace = WorkspaceController();
  addTearDown(workspace.dispose);
  if (bindWorkspace) {
    await workspace.bind(
      backend,
      [workspacePages, workspaceAllPages],
      protectedPages: protectedPages,
      initialPage: _page,
      remember: (_) {},
      onDirectoryChanged: () {},
      onError: (error) => fail('$error'),
    );
    if (openNote) workspace.viewport.openEntity(entityId);
  }
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(
        body: LiveEntityPageView(
          backend: backend,
          catalog: backend.catalogValue,
          entityId: entityId,
          viewport: bindWorkspace ? workspace.viewport : null,
          onOpenEntity: (_) {},
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return (backend: backend, workspace: workspace);
}

/// 删除和移出收在标题旁的「更多操作」菜单里。
Future<void> _openMenu(WidgetTester tester) async {
  await tester.tap(find.byTooltip('更多操作'));
  await tester.pumpAndSettle();
}

void main() {
  const sizes = [Size(1280, 800), Size(390, 844)];

  for (final size in sizes) {
    final label = '${size.width.toInt()}x${size.height.toInt()}';

    testWidgets('$label 笔记详情取消删除不写入', (tester) async {
      final env = await _open(tester, size: size);
      expect(find.text('删除笔记'), findsNothing);
      await _openMenu(tester);
      expect(find.text('删除笔记'), findsOneWidget);
      expect(find.text('移出情景'), findsNothing);
      await tester.tap(find.text('删除笔记'));
      await tester.pumpAndSettle();
      expect(find.text('删除笔记？'), findsOneWidget);
      await tester.tap(find.text('取消'));
      await tester.pumpAndSettle();
      expect(env.backend.deleted, isEmpty);
    });

    testWidgets('$label 笔记详情确认删除只删记录', (tester) async {
      final env = await _open(tester, size: size);
      await _openMenu(tester);
      await tester.tap(find.text('删除笔记'));
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('删除笔记'),
        ),
      );
      await tester.pumpAndSettle();
      expect(env.backend.deleted, [_note]);
      expect(
        env.backend.calls.where((call) => call['method'] == 'remove_member'),
        isEmpty,
      );
    });

    testWidgets('$label 核实成员后移出与删除分开', (tester) async {
      final env = await _open(tester, size: size, noteIsMember: true);
      await _openMenu(tester);
      expect(find.text('移出情景'), findsOneWidget);
      expect(find.text('删除笔记'), findsOneWidget);
      await tester.tap(find.text('移出情景'));
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('移出情景'),
        ),
      );
      await tester.pumpAndSettle();
      expect(env.backend.deleted, isEmpty);
      expect(env.backend.calls.single, {
        'id': _space,
        'trait': 'std/Context@1',
        'method': 'remove_member',
        'args': {
          'member': {r'$ref': _note},
        },
      });
    });

    testWidgets('$label 无工作区、冲突和只读不暴露删除', (tester) async {
      await _open(tester, size: size, bindWorkspace: false);
      expect(find.byTooltip('更多操作'), findsNothing);

      await _open(tester, size: size, heads: 2);
      expect(find.byTooltip('更多操作'), findsNothing);

      await _open(tester, size: size, writable: false);
      expect(find.byTooltip('更多操作'), findsNothing);
    });

    testWidgets('$label 确认期间切换详情不删除另一条记录', (tester) async {
      final env = await _open(tester, size: size);
      final selected = ValueNotifier(_note);
      addTearDown(selected.dispose);
      await tester.pumpWidget(
        MaterialApp(
          theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
          home: Scaffold(
            body: ValueListenableBuilder<String>(
              valueListenable: selected,
              builder: (_, id, _) => LiveEntityPageView(
                backend: env.backend,
                catalog: env.backend.catalogValue,
                entityId: id,
                viewport: env.workspace.viewport,
                onOpenEntity: (_) {},
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await _openMenu(tester);
      await tester.tap(find.text('删除笔记'));
      await tester.pumpAndSettle();
      selected.value = _todo;
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('删除笔记'),
        ),
      );
      await tester.pumpAndSettle();
      expect(env.backend.deleted, isEmpty);
      await _openMenu(tester);
      expect(find.text('删除记录'), findsOneWidget);
    });

    testWidgets('$label 待办详情使用删除记录', (tester) async {
      await _open(tester, size: size, entityId: _todo);
      await _openMenu(tester);
      expect(find.text('删除记录'), findsOneWidget);
      expect(find.text('删除笔记'), findsNothing);
    });

    testWidgets('$label 旧宿主详情仍可移出但不能删除', (tester) async {
      final env = await _open(
        tester,
        size: size,
        protectedPages: null,
        noteIsMember: true,
      );
      await _openMenu(tester);
      expect(find.text('删除笔记'), findsNothing);
      expect(find.text('移出情景'), findsOneWidget);
      await tester.tap(find.text('移出情景'));
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.text('移出情景'),
        ),
      );
      await tester.pumpAndSettle();
      expect(env.backend.deleted, isEmpty);
      expect(env.backend.calls.single['method'], 'remove_member');
    });

    testWidgets('$label 情景详情使用删除情景', (tester) async {
      await _open(tester, size: size, openNote: false, entityId: _space);
      await _openMenu(tester);
      expect(find.text('删除情景'), findsOneWidget);
      expect(find.text('删除笔记'), findsNothing);
      expect(find.text('移出情景'), findsNothing);
    });
  }
}
