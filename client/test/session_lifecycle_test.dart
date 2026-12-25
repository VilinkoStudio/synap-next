import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/ai_controller.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/store/ui_settings.dart';

Future<void> _until(bool Function() ready, {String? reason}) async {
  for (var attempt = 0; attempt < 600; attempt++) {
    if (ready()) return;
    await Future<void>.delayed(const Duration(milliseconds: 10));
  }
  fail(reason ?? '等待超时');
}

/// 只覆盖建 backend 这一步：所有连接/销毁/代次逻辑仍是生产代码。
class _TestSession extends LiveSessionController {
  _TestSession(
    List<SynapBackend> backends, {
    BackendMode initialMode = BackendMode.remoteHttp,
    String? localVaultDir,
    super.settings,
  }) : _queue = [...backends],
       super(
         initialNodeUrl: 'http://127.0.0.1:1',
         initialMode: initialMode,
         initialLocalVaultDir: localVaultDir,
         autoConnect: false,
       );

  final List<SynapBackend> _queue;
  final List<SynapBackend> created = [];

  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) {
    final next = _queue.removeAt(0);
    created.add(next);
    return next;
  }

  @override
  Future<void> inspectLocalVault(String directory) async {}
}

class _FakeBackend implements SynapBackend {
  _FakeBackend(this.label);

  final String label;
  Map<String, dynamic> catalogJson = const {'projections': <dynamic>[]};
  Map<String, dynamic>? statusValue;
  Object? statusFailure;
  Completer<Map<String, dynamic>>? statusGate;
  bool hasService = false;
  int closeCount = 0;

  Map<String, dynamic> get _serviceSnapshot => {
    'type': 'snapshot',
    'snapshot': 's1',
    'results': {
      'service': {
        'rows': [
          if (hasService)
            {
              'value': {
                'id': {r'$ref': 'service-id'},
              },
            },
        ],
        'next': null,
      },
    },
  };

  @override
  Future<Map<String, dynamic>> status() async {
    final failure = statusFailure;
    if (failure != null) throw failure;
    final gate = statusGate;
    if (gate != null) return gate.future;
    return statusValue ?? {'server_name': label, 'root': 'root-$label'};
  }

  @override
  Future<Map<String, dynamic>> catalog() async => catalogJson;

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async =>
      _serviceSnapshot;

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    late final StreamController<WatchFrame> controller;
    controller = StreamController<WatchFrame>(
      onListen: () => controller.add(_serviceSnapshot),
    );
    return controller.stream;
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {
    'id': id,
    'fields': {
      'base_url': 'https://example.test',
      'model': 'test-model',
      'api_key': 'test-key',
    },
  };

  @override
  Future<void> close() async {
    closeCount++;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('初始连接失败销毁半开会话，下一次连接从干净状态开始', () async {
    final failed = _FakeBackend('bad')..statusFailure = StateError('down');
    final good = _FakeBackend('good');
    final session = _TestSession([failed, good]);

    await session.connect();
    expect(session.error, contains('down'));
    expect(session.backend, isNull, reason: '失败连接不能留下半开会话');
    expect(session.status, isNull);
    expect(failed.closeCount, 1, reason: '失败的 backend 必须被关掉');

    await session.connect();
    expect(session.error, isNull);
    expect(session.serverName, 'good');
    expect(good.closeCount, 0);
    session.dispose();
  });

  test('被放弃的连接迟到的 status 不会写进新会话', () async {
    final old = _FakeBackend('old');
    final gate = Completer<Map<String, dynamic>>();
    old.statusGate = gate;
    final fresh = _FakeBackend('new');
    final session = _TestSession([old, fresh]);

    final abandoned = session.connect();
    await Future<void>.delayed(Duration.zero);
    final current = session.connect();
    await Future<void>.delayed(Duration.zero);
    await current;
    expect(session.serverName, 'new');

    gate.complete({'server_name': 'old', 'root': 'old-root'});
    await abandoned;
    expect(session.serverName, 'new', reason: '旧连接的迟到结果不能覆盖新会话');
    expect(session.status?['root'], 'root-new');
    expect(identical(session.backend, fresh), isTrue);
    expect(old.closeCount, greaterThanOrEqualTo(1));
    session.dispose();
  });

  test('模式切换失败回滚到原会话，失败 backend 不留在链路上', () async {
    final base = _FakeBackend('base');
    final bad = _FakeBackend('bad')..statusFailure = StateError('bad mode');
    final fallback = _FakeBackend('back');
    final session = _TestSession(
      [base, bad, fallback],
      initialMode: BackendMode.localFfi,
      localVaultDir: '/tmp/synap-t17-session',
    );
    await session.connect();
    expect(session.serverName, 'base');

    await expectLater(
      session.switchMode(BackendMode.remoteHttp, nodeUrl: 'http://127.0.0.1:9'),
      throwsStateError,
    );
    expect(session.mode, BackendMode.localFfi, reason: '失败后回到原模式');
    expect(session.serverName, 'back', reason: '回滚连接必须重新建立');
    expect(session.error, isNull);
    expect(bad.closeCount, 1);
    expect(
      session.workspaces.any((item) => item.location == 'http://127.0.0.1:9'),
      isFalse,
    );
    session.dispose();
  });

  test('含凭据或失败的切换不会写入工作区列表', () async {
    SharedPreferences.setMockInitialValues({});
    final settings = await UiSettings.open();
    final base = _FakeBackend('base');
    final session = _TestSession(
      [base],
      initialMode: BackendMode.localFfi,
      localVaultDir: '/tmp/synap-t17-workspace',
      settings: settings,
    );
    await session.connect();
    await expectLater(
      session.switchMode(
        BackendMode.remoteHttp,
        nodeUrl: 'http://user:secret@127.0.0.1:9',
      ),
      throwsStateError,
    );
    expect(session.mode, BackendMode.localFfi);
    expect(
      session.workspaces.any((item) => item.location.contains('secret')),
      isFalse,
    );
    session.dispose();
  });

  test('AI 初始化失败不宣称能力，切会话后不沿用旧状态', () async {
    SharedPreferences.setMockInitialValues({});
    final local = _FakeBackend('local')..hasService = true;
    final session = _TestSession(
      [local],
      initialMode: BackendMode.localFfi,
      localVaultDir: '/tmp/synap-t17-ai-unavailable',
    );
    await session.connect();

    final ai = AiController();
    ai.bind(session);
    await _until(() => ai.lastError != null, reason: 'AI 初始化失败没有被记录');
    expect(ai.supported, isFalse, reason: '运行时不等于配置，能力取自实际状态');
    expect(ai.isConfigured, isFalse);
    expect(ai.ready, isFalse);

    final remote = _FakeBackend('remote')..hasService = true;
    final other = _TestSession([remote]);
    await other.connect();
    ai.bind(other);
    await _until(() => ai.ready);
    expect(ai.supported, isFalse);
    expect(ai.isConfigured, isFalse);
    expect(ai.entries, isEmpty, reason: '旧会话的 AI 状态不能带到新会话');
    expect(ai.hasApiKey, isTrue, reason: '设置本身仍可读取');
    ai.dispose();
    session.dispose();
    other.dispose();
  });
}
