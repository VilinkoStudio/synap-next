import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';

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

class _ModelBackend implements SynapBackend {
  _ModelBackend({this.writable = true});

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
      decisionFields!.addAll(args);
    } else {
      fields!.addAll(args);
    }
    changes.add(null);
  }

  @override
  Future<Map<String, dynamic>> capabilities() async => {
    'operations': [
      {
        'operation': 'read',
        'targets': ['main'],
        'hosts': ['http', 'ffi'],
      },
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

void main() {
  testWidgets(
    'remote settings load, save, preserve key and reset on vault switch',
    (tester) async {
      final backend = _ModelBackend();
      final other = _ModelBackend();
      final controller = AiController();
      controller.bind(_RemoteSession(backend));
      await tester.pump();
      expect(controller.ready, isTrue);
      await controller.configure(
        baseUrl: 'https://one',
        apiKey: 'test-key',
        model: 'first',
      );
      await controller.configure(
        baseUrl: 'https://one',
        apiKey: '',
        model: 'second',
      );
      expect(backend.fields!['api_key'], 'test-key');
      await expectLater(
        controller.configure(
          baseUrl: 'https://two',
          apiKey: '',
          model: 'second',
        ),
        throwsStateError,
      );
      controller.bind(_RemoteSession(other));
      await tester.pump();
      expect(controller.hasApiKey, isFalse);
      controller.bind(_RemoteSession(backend));
      await tester.pump();
      expect(controller.model, 'second');
      expect(controller.hasApiKey, isTrue);
      controller.dispose();
      await backend.changes.close();
      await other.changes.close();
    },
  );

  testWidgets('only decision model loads over HTTP without chat settings', (
    tester,
  ) async {
    final backend = _ModelBackend()
      ..decisionFields = {
        'endpoint': 'https://decision.example/v1/score',
        'model': 'recall-judge',
        'api_key': 'decision-key',
      };
    final controller = AiController();
    controller.bind(_RemoteSession(backend));
    await tester.pump();
    expect(controller.ready, isTrue);
    expect(controller.decisionEndpoint, 'https://decision.example/v1/score');
    expect(controller.decisionModel, 'recall-judge');
    expect(controller.hasDecisionApiKey, isTrue);
    expect(controller.decisionConfigured, isTrue);
    expect(backend.fields, isNull);
    controller.dispose();
    await backend.changes.close();
  });

  testWidgets('saving one purpose leaves the other vault service unchanged', (
    tester,
  ) async {
    final backend = _ModelBackend()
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
    controller.bind(_RemoteSession(backend));
    await tester.pump();
    await controller.configure(
      baseUrl: 'https://chat.example/v1',
      apiKey: '',
      model: 'chat-next',
    );
    expect(backend.fields!['model'], 'chat-next');
    expect(backend.fields!['api_key'], 'chat-key');
    expect(backend.decisionFields!['model'], 'decision-model');
    expect(backend.decisionFields!['api_key'], 'decision-key');
    expect(
      backend.decisionFields!['endpoint'],
      'https://decision.example/v1/score',
    );
    await controller.configureDecision(
      endpoint: 'https://decision.example/v1/score',
      apiKey: '',
      model: 'decision-next',
    );
    expect(backend.decisionFields!['model'], 'decision-next');
    expect(backend.decisionFields!['api_key'], 'decision-key');
    expect(backend.fields!['model'], 'chat-next');
    expect(backend.fields!['api_key'], 'chat-key');
    expect(controller.model, 'chat-next');
    expect(controller.decisionModel, 'decision-next');
    controller.dispose();
    await backend.changes.close();
  });

  testWidgets('switching vaults does not mix decision or chat settings', (
    tester,
  ) async {
    final first = _ModelBackend()
      ..fields = {
        'base_url': 'https://one.example/v1',
        'model': 'chat-one',
        'api_key': 'chat-one-key',
      }
      ..decisionFields = {
        'endpoint': 'https://one.example/v1/score',
        'model': 'decision-one',
        'api_key': 'decision-one-key',
      };
    final second = _ModelBackend()
      ..decisionFields = {
        'endpoint': 'https://two.example/v1/score',
        'model': 'decision-two',
        'api_key': 'decision-two-key',
      };
    final controller = AiController();
    controller.bind(_RemoteSession(first));
    await tester.pump();
    expect(controller.model, 'chat-one');
    expect(controller.decisionModel, 'decision-one');
    controller.bind(_RemoteSession(second));
    await tester.pump();
    expect(controller.model, isNot('chat-one'));
    expect(controller.hasApiKey, isFalse);
    expect(controller.decisionModel, 'decision-two');
    expect(controller.decisionEndpoint, 'https://two.example/v1/score');
    expect(controller.hasDecisionApiKey, isTrue);
    controller.bind(_RemoteSession(first));
    await tester.pump();
    expect(controller.model, 'chat-one');
    expect(controller.decisionModel, 'decision-one');
    controller.dispose();
    await first.changes.close();
    await second.changes.close();
  });

  testWidgets('read-only HTTP connection cannot overwrite vault settings', (
    tester,
  ) async {
    final backend = _ModelBackend(writable: false)
      ..decisionFields = {
        'endpoint': 'https://decision.example/v1/score',
        'model': 'decision-model',
        'api_key': 'decision-key',
      };
    final controller = AiController();
    controller.bind(_RemoteSession(backend));
    await tester.pump();
    expect(controller.canWrite, isFalse);
    expect(controller.decisionModel, 'decision-model');
    await expectLater(
      controller.configureDecision(
        endpoint: 'https://other.example/v1/score',
        apiKey: 'new-key',
        model: 'other',
      ),
      throwsStateError,
    );
    expect(backend.decisionFields!['model'], 'decision-model');
    expect(backend.decisionFields!['api_key'], 'decision-key');
    controller.dispose();
    await backend.changes.close();
  });
}
