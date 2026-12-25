import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/store/range_store.dart';

/// 002/012 端到端客户端冒烟：真实 `LiveHostStage` 路径 + 冻结的 catalog/view 契约。
///
/// 后端夹具是 `synap-runtime` 的 `coffee.lua` 在 HTTP/FFI 窄腰上产生的 JSON 形状：
/// `coffee/recent` 的覆盖行、`coffee/brew_card@1` / `coffee/brew_rating@1` 的轻量索引与
/// render AST、实体详情。验证四件事：
/// 1. 打开 `coffee/recent` 点进冲煮记录，body/trail 槽分别由两条声明式 view 接管；
/// 2. 点星经 `ui.call` → `SynapBackend.callEntity` 写回，并刷新成新评分；
/// 3. Lens 切到「默认八槽卡框」后指标让位给默认正文，内容仍完整可读；
/// 4. 后端 remove_view 后的目录（缺 brew_card）下自动降级，不白屏，仍可读写。

const String _entityId = '01a263a0-0000-7000-8000-0000000000a1';

Map<String, dynamic> _get(String path) => <String, dynamic>{
  r'$node': 'get',
  'path': path,
};

Map<String, dynamic> _brewCardAst() => <String, dynamic>{
  r'$node': 'col',
  'gap': 'sm',
  'children': <dynamic>[
    <String, dynamic>{
      r'$node': 'row',
      'gap': 'sm',
      'wrap': true,
      'children': <dynamic>[
        <String, dynamic>{
          r'$node': 'metric',
          'label': '粉水比',
          'value': _get('Brew.ratio'),
        },
        <String, dynamic>{
          r'$node': 'metric',
          'label': '水温',
          'value': <String, dynamic>{
            r'$node': 'fmt',
            'tpl': '{0} °C',
            'args': <dynamic>[_get('Brew.temp_c')],
          },
        },
        <String, dynamic>{
          r'$node': 'metric',
          'label': '耗时',
          'value': <String, dynamic>{
            r'$node': 'fmt',
            'tpl': '{0} s',
            'args': <dynamic>[_get('Brew.seconds')],
          },
        },
      ],
    },
    <String, dynamic>{
      r'$node': 'when',
      'cond': _get('Brew.curve'),
      'then': <String, dynamic>{
        r'$node': 'sparkline',
        'points': _get('Brew.curve'),
      },
    },
  ],
};

Map<String, dynamic> _brewRatingAst() => <String, dynamic>{
  r'$node': 'stars',
  'value': _get('Brew.rating'),
  'max': 5,
  'on_change': <String, dynamic>{
    r'$node': 'call',
    'trait': 'coffee/Brew@1',
    'method': 'set_rating',
    'args': <String, dynamic>{
      'rating': <String, dynamic>{r'$node': 'arg', 'name': 'value'},
    },
  },
};

Map<String, dynamic> _cardIndex() => <String, dynamic>{
  'id': 'coffee/brew_card@1',
  'plugin': 'coffee',
  'revision': 'r-card',
  'slot': 'body',
  'density': <dynamic>['card', 'page'],
  'label': '萃取参数',
  'match': <String, dynamic>{
    'schema': 'coffee/brew@1',
    'traits': <dynamic>['coffee/Brew@1'],
  },
};

Map<String, dynamic> _ratingIndex() => <String, dynamic>{
  'id': 'coffee/brew_rating@1',
  'plugin': 'coffee',
  'revision': 'r-rating',
  'slot': 'trail',
  'density': <dynamic>['row', 'card', 'page'],
  'label': '冲煮评分',
  'match': <String, dynamic>{
    'traits': <dynamic>['coffee/Brew@1'],
  },
};

Map<String, dynamic> _catalog({bool withCard = true}) => <String, dynamic>{
  'plugins': <dynamic>[
    <String, dynamic>{'id': 'std', 'version': '1'},
    <String, dynamic>{'id': 'coffee', 'version': '1'},
  ],
  'traits': <dynamic>[
    <String, dynamic>{'id': 'std/Titled@1'},
  ],
  'schemas': <dynamic>[
    <String, dynamic>{
      'id': 'coffee/brew@1',
      'traits': <dynamic>['coffee/Brew@1', 'std/Titled@1', 'std/HasText@1'],
    },
  ],
  'projections': <dynamic>[
    <String, dynamic>{
      'name': 'coffee/recent',
      'plugin': 'coffee',
      'from': 'coffee/Brew@1',
    },
  ],
  'views': <dynamic>[if (withCard) _cardIndex(), _ratingIndex()],
  'issues': <dynamic>[],
};

