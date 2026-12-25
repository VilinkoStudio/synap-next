import 'dart:async';

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/settings_panes/ai_pane.dart';

class _RemoteSession extends LiveSessionController {
  _RemoteSession(this.storeBackend)
    : super(
        initialNodeUrl: 'http://node',
        initialMode: BackendMode.remoteHttp,
        autoConnect: false,
      );
  final SynapBackend storeBackend;
  @override
  SynapBackend get backend => storeBackend;
}

class _PaneBackend implements SynapBackend {
  _PaneBackend({this.writable = true});

  final bool writable;
  final changes = StreamController<void>.broadcast();
  Map<String, dynamic>? fields;
  Map<String, dynamic>? decisionFields;

  Map<String, dynamic> snapshot(Map<String, dynamic> queries) => {
    'type': 'snapshot',
    'results': {
      if (queries.containsKey('service'))
        'service': {
          'rows': [
            if (fields != null)
              {
                'value': {
                  'id': {r'$ref': 'service-id'},
                },
              },
          ],
        },
      if (queries.containsKey('decision'))
        'decision': {
          'rows': [
            if (decisionFields != null)
              {
                'value': {
                  'id': {r'$ref': 'decision-id'},
                },
              },
          ],
        },
    },
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield snapshot(queries);
    yield* changes.stream.map((_) => snapshot(queries));
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      snapshot(queries);

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    if (id == 'decision-id') return {'fields': decisionFields};
    return {'fields': fields};
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    if (schema == 'synap.settings/decision_service@1') {
      decisionFields = {...args};
      changes.add(null);
      return 'decision-id';
    }
    fields = {...args};
    changes.add(null);
    return 'service-id';
  }

  @override
  Future<void> callEntity(
    String id,
    String trait,
    String method,
    Map<String, dynamic> args,
  ) async {
    if (id == 'decision-id') {
      decisionFields = {...?decisionFields, ...args};
    } else {
      fields = {...?fields, ...args};
    }
    changes.add(null);
  }

  @override
  Future<Map<String, dynamic>> capabilities() async => {
    'operations': [
      if (writable) ...[
        {
          'operation': 'create',
          'targets': ['main'],
          'hosts': ['http', 'ffi'],
        },
        {
          'operation': 'call',
          'targets': ['main'],
          'hosts': ['http', 'ffi'],
        },
      ],
    ],
  };

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _PaneHost extends StatefulWidget {
  const _PaneHost({required this.controller});
  final AiController controller;

  @override
  State<_PaneHost> createState() => _PaneHostState();
}

class _PaneHostState extends State<_PaneHost> {
  late final TextEditingController _baseUrl;
  late final TextEditingController _apiKey;
  late final TextEditingController _model;

  @override
  void initState() {
    super.initState();
    _baseUrl = TextEditingController();
    _apiKey = TextEditingController();
    _model = TextEditingController();
  }

  @override
  void dispose() {
    _baseUrl.dispose();
    _apiKey.dispose();
    _model.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
      home: Scaffold(
        body: ListenableBuilder(
          listenable: widget.controller,
          builder: (context, _) => SingleChildScrollView(
            child: AiPane(
              aiController: widget.controller,
              baseUrlController: _baseUrl,
              apiKeyController: _apiKey,
              modelController: _model,
            ),
          ),
        ),
      ),
    );
  }
}

