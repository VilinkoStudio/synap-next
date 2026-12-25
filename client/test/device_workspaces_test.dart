import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/store/ui_settings.dart';

class _FakeBackend implements SynapBackend {
  _FakeBackend(this.label);

  final String label;
  int closeCount = 0;

  @override
  Future<Map<String, dynamic>> status() async => {
    'server_name': label,
    'root': 'root-$label',
  };

  @override
  Future<Map<String, dynamic>> catalog() async => {'projections': <dynamic>[]};

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'type': 'snapshot',
    'results': <String, dynamic>{},
  };

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    late final StreamController<WatchFrame> controller;
    controller = StreamController<WatchFrame>(
      onListen: () =>
          controller.add({'type': 'snapshot', 'results': <String, dynamic>{}}),
    );
    return controller.stream;
  }

  @override
  Future<void> close() async {
    closeCount++;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _WorkspaceSession extends LiveSessionController {
  _WorkspaceSession({
    required this.backends,
    required UiSettings settings,
    required String vaultDir,
    BackendMode initialMode = BackendMode.localFfi,
    String nodeUrl = 'http://127.0.0.1:8790',
    bool localBackendAvailable = true,
    this.failLocations = const {},
  }) : super(
         initialNodeUrl: nodeUrl,
         initialMode: initialMode,
         initialLocalVaultDir: vaultDir,
         settings: settings,
         localBackendAvailable: localBackendAvailable,
         autoConnect: false,
       );

  final Map<String, SynapBackend> backends;
  final Set<String> failLocations;

  @override
  SynapBackend createBackend(String nodeUrl, String vaultDir) {
    final key = mode == BackendMode.localFfi ? vaultDir : nodeUrl;
    if (failLocations.contains(key)) {
      return _FailBackend();
    }
    return backends[key] ?? _FakeBackend(key);
  }

  @override
  Future<void> inspectLocalVault(String directory) async {
    if (!Directory(directory).existsSync()) {
      throw StateError('库目录不存在');
    }
  }
}

class _FailBackend extends _FakeBackend {
  _FailBackend() : super('fail');

  @override
  Future<Map<String, dynamic>> status() async => throw StateError('down');
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('迁移后会先验证已登记的本地库，路径丢失时不重建空库', () async {
    final root = await Directory.systemTemp.createTemp('synap-lost-workspace-');
    addTearDown(() => root.delete(recursive: true));
    final missing = '${root.path}/missing';
    SharedPreferences.setMockInitialValues({
      'ui.connection': ['localFfi', '', missing],
    });
    final session = _WorkspaceSession(
      backends: {},
      settings: await UiSettings.open(),
      vaultDir: root.path,
    );
    addTearDown(session.dispose);
    await session.connect();
    expect(session.error, contains('库目录不存在'));
    expect(session.backend, isNull);
    expect(Directory(missing).existsSync(), isFalse);
  });

  test('迁移旧连接三元组与最近库，并丢掉未使用的默认节点', () async {
    final vault = await Directory.systemTemp.createTemp(
      'synap-migrate-workspace-',
    );
    addTearDown(() => vault.delete(recursive: true));
    SharedPreferences.setMockInitialValues({
      'ui.connection': ['localFfi', 'http://127.0.0.1:8790', vault.path],
      'ui.recentVaults': [vault.path, '/tmp/vault-a'],
    });
    final settings = await UiSettings.open();
    final session = _WorkspaceSession(
      backends: {
        vault.path: _FakeBackend('b'),
        '/tmp/vault-a': _FakeBackend('a'),
      },
      settings: settings,
      vaultDir: vault.path,
    );
    addTearDown(session.dispose);

    expect(session.currentWorkspace.location, vault.path);
    expect(
      session.workspaces.map((item) => item.location),
      containsAll(['/tmp/vault-a', vault.path]),
    );
    expect(
      session.workspaces.any(
        (item) => item.location == 'http://127.0.0.1:8790',
      ),
      isFalse,
    );

    await session.connect();
    expect(settings.preferences.getStringList('ui.connection'), isNull);
    expect(settings.preferences.getStringList('ui.recentVaults'), isNull);
    expect(settings.text('workspaces.v1'), isNotNull);
  });

  test('新装保留缺省入口，切换后仍能切回默认库', () async {
    SharedPreferences.setMockInitialValues({});
    final settings = await UiSettings.open();
    final first = await Directory.systemTemp.createTemp('synap-ws-default-');
    final second = await Directory.systemTemp.createTemp('synap-ws-next-');
    addTearDown(() async {
      await first.delete(recursive: true);
      await second.delete(recursive: true);
    });
    final session = _WorkspaceSession(
      backends: {
        first.path: _FakeBackend('default'),
        second.path: _FakeBackend('next'),
      },
      settings: settings,
      vaultDir: first.path,
    );
    addTearDown(session.dispose);

    await session.connect();
    expect(session.workspaces, isNotEmpty);
    expect(
      session.workspaces.any((item) => item.location == first.path),
      isTrue,
    );

    await session.switchMode(
      BackendMode.localFfi,
      localVaultDir: second.path,
      workspaceName: '第二库',
    );
    expect(session.currentWorkspace.name, '第二库');
    expect(
      session.workspaces.any((item) => item.location == first.path),
      isTrue,
    );

    final original = session.workspaces.firstWhere(
      (item) => item.location == first.path,
    );
    await session.switchWorkspace(original);
    expect(session.localVaultDir, first.path);
    expect(session.serverName, 'default');
  });

  test('重启后恢复选中工作区，切库不串数据源', () async {
    SharedPreferences.setMockInitialValues({});
    final settings = await UiSettings.open();
    final first = await Directory.systemTemp.createTemp('synap-ws-one-');
    final second = await Directory.systemTemp.createTemp('synap-ws-two-');
    addTearDown(() async {
      await first.delete(recursive: true);
      await second.delete(recursive: true);
    });
    final session = _WorkspaceSession(
      backends: {
        first.path: _FakeBackend('one'),
        second.path: _FakeBackend('two'),
      },
      settings: settings,
      vaultDir: first.path,
    );
    await session.connect();
    await session.switchMode(BackendMode.localFfi, localVaultDir: second.path);
    expect(session.serverName, 'two');
    session.dispose();

    final restoredSettings = await UiSettings.open();
    final restored = _WorkspaceSession(
      backends: {
        first.path: _FakeBackend('one'),
        second.path: _FakeBackend('two'),
      },
      settings: restoredSettings,
      vaultDir: first.path,
    );
    addTearDown(restored.dispose);
    expect(restored.currentWorkspace.location, second.path);
    await restored.connect();
    expect(restored.serverName, 'two');
    expect(restored.localVaultDir, second.path);

    final firstEntry = restored.workspaces.firstWhere(
      (item) => item.location == first.path,
    );
    await restored.switchWorkspace(firstEntry);
    expect(restored.serverName, 'one');
    expect(restored.localVaultDir, first.path);
  });

  test('失败切换回原连接，且不登记失败节点', () async {
    SharedPreferences.setMockInitialValues({});
    final settings = await UiSettings.open();
    final vault = await Directory.systemTemp.createTemp('synap-ws-fail-');
    addTearDown(() => vault.delete(recursive: true));
    final session = _WorkspaceSession(
      backends: {vault.path: _FakeBackend('keep')},
      settings: settings,
      vaultDir: vault.path,
      failLocations: {'http://127.0.0.1:9'},
    );
    addTearDown(session.dispose);
    await session.connect();

    await expectLater(
      session.switchMode(BackendMode.remoteHttp, nodeUrl: 'http://127.0.0.1:9'),
      throwsStateError,
    );
    expect(session.mode, BackendMode.localFfi);
    expect(session.localVaultDir, vault.path);
    expect(session.serverName, 'keep');
    expect(session.error, isNull);
    expect(
      session.workspaces.any((item) => item.location == 'http://127.0.0.1:9'),
      isFalse,
    );
  });

  test('重命名与移除非当前项保留库目录', () async {
    SharedPreferences.setMockInitialValues({});
    final settings = await UiSettings.open();
    final first = await Directory.systemTemp.createTemp('synap-ws-keep-a-');
    final second = await Directory.systemTemp.createTemp('synap-ws-keep-b-');
    addTearDown(() async {
      if (first.existsSync()) await first.delete(recursive: true);
      if (second.existsSync()) await second.delete(recursive: true);
    });
    final session = _WorkspaceSession(
      backends: {first.path: _FakeBackend('a'), second.path: _FakeBackend('b')},
      settings: settings,
      vaultDir: first.path,
    );
    addTearDown(session.dispose);
    await session.connect();
    await session.switchMode(BackendMode.localFfi, localVaultDir: second.path);

    final firstEntry = session.workspaces.firstWhere(
      (item) => item.location == first.path,
    );
    await session.renameWorkspace(firstEntry, '旧库');
    expect(
      session.workspaces.firstWhere((item) => item.id == firstEntry.id).name,
      '旧库',
    );
    await session.removeWorkspace(
      session.workspaces.firstWhere((item) => item.id == firstEntry.id),
    );
    expect(first.existsSync(), isTrue);
    expect(session.workspaces.any((item) => item.id == firstEntry.id), isFalse);
    await expectLater(session.switchWorkspace(firstEntry), throwsStateError);
    await expectLater(
      session.removeWorkspace(session.currentWorkspace),
      throwsStateError,
    );
    await session.renameWorkspace(session.currentWorkspace, '当前库');
    expect(session.currentWorkspace.name, '当前库');
    final reopened = _WorkspaceSession(
      backends: {},
      settings: await UiSettings.open(),
      vaultDir: first.path,
    );
    addTearDown(reopened.dispose);
    await reopened.connect();
    expect(reopened.currentWorkspace.name, '当前库');
    expect(reopened.workspaces.map((item) => item.location), [second.path]);
    expect(first.existsSync(), isTrue);
  });

  test('本地后端不可用时不选中本地库', () async {
    SharedPreferences.setMockInitialValues({
      'ui.connection': ['localFfi', 'https://node.example', '/tmp/vault-web'],
      'ui.recentVaults': ['/tmp/vault-web'],
    });
    final settings = await UiSettings.open();
    final session = _WorkspaceSession(
      backends: {'https://node.example': _FakeBackend('remote')},
      settings: settings,
      vaultDir: '/tmp/vault-web',
      initialMode: BackendMode.remoteHttp,
      nodeUrl: 'https://node.example',
      localBackendAvailable: false,
    );
    addTearDown(session.dispose);
    expect(session.mode, BackendMode.remoteHttp);
    expect(session.currentWorkspace.mode, BackendMode.remoteHttp);
    await session.connect();
    expect(session.serverName, 'remote');
    final restored = _WorkspaceSession(
      backends: {},
      settings: await UiSettings.open(),
      vaultDir: '/tmp/other',
    );
    addTearDown(restored.dispose);
    expect(
      restored.workspaces.map((item) => item.location),
      contains('/tmp/vault-web'),
    );
    expect(restored.currentWorkspace.location, 'https://node.example');
  });
}