Map<String, dynamic> _row() => <String, dynamic>{
  'key': 'k-brew-1',
  'value': <String, dynamic>{
    'id': <String, dynamic>{r'$ref': _entityId},
    'title': '耶加雪菲 · 冲煮',
    'bean': '耶加雪菲',
    'ratio': 16.5,
    'temp_c': 92,
    'seconds': 28,
    'curve': <dynamic>[1.0, 3.0, 2.0, 5.0, 4.0],
    'rating': 2,
    'at_ms': 1765000000000,
    'body': '蜜桃与红茶尾韵',
  },
};

Map<String, dynamic> _sharedFixtureRender() {
  const candidates = <String>[
    '../crates/synap-runtime/tests/fixtures/declarative/container_prefix.json',
    'crates/synap-runtime/tests/fixtures/declarative/container_prefix.json',
  ];
  final file = candidates
      .map(File.new)
      .where((f) => f.existsSync())
      .firstOrNull;
  expect(file, isNotNull, reason: '缺少共享夹具 ${candidates.first}');
  final json = jsonDecode(file!.readAsStringSync()) as Map<String, dynamic>;
  return json['render'] as Map<String, dynamic>;
}

class _FakeBackend extends SynapBackend {
  _FakeBackend({this.cardRender}) : _catalogValue = _catalog();

  final Map<String, dynamic>? cardRender;
  final List<Map<String, dynamic>> snapshotQueries = <Map<String, dynamic>>[];

  Map<String, dynamic> _catalogValue;
  int rating = 2;
  final List<String> calls = <String>[];
  final List<String> viewInfoCalls = <String>[];

  void removeCardView() {
    _catalogValue = _catalog(withCard: false);
  }

  Map<String, dynamic> get entity => <String, dynamic>{
    'id': _entityId,
    'schema': 'coffee/brew@1',
    'heads': 1,
    'deleted': false,
    'traits': <String, dynamic>{
      'std/Titled@1': <String, dynamic>{'title': '耶加雪菲 · 冲煮'},
      'std/HasText@1': <String, dynamic>{'body': '蜜桃与红茶尾韵'},
      'coffee/Brew@1': <String, dynamic>{
        'bean': '耶加雪菲',
        'ratio': 16.5,
        'temp_c': 92,
        'seconds': 28,
        'curve': <dynamic>[1.0, 3.0, 2.0, 5.0, 4.0],
        'rating': rating,
        'at_ms': 1765000000000,
      },
    },
    'fields': <String, dynamic>{'bean': '耶加雪菲', 'ratio': 16.5},
    'history': <dynamic>[
      <String, dynamic>{'block': '0123456789abcdef', 'at_ms': 1765000000000},
    ],
  };

  Map<String, dynamic> _snapshot(Map<String, dynamic> queries) {
    final main = queries['main'];
    final projection = main is Map ? main['projection'] : null;
    if (main is Map) {
      snapshotQueries.add(<String, dynamic>{
        'projection': projection,
        if (main['prefix'] != null) 'prefix': main['prefix'],
        'direction': main['direction'],
        'window': main['window'],
      });
    }
    final rows = projection == 'coffee/recent'
        ? <dynamic>[_row()]
        : <dynamic>[];
    return <String, dynamic>{
      'type': 'snapshot',
      'snapshot': 's1',
      'results': <String, dynamic>{
        'main': <String, dynamic>{'rows': rows, 'next': null},
      },
    };
  }

