import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/workspace_directory.dart';

typedef _Call = ({
  String id,
  String trait,
  String method,
  Map<String, dynamic> args,
  String? draft,
});

Map<String, dynamic> _ref(String id) => {r'$ref': id};

Map<String, dynamic> _page({
  required String id,
  required String title,
  String? projection,
  String? entity,
  String? icon,
  int position = 0,
  bool listed = true,
}) => {
  'id': id,
  'title': title,
  'projection': ?projection,
  if (entity != null) 'entity': _ref(entity),
  'icon': ?icon,
  'position': position,
  'listed': listed,
};

class _Vault extends SynapBackend with DraftWrites {
  _Vault({
    required List<Map<String, dynamic>> pages,
    List<({String id, String title})> contexts = const [],
    this.legacyContexts = false,
    this.protectedPages,
  }) : pages = [for (final page in pages) Map<String, dynamic>.from(page)],
       contexts = [...contexts];

  final List<Map<String, dynamic>> pages;
  final List<({String id, String title})> contexts;
  final bool legacyContexts;
  final List<String>? protectedPages;
  final calls = <_Call>[];
  final deleted = <String>[];
  final reads = <String>[];
  final watched = <String>[];
  final _windows = <MultiStreamController<WatchFrame>, VoidCallback>{};
  final _held = <String>{};
  final _drafts = <String, List<void Function()>>{};
  var _draftSeq = 0;

  List<String> get projections => [
    workspacePages,
    workspaceAllPages,
    if (legacyContexts) workspaceContexts else workspaceContextPages,
  ];

  List<Map<String, dynamic>> get _ordered {
    final copy = [for (final page in pages) page];
    copy.sort((a, b) {
      final byPos = (a['position'] as int).compareTo(b['position'] as int);
      return byPos != 0
          ? byPos
          : (a['id'] as String).compareTo(b['id'] as String);
    });
    return copy;
  }

  Map<String, dynamic>? _pageById(String id) =>
      pages.where((page) => page['id'] == id).firstOrNull;

  void hold(String projection) => _held.add(projection);

  void release(String projection) {
    _held.remove(projection);
    _publish();
  }

  void _publish() {
    for (final refresh in _windows.values.toList()) {
      refresh();
    }
  }

  String? _projectionOf(Map<String, dynamic> queries) {
    for (final value in queries.values) {
      if (value is Map && value['projection'] is String) {
        return value['projection'] as String;
      }
    }
    return null;
  }

  List<Map<String, dynamic>> _rows(String? projection) {
    Map<String, dynamic> row(Map<String, dynamic> page) => {
      'key': page['id'],
      'value': {...page, 'id': _ref(page['id'] as String)},
    };
    return switch (projection) {
      workspacePages => [
        for (final page in _ordered)
          if (page['listed'] != false) row(page),
      ],
      workspaceAllPages => [for (final page in _ordered) row(page)],
      workspaceContextPages => [
        for (final page in _ordered)
          if (page['entity'] is Map &&
              contexts.any((item) => item.id == page['entity'][r'$ref']))
            {
              'key': page['id'],
              'value': {
                'id': _ref(page['id'] as String),
                'entity': page['entity'],
                'title': page['title'],
                'context_title': contexts
                    .firstWhere((item) => item.id == page['entity'][r'$ref'])
                    .title,
              },
            },
      ],
      workspaceContexts => [
        for (final item in contexts)
          {
            'key': item.id,
            'value': {'id': _ref(item.id), 'title': item.title},
          },
      ],
      _ => const [],
    };
  }

  Map<String, dynamic> _frame(Map<String, dynamic> queries) {
    final results = <String, dynamic>{};
    for (final entry in queries.entries) {
      final projection = entry.value is Map
          ? (entry.value as Map)['projection'] as String?
          : null;
      results[entry.key] = {'rows': _rows(projection), 'next': null};
    }
    return {'type': 'snapshot', 'snapshot': 's', 'results': results};
  }

