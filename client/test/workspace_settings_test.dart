import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/settings_panes/connection_pane.dart';
import 'package:synap_client/shell/vault_library_pane.dart';

class _WorkspaceSession extends LiveSessionController {
  _WorkspaceSession({
    required List<DeviceWorkspace> workspaces,
    required DeviceWorkspace current,
    super.initialMode = BackendMode.remoteHttp,
  }) : _workspaces = [...workspaces],
       _current = current,
       super(
         initialNodeUrl: current.mode == BackendMode.remoteHttp
             ? current.location
             : 'http://127.0.0.1:8790',
         initialLocalVaultDir: current.mode == BackendMode.localFfi
             ? current.location
             : '/tmp/synap-workspace-test',
         autoConnect: false,
       );

  final List<DeviceWorkspace> _workspaces;
  DeviceWorkspace _current;
  final switched = <String>[];
  final renamed = <({String id, String name})>[];
  final removed = <String>[];
  final added =
      <({BackendMode mode, String? url, String? dir, String? name})>[];
  Completer<void>? gate;
  Object? failNext;
  int switchModeCalls = 0;

  @override
  List<DeviceWorkspace> get workspaces => List.unmodifiable(_workspaces);

  @override
  DeviceWorkspace get currentWorkspace => _current;

  Future<void> _maybeFail() async {
    final pending = gate;
    if (pending != null) await pending.future;
    final failure = failNext;
    if (failure != null) {
      failNext = null;
      throw failure;
    }
  }

  @override
  Future<void> switchWorkspace(DeviceWorkspace entry) async {
    switched.add(entry.id);
    await _maybeFail();
    _current = _workspaces.firstWhere((item) => item.id == entry.id);
    notifyListeners();
  }

  @override
  Future<void> renameWorkspace(DeviceWorkspace entry, String name) async {
    renamed.add((id: entry.id, name: name));
    await _maybeFail();
    final index = _workspaces.indexWhere((item) => item.id == entry.id);
    final old = _workspaces[index];
    final next = DeviceWorkspace(
      id: old.id,
      name: name,
      mode: old.mode,
      location: old.location,
    );
    _workspaces[index] = next;
    if (_current.id == entry.id) _current = next;
    notifyListeners();
  }

  @override
  Future<void> removeWorkspace(DeviceWorkspace entry) async {
    if (entry.id == _current.id) {
      throw StateError('不能移除当前工作区');
    }
    removed.add(entry.id);
    await _maybeFail();
    _workspaces.removeWhere((item) => item.id == entry.id);
    notifyListeners();
  }

  @override
  Future<void> switchMode(
    BackendMode next, {
    String? nodeUrl,
    String? localVaultDir,
    String? workspaceName,
  }) async {
    switchModeCalls++;
    added.add((
      mode: next,
      url: nodeUrl,
      dir: localVaultDir,
      name: workspaceName,
    ));
    await _maybeFail();
    final location = next == BackendMode.remoteHttp ? nodeUrl : localVaultDir;
    final entry = DeviceWorkspace(
      id: 'added-${_workspaces.length + 1}',
      name: (workspaceName == null || workspaceName.trim().isEmpty)
          ? location ?? next.name
          : workspaceName.trim(),
      mode: next,
      location: location ?? '',
    );
    _workspaces.removeWhere(
      (item) => item.mode == entry.mode && item.location == entry.location,
    );
    _workspaces.add(entry);
    _current = entry;
    notifyListeners();
  }
}

Widget _host(Widget child, {double width = 720}) {
  return MaterialApp(
    theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
    home: Scaffold(
      body: SingleChildScrollView(
        child: SizedBox(width: width, child: child),
      ),
    ),
  );
}

const _office = DeviceWorkspace(
  id: 'remote-office',
  name: '办公室节点',
  mode: BackendMode.remoteHttp,
  location: 'http://10.0.0.8:8790',
);

const _home = DeviceWorkspace(
  id: 'remote-home',
  name: '家里节点',
  mode: BackendMode.remoteHttp,
  location: 'http://127.0.0.1:8790',
);

