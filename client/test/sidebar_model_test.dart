import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/scene/sidebar_model.dart';

WorkspacePage _page(
  String id,
  String title, {
  List<String> tags = const [],
  int position = 0,
  String projection = 'sys/timeline',
  bool listed = true,
}) => (
  id: id,
  title: title,
  projection: projection,
  viewId: null,
  window: null,
  tags: tags,
  position: position,
  listed: listed,
);

WorkspaceContext _context(
  String id,
  String title, {
  List<String> tags = const [],
  int memberCount = 0,
}) => (id: id, title: title, body: '', tags: tags, memberCount: memberCount);

class _PagesBackend extends SynapBackend {
  _PagesBackend(this.pages);

  final List<WorkspacePage> pages;

  Map<String, dynamic> _row(WorkspacePage page) => {
    'id': {r'$ref': page.id},
    'title': page.title,
    'projection': page.projection,
    'view_id': page.viewId,
    'window': page.window,
    'tags': page.tags,
    'position': page.position,
    'listed': page.listed,
  };

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    final query = queries.values.first as Map;
    final projection = query['projection'];
    final rows = [
      for (final page in pages)
        if (projection == workspaceAllPages ||
            projection == workspacePages && page.listed)
          {'key': page.id, 'value': _row(page)},
    ];
    return {
      'snapshot': 's1',
      'results': {
        for (final key in queries.keys) key: {'rows': rows, 'next': null},
      },
    };
  }

  @override
  Future<Map<String, dynamic>> status() async => const {};

  @override
  Future<Map<String, dynamic>> catalog() async => const {
    'projections': [
      {'name': workspacePages},
      {'name': workspaceAllPages},
    ],
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      const Stream.empty();

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {'id': id};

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
  Future<Map<String, dynamic>> schemaInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async => {'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async => {
    'id': id,
  };

  @override
  Future<void> close() async {}
}

void main() {
  test('pageFromRow 对缺失字段给出默认值', () {
    final page = pageFromRow({
      'id': {r'$ref': 'p1'},
      'title': '旧页面',
      'projection': 'sys/timeline',
    });
    expect(page.window, isNull);
    expect(page.tags, isEmpty);
    expect(page.position, 0);
    expect(page.listed, isTrue);
  });

  test('contextFromRow 容忍缺失标签、正文与成员数', () {
    final context = contextFromRow({
      'id': {r'$ref': 'c1'},
      'title': '旧情景',
    });
    expect(context.tags, isEmpty);
    expect(context.body, '');
    expect(context.memberCount, 0);
  });

  test('日常组永远第一：页面按 position、情景按标题，其他标签组稳定排序', () {
    final groups = buildSidebarGroups(
      pages: [
        _page('p2', '后页', tags: ['日常'], position: 20),
        _page('p1', '前页', tags: ['日常'], position: 10),
        _page('p3', '工作页', tags: ['工作'], position: 5),
      ],
      contexts: [
        _context('c2', 'B 情景', tags: ['日常']),
        _context('c1', 'A 情景', tags: ['日常']),
        _context('c3', '自由情景', memberCount: 2),
      ],
    );

    expect(groups.map((group) => group.key), ['日常', '工作', '情景']);
    final daily = groups.first.items;
    expect(daily.map((item) => item.title), ['前页', '后页', 'A 情景', 'B 情景']);
    final contextItem = groups.last.items.single as SidebarContextItem;
    expect(contextItem.title, '自由情景');
    expect(contextItem.memberCount, 2);
  });

  test('未分组页面进「页面」组，页面组为空时省略、情景组常驻', () {
    final withoutPages = buildSidebarGroups(
      pages: [
        _page('p1', '日常页', tags: ['日常']),
      ],
      contexts: [
        _context('c1', '情景', tags: ['日常']),
      ],
    );
    expect(withoutPages.map((group) => group.key), ['日常', '情景']);

    final withPages = buildSidebarGroups(
      pages: [
        _page('p1', '日常页', tags: ['日常']),
        _page('p2', '散页', position: 3),
      ],
      contexts: [],
    );
    expect(withPages.map((group) => group.key), ['日常', '情景', '页面']);
    expect(withPages.last.items.single.title, '散页');
  });

  test('listed 页面目录与 all_pages 完整目录来自同一份行数据', () async {
    final backend = _PagesBackend([
      _page('p1', '时间线', tags: ['日常']),
      _page('p2', '隐藏页', tags: ['工作'], listed: false),
    ]);
    final listed = await readWorkspacePages(backend);
    final all = await readWorkspacePages(
      backend,
      projection: workspaceAllPages,
      queryKey: 'main',
    );
    expect(listed.map((page) => page.id), ['p1']);
    expect(all.map((page) => page.id), ['p1', 'p2']);
    expect(all.last.listed, isFalse);
    expect(all.last.tags, ['工作']);
  });
}