  void _mutate(
    String id,
    void Function(Map<String, dynamic> page) change, {
    String? draft,
  }) {
    void apply() {
      final page = _pageById(id);
      if (page != null) change(page);
    }

    if (draft != null) {
      (_drafts[draft] ??= []).add(apply);
      return;
    }
    apply();
    _publish();
  }

  @override
  Future<Map<String, dynamic>> status() async => {
    'server_name': 'vault',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => {
    'projections': [
      for (final name in projections) {'name': name},
    ],
    'protected_pages': ?protectedPages,
  };

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    final projection = _projectionOf(queries);
    if (projection != null) reads.add(projection);
    return _frame(queries);
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      Stream.multi((sink) {
        final projection = _projectionOf(queries) ?? '';
        watched.add(projection);
        void refresh() {
          if (_held.contains(projection) || sink.isClosed) return;
          sink.add(_frame(queries));
        }

        _windows[sink] = refresh;
        // Return a Future in the widget test's clock when unbinding.
        sink.onCancel = () async {
          _windows.remove(sink);
        };
        refresh();
      });

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    final context = contexts.where((item) => item.id == id).firstOrNull;
    if (context != null) {
      return {
        'id': id,
        'schema': workspaceContextSchema,
        'traits': {
          'std/Titled@1': {'title': context.title},
          'std/Context@1': {'members': const []},
        },
      };
    }
    final page = _pageById(id);
    if (page != null) {
      return {
        'id': id,
        'schema': workspacePageSchema,
        'traits': {
          'std/Titled@1': {'title': page['title']},
          workspacePageTrait: Map<String, dynamic>.from(page),
        },
      };
    }
    return {
      'id': id,
      'schema': 'plugin/item@1',
      'traits': {
        'std/Titled@1': {'title': '插件记录原名'},
      },
    };
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    calls.add((
      id: id,
      trait: trait,
      method: method,
      args: Map.of(args),
      draft: draft,
    ));
    switch (method) {
      case 'set_title':
        _mutate(id, (page) => page['title'] = args['title'], draft: draft);
      case 'set_icon':
        _mutate(id, (page) => page['icon'] = args['icon'], draft: draft);
      case 'set_listed':
        _mutate(
          id,
          (page) => page['listed'] = args['listed'] == true,
          draft: draft,
        );
      case 'set_position':
        _mutate(
          id,
          (page) => page['position'] = args['position'],
          draft: draft,
        );
      default:
        fail('unexpected $trait.$method on $id');
    }
  }

