import 'dart:convert';
import 'dart:io';

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/declarative_view.dart';
import 'package:synap_client/scene/view_types.dart';
import 'package:synap_client/scene/synap_frame.dart';
import 'package:synap_client/scene/view_matcher.dart';
import 'package:synap_client/store/range_store.dart';

/// 012 冻结契约 §二 的 JSON 夹具（不依赖 Rust 侧 task 01–04 的实现）。
Map<String, dynamic> _node(String kind) => <String, dynamic>{r'$node': kind};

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
    <String, dynamic>{
      r'$node': 'when',
      'cond': <String, dynamic>{
        r'$node': 'eq',
        'left': _node('density'),
        'right': 'page',
      },
      'then': <String, dynamic>{
        r'$node': 'button',
        'label': '按此参数再冲一杯',
        'kind': 'ghost',
        'on_tap': <String, dynamic>{
          r'$node': 'construct',
          'schema': 'coffee/brew@1',
          'args': <String, dynamic>{
            'ratio': _get('Brew.ratio'),
            'bean': _get('Brew.bean'),
          },
        },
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

ViewData _brewData() => const ViewData(
  entityId: '01a263a0-0000-7000-8000-0000000000a1',
  traits: <String, dynamic>{
    'coffee/Brew@1': <String, dynamic>{
      'ratio': 16.5,
      'temp_c': 92,
      'seconds': 28,
      'rating': 2,
      'curve': <dynamic>[1, 3, 2, 5, 4],
      'bean': '耶加雪菲',
    },
  },
);

Map<String, dynamic> _catalog() => <String, dynamic>{
  'views': <dynamic>[
    <String, dynamic>{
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
    },
    <String, dynamic>{
      'id': 'coffee/brew_rating@1',
      'plugin': 'coffee',
      'revision': 'r-rating',
      'slot': 'trail',
      'density': <dynamic>['row', 'card', 'page'],
      'label': '冲煮评分',
      'match': <String, dynamic>{
        'traits': <dynamic>['coffee/Brew@1'],
      },
    },
    <String, dynamic>{
      'id': 'coffee/brew_multi@1',
      'plugin': 'coffee',
      'revision': 'r-multi-2',
      'slot': 'body',
      'density': <dynamic>['card'],
      'label': '双 Trait',
      'match': <String, dynamic>{
        'traits': <dynamic>['coffee/Brew@1', 'std/Titled@1'],
      },
    },
    <String, dynamic>{
      'id': 'coffee/brew_multi3@1',
      'plugin': 'coffee',
      'revision': 'r-multi-3',
      'slot': 'body',
      'density': <dynamic>['card'],
      'label': '三 Trait',
      'match': <String, dynamic>{
        'traits': <dynamic>['coffee/Brew@1', 'std/Titled@1', 'std/Tagged@1'],
      },
    },
    <String, dynamic>{
      'id': 'coffee/brew_single@1',
      'plugin': 'coffee',
      'revision': 'r-single',
      'slot': 'body',
      'density': <dynamic>['card'],
      'label': '单 Trait',
      'match': <String, dynamic>{
        'traits': <dynamic>['coffee/Brew@1'],
      },
    },
    <String, dynamic>{
      'id': 'reading/shelf_row@1',
      'plugin': 'reading',
      'revision': 'r-shelf',
      'slot': 'root',
      'density': <dynamic>['row'],
      'label': '书架行',
      'match': <String, dynamic>{'projection': 'reading/shelf'},
    },
  ],
};

/// 与 `crates/synap-runtime/tests/view_validation.rs` 共用的可执行夹具：
/// Rust 安装期校验过的 `render` 就是这里实际解释的树。
Map<String, dynamic> _sharedFixture() {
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

void main() {
  test('五级特异性排序：Pinned > Schema/Projection > 多 Trait > 单 Trait', () {
    final matcher = ViewMatcher.fromCatalog(_catalog());
    const traits = <String>['coffee/Brew@1', 'std/Titled@1', 'std/Tagged@1'];

    final matches = matcher.match(
      slot: 'body',
      density: Density.card,
      schema: 'coffee/brew@1',
      traits: traits,
    );
    expect(matches.map((m) => m.meta.id).toList(), <String>[
      'coffee/brew_card@1',
      'coffee/brew_multi3@1',
      'coffee/brew_multi@1',
      'coffee/brew_single@1',
    ]);
    expect(matches.first.specificity, ViewSpecificity.schemaOrProjection);
    expect(matches[1].specificity, ViewSpecificity.multiTrait);
    expect(matches.last.specificity, ViewSpecificity.singleTrait);

    // 显式 Pinned Lens 永远排第一。
    final pinned = matcher.match(
      slot: 'body',
      density: Density.card,
      schema: 'coffee/brew@1',
      traits: traits,
      pinnedViewId: 'coffee/brew_single@1',
    );
    expect(pinned.first.meta.id, 'coffee/brew_single@1');
    expect(pinned.first.specificity, ViewSpecificity.pinned);

    // 投影紧耦合同样属于第 2 级，且只在密度 / 槽位匹配时出现。
    final shelf = matcher.match(
      slot: 'root',
      density: Density.row,
      projection: 'reading/shelf',
    );
    expect(shelf.single.meta.id, 'reading/shelf_row@1');
    expect(shelf.single.specificity, ViewSpecificity.schemaOrProjection);
    expect(
      matcher.match(
        slot: 'root',
        density: Density.card,
        projection: 'reading/shelf',
      ),
      isEmpty,
    );
  });

  test('AST 按 (id, revision) 缓存，滚动不重复拉取', () async {
    final backend = _FakeBackend();
    final matcher = ViewMatcher.fromCatalog(_catalog());
    final meta = matcher.byId('coffee/brew_card@1')!;

    final first = await matcher.loadAst(backend, meta);
    final second = await matcher.loadAst(backend, meta);

    expect(first, isNotNull);
    expect(second, same(first));
    expect(backend.viewInfoCalls, 1);
  });

  testWidgets('brew_card@1 在 SynapFrame 中正确渲染（含 fmt / when / sparkline）', (
    tester,
  ) async {
    await _pumpThemed(
      tester,
      SynapFrame(
        density: Density.card,
        title: '耶加雪菲 · 冲煮记录',
        body: DeclarativeViewRenderer(
          backend: _FakeBackend(),
          ast: _brewCardAst(),
          data: _brewData(),
          density: Density.card,
        ),
      ),
    );

    expect(find.text('粉水比'), findsOneWidget);
    expect(find.text('16.5'), findsOneWidget);
    expect(find.text('92 °C'), findsOneWidget);
    expect(find.text('28 s'), findsOneWidget);
    final chart = find.descendant(
      of: find.byType(DeclarativeViewRenderer),
      matching: find.byWidgetPredicate(
        (w) => w is CustomPaint && w.painter != null,
      ),
    );
    expect(chart, findsOneWidget);
    expect(tester.getSize(chart).isEmpty, isFalse);
    expect(tester.takeException(), isNull);
  });

  testWidgets('配方参数齐全时跳过可选曲线与笔记，直接打开新记录', (tester) async {
    final backend = _FakeBackend();
    final opened = <String>[];
    await _pumpThemed(
      tester,
      DeclarativeViewRenderer(
        backend: backend,
        ast: _brewCardAst(),
        data: _brewData(),
        density: Density.page,
        onOpenEntity: opened.add,
      ),
    );
    await tester.tap(find.text('按此参数再冲一杯'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(backend.created.single.$1, 'coffee/brew@1');
    expect(backend.created.single.$2, {'bean': '耶加雪菲', 'ratio': 16.5});
    expect(opened, ['created-entity']);
  });

  testWidgets('缺豆名只补豆名，保留视图给出的粉水比与目标类型', (tester) async {
    final backend = _FakeBackend();
    await _pumpThemed(
      tester,
      DeclarativeViewRenderer(
        backend: backend,
        ast: _brewCardAst(),
        data: const ViewData(
          traits: {
            'coffee/Brew@1': {'ratio': 16.5},
          },
        ),
        density: Density.page,
      ),
    );
    await tester.tap(find.text('按此参数再冲一杯'));
    await tester.pumpAndSettle();
    expect(backend.created, isEmpty);
    expect(find.byType(TextField), findsOneWidget);
    await tester.enterText(find.byType(TextField), '保山');
    await tester.pump();
    await tester.tap(find.text('创建'));
    await tester.pumpAndSettle();
    expect(backend.created.single.$1, 'coffee/brew@1');
    expect(backend.created.single.$2, {'ratio': 16.5, 'bean': '保山'});
  });

  testWidgets('brew_rating@1 点击 stars 调用 callEntity(set_rating)', (
    tester,
  ) async {
    final backend = _FakeBackend();
    await _pumpThemed(
      tester,
      SynapFrame(
        density: Density.page,
        title: '耶加雪菲 · 冲煮记录',
        trail: DeclarativeViewRenderer(
          backend: backend,
          ast: _brewRatingAst(),
          data: _brewData(),
          density: Density.page,
        ),
      ),
    );

    expect(find.byIcon(Icons.star_rounded), findsNWidgets(2));
    expect(find.byIcon(Icons.star_outline_rounded), findsNWidgets(3));

    // 点第 4 颗星（outline 的第 2 颗），验证 arg("value") 被送入写入参数。
    await tester.tap(find.byIcon(Icons.star_outline_rounded).at(1));
    await tester.pumpAndSettle();

    expect(backend.calls, hasLength(1));
    final call = backend.calls.single;
    expect(call.entityId, '01a263a0-0000-7000-8000-0000000000a1');
    expect(call.trait, 'coffee/Brew@1');
    expect(call.method, 'set_rating');
    expect(call.args['rating'], 4);
    expect(tester.takeException(), isNull);
  });

  testWidgets('未知 \$node / 非法表达式安全降级且绝不白屏', (tester) async {
    final ast = <String, dynamic>{
      r'$node': 'col',
      'gap': 'xs',
      'children': <dynamic>[
        _node('totally_unknown_widget'),
        <String, dynamic>{
          r'$node': 'text',
          'value': <String, dynamic>{r'$node': 'get', 'path': 42},
        },
        <String, dynamic>{
          r'$node': 'text',
          'value': <String, dynamic>{
            r'$node': 'fmt',
            'tpl': '{9}',
            'args': <dynamic>[_node('no_such_expr')],
          },
        },
        <String, dynamic>{
          r'$node': 'row',
          'children': <dynamic>[
            <String, dynamic>{r'$node': 'bad_node'},
            <String, dynamic>{
              r'$node': 'text',
              'value': <String, dynamic>{
                r'$node': 'gt',
                'left': _get('Brew.missing'),
                'right': 3,
              },
            },
          ],
        },
      ],
    };

    await _pumpThemed(
      tester,
      SynapFrame(
        density: Density.card,
        title: '降级验证',
        body: DeclarativeViewRenderer(
          backend: _FakeBackend(),
          ast: ast,
          data: _brewData(),
          density: Density.card,
        ),
      ),
    );

    expect(
      find.textContaining('暂不支持的组件：totally_unknown_widget'),
      findsOneWidget,
    );
    expect(find.textContaining('暂不支持的组件：bad_node'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('五套 PlatformStyle（含 Linux Adwaitter）渲染零布局溢出', (tester) async {
    for (final style in PlatformStyle.values) {
      await _pumpThemed(
        tester,
        SynapFrame(
          density: Density.card,
          title: '耶加雪菲 · 冲煮记录',
          body: DeclarativeViewRenderer(
            backend: _FakeBackend(),
            ast: _brewCardAst(),
            data: _brewData(),
            density: Density.card,
          ),
        ),
        style: style,
        size: const Size(390, 844),
      );
      expect(
        tester.takeException(),
        isNull,
        reason: '${style.name} 下出现布局溢出或渲染异常',
      );
      expect(find.text('16.5'), findsOneWidget);
    }
  });

  testWidgets('共享夹具：key_prefix 求值后原样交给容器宿主（实体页/投影页同一语义）', (tester) async {
    final containers = <_ContainerCall>[];
    final embeds = <String>[];
    Widget renderer(ViewData data) => DeclarativeViewRenderer(
      backend: _FakeBackend(),
      ast: _sharedFixture(),
      data: data,
      density: Density.page,
      onContainer: (projection, lens, density, prefix) {
        containers.add(_ContainerCall(projection, lens, density, prefix));
        return const SizedBox.shrink();
      },
      onEmbed: (ref, density) {
        embeds.add(ref);
        return const SizedBox.shrink();
      },
    );

    // 投影页：row 提供 row.* 前缀；id 前缀来自当前实体。
    await _pumpThemed(
      tester,
      renderer(
        const ViewData(
          entityId: 'e1',
          row: <String, dynamic>{
            'id': 'e1',
            'author': '村上春树',
            'tags': <dynamic>['coffee', 'tea'],
          },
        ),
      ),
    );
    expect(containers.map((c) => c.projection).toSet(), <String>{
      'reading/shelf',
    });
    expect(containers.take(3).map((c) => c.prefix).toList(), <List<Object?>?>[
      <Object?>['e1'],
      <Object?>['村上春树'],
      null,
    ]);
    // each 里的容器用循环变量作前缀：嵌套作用域必须一路传到查询参数。
    expect(containers.skip(3).map((c) => c.prefix).toList(), <List<Object?>?>[
      <Object?>['coffee'],
      <Object?>['tea'],
    ]);
    // 递归组合里的 embed 与容器共用同一棵树，引用不丢。
    expect(embeds, <String>['e1']);
    expect(tester.takeException(), isNull);

    // 实体页没有 row：id 前缀相同，row.* 前缀求值为空 = 整条投影。
    containers.clear();
    await _pumpThemed(tester, renderer(const ViewData(entityId: 'e1')));
    expect(containers.take(3).map((c) => c.prefix).toList(), <List<Object?>?>[
      <Object?>['e1'],
      null,
      null,
    ]);
  });

  testWidgets('非法 key_prefix 给出确定提示，不静默退化成整条投影', (tester) async {
    var built = 0;
    await _pumpThemed(
      tester,
      DeclarativeViewRenderer(
        backend: _FakeBackend(),
        ast: <String, dynamic>{
          r'$node': 'container',
          'projection': 'reading/shelf',
          'key_prefix': 1.5,
        },
        data: const ViewData(entityId: 'e1'),
        density: Density.page,
        onContainer: (projection, lens, density, prefix) {
          built++;
          return const SizedBox.shrink();
        },
      ),
    );
    expect(built, 0);
    expect(find.text('容器前缀只支持标量或标量列表'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  test('RangeStore 首屏/翻页/刷新/重订阅都带同一 key_prefix，越界行不进窗口', () async {
    final backend = _PrefixBackend();
    final store = RangeStore(
      backend: backend,
      projection: 'reading/shelf',
      prefix: const <Object?>['e1'],
      pageSize: 2,
    );
    store.start();
    await pumpEventQueue();
    expect(store.rows.map((row) => row.key).toList(), <String>['e1-1', 'e1-2']);
    expect(
      store.rows.every((row) => row.value['bucket'] == 'e1'),
      isTrue,
      reason: '首屏订阅不能混入其它前缀',
    );

    await store.loadMore();
    await pumpEventQueue();
    expect(
      store.rows.every((row) => row.value['bucket'] == 'e1'),
      isTrue,
      reason: '翻页预读不能混入其它前缀',
    );
    expect(store.rows.length, greaterThan(2));
    final span = backend.lastQuery('span');
    expect(span['prefix'], <Object?>['e1']);

    store.refresh();
    await pumpEventQueue();
    expect(store.rows.map((row) => row.key).toList(), <String>['e1-1', 'e1-2']);
    expect(backend.lastQuery('page')['prefix'], <Object?>['e1']);

    await store.loadMore();
    await pumpEventQueue();
    store.reconnect();
    await pumpEventQueue();
    expect(store.rows.every((row) => row.value['bucket'] == 'e1'), isTrue);
    expect(backend.lastQuery('span')['prefix'], <Object?>['e1']);

    await store.loadBefore();
    await pumpEventQueue();
    expect(backend.queries.last['direction'], 'backward');
    expect(backend.queries.last['prefix'], <Object?>['e1']);
    expect(store.rows.every((row) => row.value['bucket'] == 'e1'), isTrue);
    expect(backend.queries.every((query) => query['prefix'] != null), isTrue);
    store.dispose();
  });

  test('空前缀与不写前缀完全等价（整条投影的原语义）', () async {
    final absent = _PrefixBackend();
    final omitted = RangeStore(
      backend: absent,
      projection: 'reading/shelf',
      pageSize: 2,
    )..start();
    await pumpEventQueue();
    final empty = _PrefixBackend();
    final explicit = RangeStore(
      backend: empty,
      projection: 'reading/shelf',
      prefix: const <Object?>[],
      pageSize: 2,
    )..start();
    await pumpEventQueue();

    expect(absent.queries.single.containsKey('prefix'), isFalse);
    expect(empty.queries.single.containsKey('prefix'), isFalse);
    // 缺省前缀 = 空前缀：同一页、同一窗口，谁都没有被过滤掉。
    expect(omitted.rows.map((row) => row.key).toList(), <String>[
      'e1-1',
      'e1-2',
    ]);
    expect(
      explicit.rows.map((row) => row.key).toList(),
      omitted.rows.map((row) => row.key).toList(),
    );
    expect(absent.queries.single['window'], empty.queries.single['window']);
    omitted.dispose();
    explicit.dispose();
  });
}

Future<void> _pumpThemed(
  WidgetTester tester,
  Widget child, {
  PlatformStyle style = PlatformStyle.apple,
  Size size = const Size(430, 900),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);

  await tester.pumpWidget(
    MaterialApp(
      theme: buildSynapThemeData(style, Brightness.light),
      builder: (context, inner) => adw.AdwTheme(
        data: buildSynapAdwTheme(Brightness.light),
        child: fluent.FluentTheme(
          data: buildSynapFluentTheme(Brightness.light),
          child: inner ?? const SizedBox.shrink(),
        ),
      ),
      home: Scaffold(
        body: SingleChildScrollView(
          padding: const EdgeInsets.all(16),
          child: child,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

class _FakeBackend extends SynapBackend {
  int viewInfoCalls = 0;
  final List<_RecordedCall> calls = <_RecordedCall>[];
  final created = <(String, Map<String, dynamic>)>[];

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    viewInfoCalls++;
    final render = switch (id) {
      'coffee/brew_card@1' => _brewCardAst(),
      'coffee/brew_rating@1' => _brewRatingAst(),
      _ => <String, dynamic>{},
    };
    return <String, dynamic>{
      'id': id,
      'revision': (_catalog()['views'] as List).singleWhere(
        (view) => view['id'] == id,
      )['revision'],
      'render': render,
    };
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    calls.add(_RecordedCall(id, trait, method, args));
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    created.add((schema, args));
    return 'created-entity';
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => <String, dynamic>{
    'id': id,
    'construct': <String, dynamic>{
      'args': {
        'bean': 'text',
        'ratio': 'float?',
        'curve': '[float]?',
        'text': 'text?',
      },
    },
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => <String, dynamic>{
    'id': id,
  };

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async =>
      <String, dynamic>{'name': id};

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => <String, dynamic>{
    'id': id,
    'schema': 'coffee/brew@1',
    'heads': 1,
    'traits': _brewData().traits,
  };

  @override
  Future<Map<String, dynamic>> catalog() async => _catalog();

  @override
  Future<Map<String, dynamic>> status() async => <String, dynamic>{
    'server_name': 'fake',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      <String, dynamic>{'snapshot': 's1', 'results': <String, dynamic>{}};

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) =>
      const Stream<WatchFrame>.empty();

  @override
  Future<void> close() async {}
}

class _RecordedCall {
  _RecordedCall(this.entityId, this.trait, this.method, this.args);

  final String entityId;
  final String trait;
  final String method;
  final Map<String, dynamic> args;
}

class _ContainerCall {
  _ContainerCall(this.projection, this.lens, this.density, this.prefix);

  final String projection;
  final String? lens;
  final Density density;
  final List<Object?>? prefix;
}

/// 只按查询里的 `prefix` 过滤；缺省前缀 = 整条投影。任何阶段漏传前缀，
/// 就越界行直接出现在窗口里，测试立刻失败。
class _PrefixBackend extends SynapBackend {
  final List<Map<String, dynamic>> queries = <Map<String, dynamic>>[];

  final List<Map<String, dynamic>> _dataset = <Map<String, dynamic>>[
    for (var i = 1; i <= 5; i++)
      <String, dynamic>{
        'key': 'e1-$i',
        'value': <String, dynamic>{'bucket': 'e1', 'id': 'e1-$i'},
      },
    for (var i = 1; i <= 5; i++)
      <String, dynamic>{
        'key': 'e2-$i',
        'value': <String, dynamic>{'bucket': 'e2', 'id': 'e2-$i'},
      },
  ];

  Map<String, dynamic> lastQuery(String windowKind) => queries.lastWhere(
    (query) => (query['window'] as Map)['kind'] == windowKind,
  );

  Map<String, dynamic> _result(Map<String, dynamic> main) {
    final prefix = main['prefix'] as List?;
    final window = (main['window'] as Map).cast<String, dynamic>();
    final direction = main['direction'] as String? ?? 'forward';
    var rows = prefix == null
        ? List<Map<String, dynamic>>.of(_dataset)
        : _dataset
              .where((row) => (row['value'] as Map)['bucket'] == prefix.first)
              .toList();
    String? next;
    if (window['kind'] == 'page') {
      final limit = window['limit'] as int? ?? 40;
      final after = window['after'] as String?;
      if (direction == 'backward') {
        final idx = after == null
            ? rows.length
            : rows.indexWhere((row) => row['key'] == after);
        final end = idx < 0 ? rows.length : idx;
        rows = rows.sublist(end > limit ? end - limit : 0, end);
      } else {
        final start = after == null
            ? 0
            : rows.indexWhere((row) => row['key'] == after) + 1;
        final slice = rows.skip(start).take(limit).toList();
        next = rows.length > start + slice.length
            ? slice.last['key'] as String
            : null;
        rows = slice;
      }
    } else {
      final lower = window['lower'] as String?;
      final upper = window['upper'] as String?;
      final lo = lower == null
          ? 0
          : rows.indexWhere((row) => row['key'] == lower);
      final hi = upper == null
          ? rows.length - 1
          : rows.indexWhere((row) => row['key'] == upper);
      if (lo >= 0 && hi >= lo) rows = rows.sublist(lo, hi + 1);
    }
    return <String, dynamic>{'rows': rows, 'next': next};
  }

  Map<String, dynamic> _snapshot(Map<String, dynamic> body) {
    final main = (body['main'] as Map).cast<String, dynamic>();
    queries.add(<String, dynamic>{
      'projection': main['projection'],
      if (main['prefix'] != null) 'prefix': main['prefix'],
      'direction': main['direction'],
      'window': Map<String, dynamic>.from(main['window'] as Map),
    });
    return <String, dynamic>{
      'snapshot': 's1',
      'results': <String, dynamic>{'main': _result(main)},
    };
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> body) async =>
      _snapshot(body);

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> body) async* {
    yield <String, dynamic>{'type': 'snapshot', ..._snapshot(body)};
  }

  @override
  Future<Map<String, dynamic>> status() async => <String, dynamic>{
    'server_name': 'fake',
    'root': 'abcdef1234567890',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => _catalog();

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => <String, dynamic>{
    'id': id,
    'schema': 'reading/book@1',
    'traits': <String, dynamic>{},
  };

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
  Future<Map<String, dynamic>> schemaInfo(String id) async => <String, dynamic>{
    'id': id,
  };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => <String, dynamic>{
    'id': id,
  };

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) async =>
      <String, dynamic>{'name': id};

  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async =>
      <String, dynamic>{
        'id': id,
        'revision': 'fake',
        'render': <String, dynamic>{},
      };

  @override
  Future<void> close() async {}
}