const _local = DeviceWorkspace(
  id: 'local-notes',
  name: '笔记库',
  mode: BackendMode.localFfi,
  location: '/tmp/synap-notes',
);

void main() {
  testWidgets(
    'lists local and remote workspaces and highlights the current one',
    (tester) async {
      final session = _WorkspaceSession(
        workspaces: const [_local, _home],
        current: _local,
        initialMode: BackendMode.localFfi,
      );
      addTearDown(session.dispose);
      await tester.pumpWidget(
        _host(ConnectionPane(session: session, bundledBackendAvailable: true)),
      );
      expect(find.text('笔记库'), findsOneWidget);
      expect(find.text('家里节点'), findsOneWidget);
      expect(find.text('/tmp/synap-notes'), findsOneWidget);
      expect(find.text('http://127.0.0.1:8790'), findsOneWidget);
      expect(find.text('本地'), findsOneWidget);
      expect(find.text('远端'), findsOneWidget);
      expect(find.text('当前'), findsOneWidget);
      expect(find.text('创建工作区'), findsOneWidget);
      expect(find.text('打开已有库'), findsOneWidget);
      expect(find.text('添加远端节点'), findsOneWidget);
    },
  );

  testWidgets(
    'adds a remote workspace, switches, and removes a non-current item',
    (tester) async {
      final session = _WorkspaceSession(
        workspaces: const [_home, _office],
        current: _home,
      );
      addTearDown(session.dispose);
      await tester.pumpWidget(
        _host(ConnectionPane(session: session, bundledBackendAvailable: true)),
      );

      await tester.tap(find.byKey(const ValueKey('workspace-add-remote')));
      await tester.pump();
      await tester.enterText(
        find.byKey(const ValueKey('workspace-remote-name')),
        '实验室',
      );
      await tester.enterText(
        find.byKey(const ValueKey('workspace-remote-url')),
        'http://192.168.1.20:8790',
      );
      await tester.tap(find.byKey(const ValueKey('workspace-remote-submit')));
      await tester.pump();
      await tester.pump();
      expect(session.added, hasLength(1));
      expect(session.added.single.url, 'http://192.168.1.20:8790');
      expect(session.added.single.name, '实验室');
      expect(find.text('实验室'), findsOneWidget);
      expect(find.text('已添加并连接到 实验室'), findsOneWidget);

      await tester.tap(
        find.byKey(const ValueKey('workspace-item-remote-home')),
      );
      await tester.pump();
      await tester.pump();
      expect(session.switched, ['remote-home']);
      expect(session.currentWorkspace.id, 'remote-home');

      await tester.tap(
        find.byKey(const ValueKey('workspace-menu-remote-office')),
      );
      await tester.pumpAndSettle();
      expect(find.text('移除'), findsOneWidget);
      await tester.tap(find.text('移除'));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('workspace-remove-confirm')));
      await tester.pump();
      await tester.pump();
      expect(session.removed, ['remote-office']);
      expect(find.text('办公室节点'), findsNothing);
      expect(find.text('家里节点'), findsOneWidget);
    },
  );

  testWidgets('rejects invalid remote urls and duplicate submits', (
    tester,
  ) async {
    final session = _WorkspaceSession(workspaces: const [_home], current: _home)
      ..gate = Completer<void>();
    addTearDown(session.dispose);
    await tester.pumpWidget(
      _host(ConnectionPane(session: session, bundledBackendAvailable: false)),
    );

    await tester.tap(find.byKey(const ValueKey('workspace-add-remote')));
    await tester.pump();
    await tester.enterText(
      find.byKey(const ValueKey('workspace-remote-name')),
      '坏地址',
    );
    await tester.enterText(
      find.byKey(const ValueKey('workspace-remote-url')),
      'http://user:secret@127.0.0.1:8790',
    );
    await tester.tap(find.byKey(const ValueKey('workspace-remote-submit')));
    await tester.pump();
    expect(session.switchModeCalls, 0);
    expect(find.textContaining('不要包含用户名或密码'), findsOneWidget);

    await tester.enterText(
      find.byKey(const ValueKey('workspace-remote-url')),
      'ftp://127.0.0.1:8790',
    );
    await tester.tap(find.byKey(const ValueKey('workspace-remote-submit')));
    await tester.pump();
    expect(session.switchModeCalls, 0);
    expect(find.textContaining('只支持 http 或 https'), findsOneWidget);

    await tester.enterText(
      find.byKey(const ValueKey('workspace-remote-url')),
      'http://127.0.0.1:9000',
    );
    await tester.tap(find.byKey(const ValueKey('workspace-remote-submit')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('workspace-remote-submit')));
    await tester.pump();
    expect(session.switchModeCalls, 1);
    session.gate!.complete();
    await tester.pump();
    await tester.pump();
    expect(find.text('已添加并连接到 坏地址'), findsOneWidget);
  });

  testWidgets('current workspace can be renamed but not removed', (
    tester,
  ) async {
    final session = _WorkspaceSession(
      workspaces: const [_home, _office],
      current: _home,
    );
    addTearDown(session.dispose);
    await tester.pumpWidget(
      _host(ConnectionPane(session: session, bundledBackendAvailable: false)),
    );

    await tester.tap(find.byKey(const ValueKey('workspace-menu-remote-home')));
    await tester.pumpAndSettle();
    expect(find.text('改名'), findsOneWidget);
    expect(find.text('重新连接'), findsOneWidget);
    expect(find.text('移除'), findsNothing);
    await tester.tap(find.text('改名'));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const ValueKey('workspace-rename-field')),
      '客厅节点',
    );
    await tester.tap(find.byKey(const ValueKey('workspace-rename-save')));
    await tester.pumpAndSettle();
    expect(session.renamed, [(id: 'remote-home', name: '客厅节点')]);
    expect(find.text('客厅节点'), findsOneWidget);
  });

  testWidgets('shows switch failures without changing the current workspace', (
    tester,
  ) async {
    final session = _WorkspaceSession(
      workspaces: const [_home, _office],
      current: _home,
    )..failNext = StateError('切换失败，已返回原连接。节点不可用');
    addTearDown(session.dispose);
    await tester.pumpWidget(
      _host(ConnectionPane(session: session, bundledBackendAvailable: false)),
    );
    await tester.tap(
      find.byKey(const ValueKey('workspace-item-remote-office')),
    );
    await tester.pump();
    await tester.pump();
    expect(session.currentWorkspace.id, 'remote-home');
    expect(find.textContaining('节点不可用'), findsOneWidget);
  });

  testWidgets('remote-only pane hides local library actions', (tester) async {
    final session = _WorkspaceSession(
      workspaces: const [_local, _home],
      current: _home,
    );
    addTearDown(session.dispose);
    await tester.pumpWidget(
      _host(
        ConnectionPane(
          session: session,
          bundledBackendAvailable: false,
          bundledInitError: 'ffi missing',
        ),
      ),
    );
    expect(find.text('家里节点'), findsOneWidget);
    expect(find.text('笔记库'), findsNothing);
    expect(find.text('创建工作区'), findsNothing);
    expect(find.text('打开已有库'), findsNothing);
    expect(find.text('添加远端节点'), findsOneWidget);
    expect(find.byKey(const ValueKey('vault-join-pool')), findsNothing);
    expect(find.textContaining('本地 FFI 初始化提示'), findsOneWidget);
    expect(find.byType(VaultLibraryPane), findsNothing);
  });

  testWidgets('workspace settings fit a narrow panel', (tester) async {
    final session = _WorkspaceSession(
      workspaces: const [_local, _home, _office],
      current: _local,
      initialMode: BackendMode.localFfi,
    );
    addTearDown(session.dispose);
    await tester.pumpWidget(
      _host(
        ConnectionPane(session: session, bundledBackendAvailable: true),
        width: 320,
      ),
    );
    expect(tester.takeException(), isNull);
    expect(find.text('笔记库'), findsOneWidget);
    expect(find.text('添加远端节点'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('workspace-add-remote')));
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(find.byKey(const ValueKey('workspace-remote-url')), findsOneWidget);
  });
}