  @override
  Future<String> createEntity(
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async => fail('directory boundary tests do not create $schema');

  @override
  Future<Map<String, dynamic>> captureDraft(String action, [String? id]) async {
    if (action == 'open') {
      final draft = 'draft-${++_draftSeq}';
      _drafts[draft] = [];
      return {'id': draft, 'root': 'root'};
    }
    if (action == 'changeset') return {'id': id, 'root': 'root'};
    if (action == 'discard') {
      _drafts.remove(id);
      return {'id': id};
    }
    fail('unexpected draft $action');
  }

  @override
  Future<Map<String, dynamic>> applyReviewedDraft(
    String draft,
    String root,
  ) async {
    for (final apply in _drafts.remove(draft) ?? const <void Function()>[]) {
      apply();
    }
    _publish();
    return {'applied': true};
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {
    'id': id,
    'write': {
      'set_listed': const {},
      'set_position': const {},
      'set_icon': const {},
    },
  };

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
    'revision': 'fake',
    'render': const <String, dynamic>{},
  };

  @override
  Future<void> deleteEntity(String id, {String? draft}) async {
    if (draft != null) fail('directory tests delete on main, not $draft');
    deleted.add(id);
    if (_pageById(id) != null) {
      pages.removeWhere((page) => page['id'] == id);
    } else {
      contexts.removeWhere((item) => item.id == id);
      pages.removeWhere(
        (page) => page['entity'] is Map && page['entity'][r'$ref'] == id,
      );
    }
    _publish();
  }

  @override
  Future<void> close() async {
    for (final window in _windows.keys.toList()) {
      window.close();
    }
  }
}

const _pluginContexts = [(id: 'ctx-plugin', title: '插件情景原名')];

List<Map<String, dynamic>> _pluginPages() => [
  _page(
    id: 'page-view',
    title: '项目',
    projection: 'plugin/board',
    icon: 'context',
    position: 0,
  ),
  _page(
    id: 'page-ctx',
    title: '项目',
    entity: 'ctx-plugin',
    icon: 'context',
    position: 10,
  ),
  _page(
    id: 'page-pin',
    title: '项目',
    entity: 'rec-plugin',
    icon: 'context',
    position: 20,
  ),
];

List<Map<String, dynamic>> _interleavedPages() => [
  _page(id: 'view-a', title: '视图甲', projection: 'plugin/board', position: 0),
  _page(id: 'ctx-a', title: '情景甲', entity: 'ctx-plugin', position: 10),
  _page(id: 'view-b', title: '视图乙', projection: 'plugin/feed', position: 20),
  _page(id: 'ctx-b', title: '情景乙', entity: 'ctx-plugin', position: 30),
];

Future<({WorkspaceController workspace, _Vault vault})> _open(
  WidgetTester tester, {
  required _Vault vault,
  String? initialPage,
}) async {
  tester.view.physicalSize = const Size(420, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  addTearDown(vault.close);
  final workspace = WorkspaceController();
  addTearDown(workspace.dispose);
  await workspace.bind(
    vault,
    vault.projections,
    protectedPages: vault.protectedPages,
    initialPage: initialPage ?? vault.pages.first['id'] as String,
    remember: (_) {},
    onDirectoryChanged: () {},
    onError: (error) => fail('$error'),
  );
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.web, Brightness.light),
      home: Scaffold(
        body: ListenableBuilder(
          listenable: workspace,
          builder: (context, _) => ListView(
            children: [
              WorkspacePageDirectory(
                viewport: workspace.viewport,
                onOpen: workspace.viewport.selectPage,
              ),
            ],
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return (workspace: workspace, vault: vault);
}

Future<void> _switchVault(
  WidgetTester tester,
  WorkspaceController workspace,
  _Vault next,
) async {
  addTearDown(next.close);
  await workspace.unbind();
  await workspace.bind(
    next,
    next.projections,
    protectedPages: next.protectedPages,
    initialPage: next.pages.first['id'] as String,
    remember: (_) {},
    onDirectoryChanged: () {},
    onError: (error) => fail('$error'),
  );
  await tester.pumpAndSettle();
}

Future<void> _openMenu(WidgetTester tester, String title) async {
  await tester.tap(find.byTooltip('整理「$title」'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('相同标题和图标的插件页仍按能力分组', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(pages: _pluginPages(), contexts: _pluginContexts),
      initialPage: 'page-ctx',
    );

    expect(find.text('视图'), findsOneWidget);
    expect(find.text('情景'), findsOneWidget);
    expect(find.text('资料'), findsOneWidget);
    expect(find.text('项目'), findsNWidgets(3));
    expect(
      tester.getTopLeft(find.text('视图')).dy,
      lessThan(tester.getTopLeft(find.text('情景')).dy),
    );
    expect(
      tester.getTopLeft(find.text('情景')).dy,
      lessThan(tester.getTopLeft(find.text('资料')).dy),
    );
    expect(
      opened.workspace.groupOf(opened.workspace.pageById('page-view')!),
      PageGroup.views,
    );
    expect(
      opened.workspace.groupOf(opened.workspace.pageById('page-ctx')!),
      PageGroup.contexts,
    );
    expect(
      opened.workspace.groupOf(opened.workspace.pageById('page-pin')!),
      PageGroup.pinned,
    );
    expect(
      tester.getTopLeft(find.text('项目').at(0)).dy,
      lessThan(tester.getTopLeft(find.text('情景')).dy),
    );
    expect(
      tester.getTopLeft(find.text('项目').at(1)).dy,
      lessThan(tester.getTopLeft(find.text('资料')).dy),
    );
  });

  testWidgets('旧节点只提供 contexts 也能识别情景页', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(
        pages: _pluginPages(),
        contexts: _pluginContexts,
        legacyContexts: true,
      ),
      initialPage: 'page-ctx',
    );

    expect(opened.vault.reads, contains(workspaceContexts));
    expect(opened.vault.reads, isNot(contains(workspaceContextPages)));
    expect(
      opened.workspace.groupOf(opened.workspace.pageById('page-ctx')!),
      PageGroup.contexts,
    );
    expect(
      opened.workspace.groupOf(opened.workspace.pageById('page-pin')!),
      PageGroup.pinned,
    );
    expect(find.text('情景'), findsOneWidget);
    expect(find.text('资料'), findsOneWidget);
  });

  testWidgets('旧节点按目标引用决定归属，隐藏和改名不改变写入目标', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(
        pages: [
          _page(
            id: 'alias',
            title: '222',
            entity: 'ctx-plugin',
            icon: 'bookmark',
          ),
          _page(
            id: 'hidden',
            title: '另一入口',
            entity: 'ctx-plugin',
            listed: false,
          ),
          _page(
            id: 'note',
            title: '222',
            entity: 'ordinary',
            icon: 'context',
            listed: false,
          ),
        ],
        contexts: _pluginContexts,
        legacyContexts: true,
      ),
      initialPage: 'alias',
    );
    final workspace = opened.workspace;
    expect(find.text('情景'), findsOneWidget);
    expect(find.text('资料'), findsNothing);
    expect(await workspace.viewport.resolveCaptureContext(), 'ctx-plugin');
    expect(workspace.contextTitle('ctx-plugin'), _pluginContexts.first.title);
    workspace.viewport.selectPage('hidden');
    expect(workspace.viewport.currentPage?.id, 'hidden');
    expect(await workspace.viewport.resolveCaptureContext(), 'ctx-plugin');
    workspace.viewport.selectPage('note');
    expect(workspace.viewport.currentPage?.id, 'note');
    expect(
      workspace.groupOf(workspace.viewport.currentPage!),
      PageGroup.pinned,
    );
    expect(await workspace.viewport.resolveCaptureContext(), isNull);
    await tester.pumpAndSettle();
  });
  testWidgets('组内菜单移动保留交错的其他组位置', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(pages: _interleavedPages(), contexts: _pluginContexts),
      initialPage: 'ctx-a',
    );

