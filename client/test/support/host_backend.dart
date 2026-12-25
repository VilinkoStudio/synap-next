import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/store/range_store.dart';

import 'writing_host_fixture.dart';

const previews = 'synap.workspace/previews';
const attachments = 'std/attachments';
const todos = 'synap.workspace/todos';

Map<String, dynamic> ref(String id) => {r'$ref': id};

Map<String, dynamic> row(String key, Object? value) => {
  'key': key,
  'value': value,
};

/// 一次订阅。取消只记账、不拦截：[emit] 在取消之后仍会把帧送到原监听者，
/// 用来证明旧帧被拒绝靠的是宿主自己的判断，而不是取消恰好先完成。
class HostWatch extends Stream<WatchFrame> {
  HostWatch(this.queries, this._onListen);

  final Map<String, dynamic> queries;
  final void Function(HostWatch) _onListen;
  void Function(WatchFrame)? _onData;
  Function? _onError;
  bool cancelled = false;

  String get projection => (queries.values.first as Map)['projection'];

  /// 查询名 → 前缀里的引用，也就是这条结果属于谁。
  Map<String, String?> get subjects => {
    for (final MapEntry(:key, :value) in queries.entries)
      key: switch ((value as Map)['prefix']) {
        [{r'$ref': final String id}, ...] || [final String id, ...] => id,
        _ => null,
      },
  };

  List<Map> get windows => [
    for (final query in queries.values) (query as Map)['window'] as Map,
  ];

  void emit(WatchFrame frame) => _onData?.call(frame);

  void fail(Object error) => (_onError as void Function(Object)?)?.call(error);

  /// 按请求名回答；`rowsOf` 返回 null 时该查询缺席。
  void answer(
    List<Map<String, dynamic>>? Function(String? subject) rowsOf, {
    String type = 'snapshot',
  }) => emit({
    'type': type,
    'results': {
      // 倒着放：归属只能看请求名，不能看返回顺序。
      for (final MapEntry(:key, :value) in subjects.entries.toList().reversed)
        if (rowsOf(value) case final rows?) key: {'rows': rows, 'next': null},
    },
  });

  @override
  StreamSubscription<WatchFrame> listen(
    void Function(WatchFrame event)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    _onData = onData;
    _onError = onError;
    _onListen(this);
    return _HostSubscription(this);
  }
}

class _HostSubscription extends Fake implements StreamSubscription<WatchFrame> {
  _HostSubscription(this.watch);
  final HostWatch watch;

  @override
  Future<void> cancel() {
    watch.cancelled = true;
    return Completer<void>().future; // 对端可能迟迟不确认取消。
  }
}

/// 一份假库。帧、读取、写入、视图加载各自可以停住，由用例决定先后。
class HostBackend extends Fake with WritingHostFixture implements SynapBackend {
  HostBackend({
    this.catalogValue = const {},
    Map<String, Map<String, dynamic>>? entities,
    Map<String, Map<String, dynamic>>? tables,
    Map<String, Object?>? views,
  }) : entities = entities ?? {},
       views = views ?? {} {
    tables?.forEach((name, rows) => this.tables[name] = rows);
  }

  Map<String, dynamic> catalogValue;
  final Map<String, Map<String, dynamic>> entities;

  /// 投影名 → 行键 → 覆盖值。登记过的投影在订阅时自动给首帧。
  final Map<String, Map<String, dynamic>> tables = {};
  final Map<String, Object?> views;

  final watches = <HostWatch>[];
  final reads = <String>[];

  /// `[实体, Trait, 方法, 参数]`，按实际发出的顺序。
  final writes = <List<Object?>>[];
  final created = <List<Object?>>[];
  final viewLoads = <String>[];

  /// 停在这里的调用按实体 / 视图 ID 放行。
  final heldReads = <String, Completer<void>>{};
  final heldWrites = <String, Completer<void>>{};
  final heldViews = <String, Completer<void>>{};
  Completer<void>? heldSchema;
  Completer<void>? heldCreate;

  Iterable<HostWatch> of(String projection) =>
      watches.where((watch) => watch.projection == projection);
  Iterable<HostWatch> live(String projection) =>
      of(projection).where((watch) => !watch.cancelled);

  List<Map<String, dynamic>> _rows(String projection, String? subject) => [
    for (final MapEntry(:key, :value)
        in (tables[projection] ?? const <String, dynamic>{}).entries)
      if (subject == null || key.startsWith('$subject/')) row(key, value),
  ];