  @override
  Future<Map<String, dynamic>> status() async => <String, dynamic>{
    'server_name': 'fake-node',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => _catalogValue;

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      _snapshot(queries);

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield _snapshot(queries);
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => entity;

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    calls.add('$id|$trait|$method|${args['rating']}');
    if (trait == 'coffee/Brew@1' && method == 'set_rating') {
      final next = args['rating'];
      if (next is int) rating = next;
    }
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async =>
      'created-entity';

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => <String, dynamic>{
    'id': id,
    'traits': <String>['coffee/Brew@1', 'std/Titled@1', 'std/HasText@1'],
    'construct': <String, dynamic>{
      'args': <dynamic>[
        <String, dynamic>{'name': 'bean', 'type': 'text'},
        <String, dynamic>{'name': 'ratio', 'type': 'float'},
      ],
    },
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => <String, dynamic>{
    'id': id,
    'doc': id == 'coffee/Brew@1' ? '一次手冲萃取' : null,
  };

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async =>
      <String, dynamic>{'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    viewInfoCalls.add(id);
    final render = switch (id) {
      'coffee/brew_card@1' => cardRender ?? _brewCardAst(),
      'coffee/brew_rating@1' => _brewRatingAst(),
      _ => <String, dynamic>{},
    };
    return <String, dynamic>{
      'id': id,
      'revision': (_catalogValue['views'] as List).singleWhere(
        (view) => view['id'] == id,
      )['revision'],
      'render': render,
    };
  }

  @override
  Future<void> close() async {}
}

class _TestViewport extends WorkspaceViewport {
  _TestViewport(super.workspace, {required this.page, required this._store});

  final WorkspacePage page;
  final RangeStore _store;
  String _lens = 'row';

  @override
  WorkspacePage? get currentPage => page;

  @override
  RangeStore? get store => _store;

  @override
  String get projectionLens => _lens;

  @override
  void setProjectionLens(String lens) {
    _lens = lens;
    notifyListeners();
  }
}

class _TestWorkspace extends WorkspaceController {
  _TestWorkspace({required this.page, required this._store});

  final WorkspacePage page;
  final RangeStore _store;

  @override
  bool isBoundTo(SynapBackend backend) => identical(_store.backend, backend);

  late final WorkspaceViewport _viewport = _TestViewport(
    this,
    page: page,
    store: _store,
  )..addListener(notifyListeners);

  @override
  WorkspaceViewport get viewport => _viewport;
}

/// 只把宿主真正依赖的会话面替换成夹具；投影窗口仍走真实 `RangeStore`。
class _FakeSession extends LiveSessionController {
  _FakeSession(this.fake)
    : super(
        initialNodeUrl: 'http://fake',
        initialMode: BackendMode.localFfi,
        autoConnect: false,
      ) {
    _store = RangeStore(backend: fake, projection: 'coffee/recent')..start();
  }

  final _FakeBackend fake;
  late final RangeStore _store;
  Map<String, dynamic> _catalogValue = _catalog();

  late final WorkspaceController _workspace = _TestWorkspace(
    page: WorkspacePage(
      id: 'coffee/recent',
      title: '最近冲煮',
      projection: 'coffee/recent',
    ),
    store: _store,
  )..addListener(notifyListeners);

  @override
  WorkspaceController get workspace => _workspace;

  @override
  SynapBackend get backend => fake;

  @override
  bool get connecting => false;

  @override
  String? get error => null;

  @override
  Map<String, dynamic>? get catalog => _catalogValue;

  void removeCardView() {
    fake.removeCardView();
    _catalogValue = _catalog(withCard: false);
    notifyListeners();
  }

  @override
  void dispose() {
    _store.dispose();
    super.dispose();
  }
}

Future<void> _pumpHost(WidgetTester tester, _FakeSession session) async {
  tester.view.physicalSize = const Size(900, 1000);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.apple, Brightness.light),
      builder: (context, inner) => adw.AdwTheme(
        data: buildSynapAdwTheme(Brightness.light),
        child: fluent.FluentTheme(
          data: buildSynapFluentTheme(Brightness.light),
          child: inner ?? const SizedBox.shrink(),
        ),
      ),
      home: Scaffold(
        body: ListenableBuilder(
          listenable: session,
          builder: (context, _) => LiveHostStage(
            session: session,
            viewport: session.workspace.viewport,
            onOpenSettings: () {},
            onSeedDemo: () async {},
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('coffee/recent → brew_card → 星级写回 → Lens 默认卡框 → remove_view 降级', (
    tester,
  ) async {
    final fake = _FakeBackend();
    final session = _FakeSession(fake);
    addTearDown(session.dispose);

    // 1. 投影行列来自 coffee/recent 覆盖值（覆盖索引不带 schema/traits，
    //    因此 row 层只走默认卡框；声明式槽位在点进实体后按真实 Trait 生效）。
    await _pumpHost(tester, session);
    expect(find.text('耶加雪菲 · 冲煮'), findsOneWidget);
    expect(find.text('粉水比'), findsNothing);

    // 2. 点进一条冲煮记录：body 槽由 brew_card 接管，指标与曲线出现。
    await tester.tap(find.text('耶加雪菲 · 冲煮'));
    await tester.pumpAndSettle();
    expect(fake.viewInfoCalls, contains('coffee/brew_card@1'));
    expect(fake.viewInfoCalls, contains('coffee/brew_rating@1'));
    expect(find.byIcon(Icons.star_rounded), findsNWidgets(2));
    expect(find.byIcon(Icons.star_outline_rounded), findsNWidgets(3));
    expect(find.text('粉水比'), findsOneWidget);
    expect(find.text('16.5'), findsWidgets);
    expect(find.text('92 °C'), findsOneWidget);
    expect(find.text('28 s'), findsOneWidget);
    expect(
      find.byType(CustomPaint),
      findsWidgets,
      reason: '曲线由 sparkline 的自绘节点渲染',
    );
    expect(tester.takeException(), isNull);

    // 3. 点第 4 颗星：当前详情就应显示写回后的评分。
    await tester.tap(find.byIcon(Icons.star_outline_rounded).at(1));
    await tester.pumpAndSettle();
    expect(fake.calls, <String>['$_entityId|coffee/Brew@1|set_rating|4']);
    expect(fake.rating, 4, reason: '窄腰写入已持久化');
    expect(find.byIcon(Icons.star_rounded), findsNWidgets(4));
    expect(find.byIcon(Icons.star_outline_rounded), findsOneWidget);

    // 离开再进入后仍与后端一致。
    session.workspace.viewport.popToRoot();
    await tester.pumpAndSettle();
    session.workspace.viewport.openEntity(_entityId);
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.star_rounded), findsNWidgets(4));
    expect(find.byIcon(Icons.star_outline_rounded), findsOneWidget);

    // 4. 切 Lens 到默认八槽卡框：两条声明式 view 一起让位，默认正文与
    //    未消费 Trait 的默认展示接管，内容仍完整可读。
    await tester.tap(find.byTooltip('切换视角 Lens'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('默认八槽卡框').last);
    await tester.pumpAndSettle();
    expect(find.text('粉水比'), findsNothing);
    expect(find.text('92 °C'), findsNothing);
    expect(find.byIcon(Icons.star_rounded), findsNothing);
    expect(find.text('蜜桃与红茶尾韵'), findsOneWidget);
    expect(find.text('耶加雪菲 · 冲煮'), findsOneWidget);
    expect(find.textContaining('coffee/Brew@1'), findsWidgets);
    expect(tester.takeException(), isNull);

    // 切回紧耦合卡片，确认 Lens 是可逆的用户选择。
    await tester.tap(find.byTooltip('切换视角 Lens'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('萃取参数').last);
    await tester.pumpAndSettle();
    expect(find.text('粉水比'), findsOneWidget);
    expect(find.byIcon(Icons.star_rounded), findsNWidgets(4));

    // 5. 后端 remove_view 后的目录：brew_card 消失，整页自动降级且仍可写。
    session.removeCardView();
    await tester.pumpAndSettle();
    expect(find.text('粉水比'), findsNothing);
    expect(find.text('耶加雪菲 · 冲煮'), findsOneWidget);
    expect(find.text('蜜桃与红茶尾韵'), findsOneWidget);
    expect(
      find.textContaining('coffee/Brew@1'),
      findsWidgets,
      reason: '默认卡框把未消费的 Trait 折叠进证据区',
    );

    await tester.tap(find.byIcon(Icons.star_outline_rounded).last);
    await tester.pumpAndSettle();
    expect(
      fake.calls.last,
      '$_entityId|coffee/Brew@1|set_rating|5',
      reason: '视图撤下后评分写回仍然可用',
    );
    expect(fake.rating, 5);

    // 刷新后评分从后端读回；整页仍是默认卡框，无白屏。
    session.workspace.viewport.popToRoot();
    await tester.pumpAndSettle();
    session.workspace.viewport.openEntity(_entityId);
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.star_rounded), findsNWidgets(5));
    expect(find.text('粉水比'), findsNothing);
    expect(find.text('蜜桃与红茶尾韵'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('共享夹具：实体页的容器视图把 key_prefix 带进真实订阅', (tester) async {
    final fake = _FakeBackend(cardRender: _sharedFixtureRender());
    final session = _FakeSession(fake);
    addTearDown(session.dispose);

    await _pumpHost(tester, session);
    await tester.tap(find.text('耶加雪菲 · 冲煮'));
    await tester.pumpAndSettle();

    final shelf = fake.snapshotQueries
        .where((query) => query['projection'] == 'reading/shelf')
        .toList();
    expect(shelf, isNotEmpty, reason: 'ui.container 必须发起真实订阅');
    expect(
      shelf.any(
        (query) =>
            query['prefix'] is List &&
            (query['prefix'] as List).length == 1 &&
            (query['prefix'] as List).first == _entityId,
      ),
      isTrue,
      reason: '实体页的 id 前缀必须进入查询',
    );
    expect(
      shelf.any((query) => query['prefix'] == null),
      isTrue,
      reason: '没有 row 时 row.* 前缀为空 = 整条投影',
    );
    expect(tester.takeException(), isNull);
  });
}