    await _openMenu(tester, '视图乙');
    await tester.tap(find.text('上移'));
    await tester.pumpAndSettle();

    expect(opened.workspace.pages.map((page) => page.id), [
      'view-b',
      'ctx-a',
      'view-a',
      'ctx-b',
    ]);
    expect(opened.vault._pageById('ctx-a')!['position'], 10);
    expect(opened.vault._pageById('ctx-b')!['position'], 30);
    expect(
      opened.vault.calls
          .where((call) => call.method == 'set_position')
          .map((call) => call.id),
      everyElement(anyOf('view-a', 'view-b')),
    );
    expect(
      opened.vault.calls.where((call) => call.method == 'set_position'),
      everyElement(predicate<_Call>((call) => call.draft != null)),
    );
  });

  testWidgets('右键打开入口菜单且不切换当前页', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(pages: _interleavedPages(), contexts: _pluginContexts),
      initialPage: 'ctx-a',
    );

    await tester.tapAt(
      tester.getCenter(find.text('视图乙')),
      buttons: kSecondaryButton,
    );
    await tester.pumpAndSettle();
    expect(find.text('重命名'), findsOneWidget);
    expect(find.text('从侧栏移除'), findsOneWidget);
    expect(opened.workspace.viewport.currentPage?.id, 'ctx-a');
    expect(opened.vault.calls, isEmpty);
  });

  testWidgets('改名和换图标只写 Page，不改目标原名', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(pages: _pluginPages(), contexts: _pluginContexts),
      initialPage: 'page-ctx',
    );

    await tester.tap(find.byTooltip('整理「项目」').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('重命名').hitTestable());
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), '入口别名');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();

    expect(opened.vault.calls, hasLength(1));
    expect(opened.vault.calls.single.id, 'page-view');
    expect(opened.vault.calls.single.trait, 'std/Titled@1');
    expect(opened.vault.calls.single.method, 'set_title');
    expect(
      (await opened.vault.getEntity(
        'ctx-plugin',
      ))['traits']['std/Titled@1']['title'],
      '插件情景原名',
    );
    expect(
      (await opened.vault.getEntity(
        'rec-plugin',
      ))['traits']['std/Titled@1']['title'],
      '插件记录原名',
    );

    opened.vault.calls.clear();
    await _openMenu(tester, '入口别名');
    await tester.tap(find.text('更换图标'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('星标'));
    await tester.pumpAndSettle();

    expect(opened.vault.calls, hasLength(1));
    expect(opened.vault.calls.single.id, 'page-view');
    expect(opened.vault.calls.single.trait, workspacePageTrait);
    expect(opened.vault.calls.single.method, 'set_icon');
    expect(opened.vault.calls.single.args['icon'], 'star');
    expect(opened.vault._pageById('page-ctx')!['icon'], 'context');
  });

  testWidgets('隐藏和恢复只改 Page，分帧到达也不露出源投影', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(pages: _pluginPages(), contexts: _pluginContexts),
      initialPage: 'page-ctx',
    );

    opened.vault.hold(workspacePages);
    await tester.tap(find.byTooltip('整理「项目」').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('从侧栏移除').hitTestable());
    await tester.pump();
    expect(find.text('plugin/board'), findsNothing);
    expect(opened.vault.reads, isNot(contains('plugin/board')));
    opened.vault.release(workspacePages);
    await tester.pumpAndSettle();

    expect(opened.vault.calls.single.method, 'set_listed');
    expect(opened.vault.calls.single.id, 'page-view');
    expect(opened.vault.calls.single.args['listed'], isFalse);
    expect(find.text('隐藏的页面'), findsOneWidget);
    expect(find.text('项目'), findsNWidgets(2));

    opened.vault.calls.clear();
    opened.vault.hold(workspaceAllPages);
    await tester.tap(find.text('隐藏的页面'));
    await tester.pumpAndSettle();
    expect(find.text('plugin/board'), findsNothing);
    await tester.tap(find.byTooltip('恢复到侧栏'));
    await tester.pump();
    expect(find.text('plugin/board'), findsNothing);
    opened.vault.release(workspaceAllPages);
    await tester.pumpAndSettle();

    expect(opened.vault.calls.single.method, 'set_listed');
    expect(opened.vault.calls.single.id, 'page-view');
    expect(opened.vault.calls.single.args['listed'], isTrue);
    expect(find.text('项目'), findsNWidgets(3));
    expect(opened.vault.watched, isNot(contains('plugin/board')));
  });

  testWidgets('打开菜单或对话框后切库不会写入新库', (tester) async {
    final first = _Vault(
      pages: [
        ..._pluginPages(),
        _page(
          id: 'page-hidden',
          title: '旧库隐藏',
          projection: 'plugin/hidden',
          listed: false,
          position: 40,
        ),
      ],
      contexts: _pluginContexts,
    );
    final opened = await _open(tester, vault: first, initialPage: 'page-ctx');
    final next = _Vault(
      pages: [
        _page(
          id: 'page-view',
          title: '新库入口',
          projection: 'plugin/board',
          position: 0,
        ),
        _page(
          id: 'page-ctx',
          title: '新库情景',
          entity: 'ctx-plugin',
          position: 10,
        ),
      ],
      contexts: _pluginContexts,
    );

    await tester.tap(find.byTooltip('整理「项目」').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('重命名').hitTestable());
    await tester.pumpAndSettle();
    await _switchVault(tester, opened.workspace, next);
    await tester.enterText(find.byType(TextFormField), '不该写入');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(next.calls, isEmpty);
    expect(find.text('新库入口'), findsOneWidget);

    final hidden = _Vault(
      pages: [
        _page(
          id: 'page-hidden',
          title: '旧库隐藏',
          projection: 'plugin/hidden',
          listed: false,
        ),
        _page(
          id: 'page-ctx',
          title: '旧库情景',
          entity: 'ctx-plugin',
          position: 10,
        ),
      ],
      contexts: _pluginContexts,
    );
    await _switchVault(tester, opened.workspace, hidden);
    await tester.tap(find.text('添加视图'));
    await tester.pumpAndSettle();
    final restore = _Vault(
      pages: [
        _page(
          id: 'page-hidden',
          title: '新库隐藏',
          projection: 'plugin/hidden',
          listed: false,
        ),
        _page(
          id: 'page-ctx',
          title: '新库情景',
          entity: 'ctx-plugin',
          position: 10,
        ),
      ],
      contexts: _pluginContexts,
    );
    await _switchVault(tester, opened.workspace, restore);
    if (find.text('旧库隐藏').evaluate().isNotEmpty) {
      await tester.tap(find.text('旧库隐藏'));
      await tester.pumpAndSettle();
    }
    expect(restore.calls, isEmpty);
    if (find.text('取消').evaluate().isNotEmpty) {
      await tester.tap(find.text('取消'));
      await tester.pumpAndSettle();
    }

    await tester.tap(find.text('添加视图'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('整理「新库情景」'));
    await tester.pumpAndSettle();
    final switched = _Vault(
      pages: [_page(id: 'page-ctx', title: '第三库情景', entity: 'ctx-plugin')],
      contexts: _pluginContexts,
    );
    await _switchVault(tester, opened.workspace, switched);
    if (find.text('从侧栏移除').evaluate().isNotEmpty) {
      await tester.tap(find.text('从侧栏移除'));
      await tester.pumpAndSettle();
    }
    expect(switched.calls, isEmpty);
    expect(find.text('第三库情景'), findsOneWidget);
  });

  testWidgets('同源预置视图不可删，自定义视图可删且取消不写入', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(
        pages: [
          _page(
            id: 'preset-view',
            title: '预置项目',
            projection: 'plugin/board',
            position: 0,
          ),
          _page(
            id: 'custom-view',
            title: '自定义项目',
            projection: 'plugin/board',
            position: 10,
          ),
          _page(
            id: 'page-pin',
            title: '固定记录',
            entity: 'rec-plugin',
            position: 20,
          ),
        ],
        protectedPages: const ['preset-view'],
      ),
      initialPage: 'custom-view',
    );

    await _openMenu(tester, '预置项目');
    expect(find.text('从侧栏移除'), findsOneWidget);
    expect(find.text('删除视图'), findsNothing);
    await tester.tap(find.byTooltip('整理「预置项目」'));
    await tester.pumpAndSettle();
    expect(opened.workspace.viewport.currentPage?.id, 'custom-view');

    await _openMenu(tester, '自定义项目');
    expect(find.text('删除视图'), findsOneWidget);
    await tester.tap(find.text('删除视图'));
    await tester.pumpAndSettle();
    expect(find.text('删除视图？'), findsOneWidget);
    expect(find.text('自定义项目'), findsWidgets);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(opened.vault.deleted, isEmpty);
    expect(find.text('自定义项目'), findsOneWidget);
    expect(opened.workspace.viewport.currentPage?.id, 'custom-view');

    await _openMenu(tester, '自定义项目');
    await tester.tap(find.text('删除视图'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, '删除视图'));
    await tester.pumpAndSettle();
    expect(opened.vault.deleted, ['custom-view']);
    expect(opened.vault._pageById('preset-view'), isNotNull);
    expect(opened.vault._pageById('custom-view'), isNull);
    expect(find.text('预置项目'), findsOneWidget);
    expect(find.text('自定义项目'), findsNothing);

    await _openMenu(tester, '固定记录');
    expect(find.text('删除入口'), findsOneWidget);
    expect(find.text('删除记录'), findsNothing);
    await tester.tap(find.text('删除入口'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, '删除入口'));
    await tester.pumpAndSettle();
    expect(opened.vault.deleted, ['custom-view', 'page-pin']);
    expect(opened.vault._pageById('page-pin'), isNull);
    expect(
      (await opened.vault.getEntity(
        'rec-plugin',
      ))['traits']['std/Titled@1']['title'],
      '插件记录原名',
    );
  });

  testWidgets('删除情景确认真实标题并删除实体，别名入口一并消失', (tester) async {
    final opened = await _open(
      tester,
      vault: _Vault(
        pages: [
          _page(
            id: 'page-ctx',
            title: '入口别名',
            entity: 'ctx-plugin',
            position: 0,
          ),
          _page(
            id: 'page-hidden',
            title: '隐藏别名',
            entity: 'ctx-plugin',
            listed: false,
            position: 10,
          ),
          _page(
            id: 'page-pin',
            title: '固定记录',
            entity: 'rec-plugin',
            position: 20,
          ),
        ],
        contexts: _pluginContexts,
        protectedPages: const [],
      ),
      initialPage: 'page-ctx',
    );

    await _openMenu(tester, '入口别名');
    expect(find.text('删除情景'), findsOneWidget);
    expect(find.text('删除入口'), findsNothing);
    await tester.tap(find.text('删除情景'));
    await tester.pumpAndSettle();
    expect(find.text('删除情景？'), findsOneWidget);
    expect(find.text('插件情景原名（入口「入口别名」）'), findsOneWidget);
    await tester.tap(find.widgetWithText(FilledButton, '删除情景'));
    await tester.pumpAndSettle();

    expect(opened.vault.deleted, ['ctx-plugin']);
    expect(opened.vault._pageById('page-ctx'), isNull);
    expect(opened.vault._pageById('page-hidden'), isNull);
    expect(opened.vault._pageById('page-pin'), isNotNull);
    expect(find.text('入口别名'), findsNothing);
    expect(find.text('固定记录'), findsOneWidget);
  });

  testWidgets('确认删除时切库不会写入新库，旧节点也不提供删除', (tester) async {
    final first = _Vault(
      pages: [
        _page(id: 'custom-view', title: '旧库视图', projection: 'plugin/board'),
      ],
      protectedPages: const [],
    );
    final opened = await _open(
      tester,
      vault: first,
      initialPage: 'custom-view',
    );
    final next = _Vault(
      pages: [
        _page(id: 'custom-view', title: '新库视图', projection: 'plugin/board'),
      ],
      protectedPages: const [],
    );

    await _openMenu(tester, '旧库视图');
    await tester.tap(find.text('删除视图'));
    await tester.pumpAndSettle();
    expect(find.text('删除视图？'), findsOneWidget);
    await _switchVault(tester, opened.workspace, next);
    if (find.widgetWithText(FilledButton, '删除视图').evaluate().isNotEmpty) {
      await tester.tap(find.widgetWithText(FilledButton, '删除视图'));
      await tester.pumpAndSettle();
    }
    expect(first.deleted, isEmpty);
    expect(next.deleted, isEmpty);
    expect(find.text('新库视图'), findsOneWidget);

    final legacy = _Vault(
      pages: [
        _page(id: 'custom-view', title: '旧节点视图', projection: 'plugin/board'),
      ],
    );
    await _switchVault(tester, opened.workspace, legacy);
    await _openMenu(tester, '旧节点视图');
    expect(find.text('从侧栏移除'), findsOneWidget);
    expect(find.text('删除视图'), findsNothing);
    expect(legacy.deleted, isEmpty);
  });
}