  /// 把当前表推给仍活着的订阅。
  void push(String projection) {
    for (final watch in live(projection).toList()) {
      watch.answer((subject) => _rows(projection, subject));
    }
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final watch = HostWatch(queries, (watch) {
      if (!tables.containsKey(watch.projection)) return;
      scheduleMicrotask(() {
        if (watch.cancelled) return;
        watch.answer((subject) => _rows(watch.projection, subject));
      });
    });
    watches.add(watch);
    return watch;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    reads.add(id);
    await heldReads[id]?.future;
    final entity = entities[id];
    if (entity == null) throw StateError('没有 $id');
    return {
      ...entity,
      'traits': {...?entity['traits'] as Map?},
    }.cast<String, dynamic>();
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    writes.add([id, trait, method, args]);
    await heldWrites[id]?.future;
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    created.add([schema, args]);
    await heldCreate?.future;
    return 'created';
  }

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    viewLoads.add(id);
    await heldViews[id]?.future;
    final render = views[id];
    if (render == null) throw StateError('没有视图 $id');
    return {'id': id, 'render': render};
  }

  Map<String, dynamic> schemaValue = const {};

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async {
    await heldSchema?.future;
    return {'id': id, ...schemaValue};
  }

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};
}

Map<String, dynamic> entity(
  String id,
  Map<String, dynamic> traits, {
  String schema = 'lab/item@1',
}) => {
  'id': id,
  'schema': schema,
  'heads': 1,
  'traits': traits,
  'history': <dynamic>[],
};

Map<String, dynamic> viewMeta(
  String id, {
  String slot = 'body',
  List<String> density = const ['row', 'card', 'page'],
  List<String> traits = const [],
  String? schema,
  String? projection,
  String revision = '',
}) => {
  'id': id,
  'slot': slot,
  'density': density,
  'revision': revision,
  'match': {'traits': traits, 'schema': ?schema, 'projection': ?projection},
};

Map<String, dynamic> catalogOf({
  List<Map<String, dynamic>> views = const [],
  List<String> projections = const [previews, attachments],
}) => {
  'projections': [
    for (final name in projections) {'name': name},
  ],
  'views': views,
};

Map<String, dynamic> get(String path) => {r'$node': 'get', 'path': path};
Map<String, dynamic> param(String name) => {r'$node': 'param', 'name': name};
Map<String, dynamic> text(Object? value) => {r'$node': 'text', 'value': value};
Map<String, dynamic> fmt(String tpl, List<Object?> args) => {
  r'$node': 'fmt',
  'tpl': tpl,
  'args': args,
};
Map<String, dynamic> column(List<Object?> children) => {
  r'$node': 'col',
  'children': children,
};
Map<String, dynamic> callButton(
  String label,
  String trait,
  String method,
  Map<String, dynamic> args,
) => {
  r'$node': 'button',
  'label': label,
  'on_tap': {r'$node': 'call', 'trait': trait, 'method': method, 'args': args},
};
Map<String, dynamic> embed(Object ref, {String density = 'card'}) => {
  r'$node': 'embed',
  'ref': ref,
  'density': density,
};
Map<String, dynamic> container(
  String projection, {
  Object? prefix,
  String density = 'row',
}) => {
  r'$node': 'container',
  'projection': projection,
  'item_density': density,
  'key_prefix': ?prefix,
};

/// 顶层投影页。`key` 缺省时换库、换目录都复用同一个 State。
Widget projectionPage(
  HostBackend backend,
  RangeStore store, {
  Key? key,
  String lens = 'row',
  String? viewId,
  WorkspaceViewport? viewport,
  ValueChanged<String>? onOpen,
}) => ListenableBuilder(
  key: key,
  listenable: store,
  builder: (_, _) => LiveProjectionView(
    store: store,
    lens: lens,
    catalog: backend.catalogValue,
    page: viewId == null
        ? null
        : WorkspacePage(
            id: 'page',
            title: '页',
            projection: store.projection,
            viewId: viewId,
          ),
    viewport: viewport,
    onOpenEntity: onOpen ?? (_) {},
  ),
);

Widget entityPage(
  HostBackend backend,
  String id, {
  String? viewId,
  WorkspaceViewport? viewport,
  ValueChanged<String>? onOpen,
}) => LiveEntityPageView(
  key: viewport == null ? null : ValueKey((id, viewport.binding)),
  viewport: viewport,
  backend: backend,
  entityId: id,
  catalog: backend.catalogValue,
  pinnedViewId: viewId,
  onOpenEntity: onOpen ?? (_) {},
);

Future<void> show(
  WidgetTester tester,
  Widget child, {
  Size size = const Size(900, 2400),
  bool settle = true,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(body: child),
    ),
  );
  if (settle) await tester.pumpAndSettle();
}

RangeStore openStore(HostBackend backend, String projection) {
  final store = RangeStore(backend: backend, projection: projection)..start();
  addTearDown(store.dispose);
  return store;
}
