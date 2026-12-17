import 'dart:io';
import 'dart:convert';

import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/http_backend.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/shell/plugin_catalog_pane.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/plugin_review_dialog.dart';

const _source = '''
plugin "test.manager" { api = 1 }
trait "test.manager/Note@1" { read = { title = "text" } }
schema "test.manager/item" { fields = { title = "text" } }
impl "test.manager/Note@1" {
  schema = "test.manager/item@1",
  extract = function(r) return { title = r.title } end,
}
view "test.manager/card@1" {
  match = { schema = "test.manager/item@1", traits = { "test.manager/Note@1" } },
  slot = "body", density = { "card" }, render = ui.text(ui.get("Note.title"), { role = "title" })
}
''';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test(
    'FFI installs, exports and withdraws the reviewed view on a temporary vault',
    () async {
      FlutterSecureStorage.setMockInitialValues({});
      await initBundledBackend();
      final temp = await Directory.systemTemp.createTemp('plugin-management-');
      final backend = FfiBackend(dataDir: temp.path);
      addTearDown(() async {
        await backend.close();
        await temp.delete(recursive: true);
      });
      Future<String> open() async =>
          (await backend.captureDraft('open'))['id'] as String;

      final draft = await open();
      final report = await backend.stagePlugin(draft, _source);
      expect(report['draft'], draft);
      expect(
        (report['definitions'] as List).map((row) => row['kind']),
        everyElement('added'),
      );
      await expectLater(
        backend.pluginSource('test.manager'),
        throwsA(anything),
      );
      await backend.applyReviewedDraft(draft, report['root'] as String);
      final source = await backend.pluginSource('test.manager');
      expect(source, contains('test.manager/card@1'));
      final remove = await open();
      final change = await backend.stageRemoveView(
        remove,
        'test.manager/card@1',
      );
      expect(change['definitions'].single['kind'], 'removed');
      await backend.createEntity('test.manager/item@1', {
        'title': 'concurrent edit',
      });
      // Main moved after the review: the reviewed root must not publish.
      await expectLater(
        backend.applyReviewedDraft(remove, change['root'] as String),
        throwsA(anything),
      );
      await backend.captureDraft('discard', remove);
      expect(await backend.pluginSource('test.manager'), source);
      final reviewed = await open();
      final second = await backend.stageRemoveView(
        reviewed,
        'test.manager/card@1',
      );
      await backend.applyReviewedDraft(reviewed, second['root'] as String);
      expect(
        await backend.pluginSource('test.manager'),
        isNot(contains('test.manager/card@1')),
      );
    },
  );

  testWidgets('browse and remove one remote view in a narrow settings pane', (
    tester,
  ) async {
    const view = {
      'plugin': 'coffee',
      'id': 'coffee/card@1',
      'label': '咖啡卡片',
      'slot': 'body',
    };
    bool removed = false;
    final session = _CatalogSession(
      HttpBackend(
        baseUrl: 'http://example',
        client: MockClient((request) async {
          final path = request.url.path;
          final body = switch ((request.method, path)) {
            ('GET', '/v1/views') => view,
            ('POST', '/v1/drafts') => {'id': 'preview'},
            ('DELETE', '/v1/drafts/preview/views')
                when request.url.queryParameters['id'] == view['id'] =>
              {
                'draft': 'preview',
                'root': 'reviewed-root',
                'definitions': [
                  {'key': 'view coffee/card@1', 'kind': 'removed'},
                ],
                'migration': {'migrated': 0, 'failed': []},
              },
            ('POST', '/v1/drafts/preview/apply')
                when jsonDecode(request.body)['rebase'] == false &&
                    jsonDecode(request.body)['expected_root'] ==
                        'reviewed-root' =>
              {'applied': removed = true},
            _ => throw StateError(
              'Unexpected request: ${request.method} ${request.url}',
            ),
          };
          return http.Response.bytes(
            utf8.encode(jsonEncode(body)),
            200,
            headers: {'content-type': 'application/json'},
          );
        }),
      ),
      () => removed ? [] : [view],
    );
    addTearDown(session.dispose);
    await tester.pumpWidget(
      MaterialApp(
        theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
        home: Scaffold(
          body: SingleChildScrollView(
            child: SizedBox(
              width: 320,
              child: PluginCatalogPane(session: session),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('coffee'));
    await tester.pumpAndSettle();
    expect(find.text('导出插件'), findsOneWidget);
    await tester.enterText(find.byType(TextField), '咖啡');
    await tester.pumpAndSettle();
    await tester.tap(find.text('coffee/card@1'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('移除视图…'));
    await tester.pumpAndSettle();
    expect(removed, false);
    expect(find.text('将撤下 · 1'), findsOneWidget);
    await tester.tap(find.text('确认应用'));
    await tester.pumpAndSettle();
    expect(removed, true);
    expect(find.text('已应用到当前库'), findsOneWidget);
    expect(find.text('coffee/card@1'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'review a removal, re-preview on stale main, then apply the fresh draft',
    (tester) async {
      final backend = _ReviewBackend();
      await tester.pumpWidget(
        MaterialApp(
          theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
          home: Builder(
            builder: (context) => Scaffold(
              body: TextButton(
                onPressed: () => showDialog<bool>(
                  context: context,
                  builder: (_) => PluginReviewDialog(
                    management: backend,
                    title: '更新插件',
                    vault: 'example',
                    stage: backend.stage,
                  ),
                ),
                child: const Text('打开'),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('打开'));
      await tester.pumpAndSettle();
      expect(find.text('将撤下 · 1'), findsOneWidget);
      expect(find.text('view example/card@1'), findsOneWidget);
      await tester.tap(find.text('确认应用'));
      await tester.pumpAndSettle();
      expect(find.text('重新预览'), findsOneWidget);
      await tester.tap(find.text('重新预览'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('确认应用'));
      await tester.pumpAndSettle();
      expect(find.text('更新插件'), findsNothing);
      expect(backend.log, [
        'open 1',
        'stage 1',
        'apply 1 root 1',
        'discard 1',
        'open 2',
        'stage 2',
        'apply 2 root 2',
      ]);
    },
  );
}

class _ReviewBackend implements PluginManagement {
  int count = 0;
  final List<String> log = [];

  Future<Map<String, dynamic>> stage(String id) async {
    log.add('stage $id');
    return {
      'draft': id,
      'root': 'root $id',
      'definitions': [
        {'key': 'view example/card@1', 'kind': 'removed'},
      ],
      'migration': {'migrated': 0, 'failed': []},
    };
  }

  @override
  Future<Map<String, dynamic>> captureDraft(String action, [String? id]) async {
    if (action == 'open') id = '${++count}';
    log.add('$action $id');
    return {'id': id};
  }

  @override
  Future<Map<String, dynamic>> applyReviewedDraft(
    String draft,
    String root,
  ) async {
    log.add('apply $draft $root');
    if (draft == '1') {
      throw StateError('main moved since this draft was opened');
    }
    return {'applied': true};
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _CatalogSession extends LiveSessionController {
  _CatalogSession(this.backend, this.views)
    : super(
        initialNodeUrl: 'http://example',
        initialMode: BackendMode.remoteHttp,
        autoConnect: false,
      );

  @override
  final HttpBackend backend;
  final List<Map<String, String>> Function() views;

  @override
  List<Map<String, dynamic>> get plugins => [
    {'id': 'coffee'},
  ];
  @override
  Map<String, dynamic> get catalog => {'plugins': plugins, 'views': views()};
  @override
  Future<void> refreshCatalog() async {}
}