void main() {
  testWidgets('HTTP settings pane shows vault decision model', (tester) async {
    final backend = _PaneBackend()
      ..decisionFields = {
        'endpoint': 'https://decision.example/v1/score',
        'model': 'recall-judge',
        'api_key': 'decision-secret',
      };
    final controller = AiController();
    addTearDown(() async {
      controller.dispose();
      await backend.changes.close();
    });
    controller.bind(_RemoteSession(backend));
    await tester.pumpWidget(_PaneHost(controller: controller));
    await tester.pump();
    await tester.pump();
    expect(find.text('Recall 决策模型'), findsOneWidget);
    expect(find.text('AI 终端'), findsOneWidget);
    expect(find.text('recall-judge'), findsOneWidget);
    expect(find.text('https://decision.example/v1/score'), findsOneWidget);
    expect(find.text('decision-secret'), findsNothing);
    expect(find.text('获取列表'), findsOneWidget);
    expect(find.textContaining('完整 Decisions 推理地址'), findsOneWidget);
    expect(find.textContaining('/models'), findsOneWidget);
  });

  testWidgets('saving chat model does not change displayed decision model', (
    tester,
  ) async {
    final backend = _PaneBackend()
      ..fields = {
        'base_url': 'https://chat.example/v1',
        'model': 'chat-model',
        'api_key': 'chat-key',
      }
      ..decisionFields = {
        'endpoint': 'https://decision.example/v1/score',
        'model': 'decision-model',
        'api_key': 'decision-key',
      };
    final controller = AiController();
    addTearDown(() async {
      controller.dispose();
      await backend.changes.close();
    });
    controller.bind(_RemoteSession(backend));
    await tester.pumpWidget(_PaneHost(controller: controller));
    await tester.pump();
    await tester.pump();
    await tester.enterText(
      find.widgetWithText(TextField, 'chat-model'),
      'chat-next',
    );
    await tester.tap(find.text('保存并生效'));
    await tester.pump();
    await tester.pump();
    expect(backend.fields!['model'], 'chat-next');
    expect(backend.decisionFields!['model'], 'decision-model');
    expect(find.text('decision-model'), findsOneWidget);
  });

  testWidgets('read-only pane shows saved decision without overwriting', (
    tester,
  ) async {
    final backend = _PaneBackend(writable: false)
      ..decisionFields = {
        'endpoint': 'https://decision.example/v1/score',
        'model': 'decision-model',
        'api_key': 'decision-key',
      };
    final controller = AiController();
    addTearDown(() async {
      controller.dispose();
      await backend.changes.close();
    });
    controller.bind(_RemoteSession(backend));
    await tester.pumpWidget(_PaneHost(controller: controller));
    await tester.pump();
    await tester.pump();
    expect(find.text('decision-model'), findsOneWidget);
    expect(find.textContaining('不能写入库内设置'), findsWidgets);
    await tester.ensureVisible(find.text('保存决策配置'));
    await tester.tap(find.text('保存决策配置'));
    await tester.pump();
    expect(backend.decisionFields!['model'], 'decision-model');
    expect(backend.decisionFields!['api_key'], 'decision-key');
  });

  testWidgets('narrow and linux dark layouts render without overflow', (
    tester,
  ) async {
    final backend = _PaneBackend()
      ..fields = {
        'base_url': 'https://chat.example/v1',
        'model': 'gpt-4.1-mini',
        'api_key': 'secret-chat-key',
      }
      ..decisionFields = {
        'endpoint': 'https://decision.example/v1/decisions',
        'model': 'recall-judge',
      };
    final controller = AiController();
    addTearDown(() async {
      controller.dispose();
      await backend.changes.close();
    });
    controller.bind(_RemoteSession(backend));

    final baseUrlCtrl = TextEditingController();
    final apiKeyCtrl = TextEditingController();
    final modelCtrl = TextEditingController();
    addTearDown(() {
      baseUrlCtrl.dispose();
      apiKeyCtrl.dispose();
      modelCtrl.dispose();
    });

    for (final width in [507.0, 320.0]) {
      await tester.pumpWidget(
        adw.AdwTheme(
          data: buildSynapAdwTheme(Brightness.dark),
          child: MaterialApp(
            theme: buildSynapThemeData(PlatformStyle.linux, Brightness.dark),
            home: Scaffold(
              body: Center(
                child: SizedBox(
                  width: width,
                  child: ListenableBuilder(
                    listenable: controller,
                    builder: (context, _) => SingleChildScrollView(
                      padding: const EdgeInsets.all(16),
                      child: AiPane(
                        aiController: controller,
                        baseUrlController: baseUrlCtrl,
                        apiKeyController: apiKeyCtrl,
                        modelController: modelCtrl,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
    }

    // Secret field toggles obscureText on tap.
    final visibilityBtn = find.byIcon(Icons.visibility_outlined).first;
    await tester.ensureVisible(visibilityBtn);
    await tester.tap(visibilityBtn);
    await tester.pump();
    expect(find.byIcon(Icons.visibility_off_outlined), findsOneWidget);
  });
}
