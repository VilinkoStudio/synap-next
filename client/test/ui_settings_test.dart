import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/store/ui_settings.dart';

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
  final changes = StreamController<void>.broadcast();
  Map<String, dynamic>? fields;
  Map<String, dynamic> snapshot() => {
    'type': 'snapshot',
    'results': {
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
    },
  };
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield snapshot();
    yield* changes.stream.map((_) => snapshot());
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      snapshot();
  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {'fields': fields};
  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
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
    fields!.addAll(args);
    changes.add(null);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  test(
    'host preferences restore, worker preference stays scoped to its vault',
    () async {
      SharedPreferences.setMockInitialValues({});
      final settings = await UiSettings.open();
      await settings.saveConnection(
        'remoteHttp',
        'https://node.example',
        'vault-one',
      );
      await settings.setWorker('vault-one', true);
      final restored = await UiSettings.open();
      expect(restored.connection, (
        mode: 'remoteHttp',
        url: 'https://node.example',
        vault: 'vault-one',
      ));
      expect(restored.workerEnabled('vault-one'), isTrue);
      expect(restored.workerEnabled('vault-two'), isFalse);
    },
  );

  testWidgets(
    'remote settings load, save, preserve key and reset on vault switch',
    (tester) async {
      final backend = _ModelBackend();
      final other = _ModelBackend();
      final controller = AiController(null);
      controller.bind(_RemoteSession(backend));
      await tester.pump();
      expect(controller.ready, isTrue);
      await controller.configure(
        enabled: false,
        baseUrl: 'https://one',
        apiKey: 'test-key',
        model: 'first',
      );
      await controller.configure(
        enabled: false,
        baseUrl: 'https://one',
        apiKey: '',
        model: 'second',
      );
      expect(backend.fields!['api_key'], 'test-key');
      await expectLater(
        controller.configure(
          enabled: false,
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
}
