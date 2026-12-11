import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/scene/declarative_view.dart';
import 'package:synap_client/scene/scene_model.dart';
import 'package:synap_client/scene/synap_frame.dart';
import 'package:synap_client/scene/view_matcher.dart';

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
            'traits': <dynamic>[
              'coffee/Brew@1',
              'std/Titled@1',
              'std/Tagged@1',
            ],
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

void main() {
  test('五级特异性排序：Pinned > Schema/Projection > 多 Trait > 单 Trait', () {
    final matcher = ViewMatcher.fromCatalog(_catalog());
    const traits = <String>[
      'coffee/Brew@1',
      'std/Titled@1',
      'std/Tagged@1',
    ];

    final matches = matcher.match(
      slot: 'body',
      density: Density.card,
      schema: 'coffee/brew@1',
      traits: traits,
    );
    expect(
      matches.map((m) => m.meta.id).toList(),
      <String>[
        'coffee/brew_card@1',
        'coffee/brew_multi3@1',
        'coffee/brew_multi@1',
        'coffee/brew_single@1',
      ],
    );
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

  testWidgets('brew_card@1 在 SynapFrame 中正确渲染（含 fmt / when / sparkline）',
      (tester) async {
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
    expect(tester.takeException(), isNull);
  });

  testWidgets('brew_rating@1 点击 stars 调用 callEntity(set_rating)', (tester) async {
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

    expect(find.textContaining('暂不支持的组件：totally_unknown_widget'), findsOneWidget);
    expect(find.textContaining('暂不支持的组件：bad_node'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('五套 PlatformStyle（含 Linux Adwaitter）渲染零布局溢出',
      (tester) async {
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
      'revision': 'fake-$id',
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
  Future<String> createEntity(String schema, Map<String, dynamic> args) async =>
      'created-entity';

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => <String, dynamic>{
        'id': id,
        'construct': <String, dynamic>{
          'args': <dynamic>[
            <String, dynamic>{'name': 'ratio'},
            <String, dynamic>{'name': 'bean'},
          ],
        },
      };

  @override
  Future<Map<String, dynamic>> traitInfo(String id) async =>
      <String, dynamic>{'id': id};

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
  Future<Map<String, dynamic>> status() async =>
      <String, dynamic>{'server_name': 'fake', 'root': 'abcdef1234567890'};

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
