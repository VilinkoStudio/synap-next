import 'dart:async';

import 'package:flutter/foundation.dart';

import '../store/device_workspaces.dart';
import '../store/ui_settings.dart';
import '../writing/writing.dart';
import '../writing/writing_store.dart';
import 'backend_factory.dart';
import 'http_backend.dart';
import 'synap_backend.dart';
import 'sync_pool.dart';
import 'vault_maintenance.dart';
import 'workspace_controller.dart';

export '../store/device_workspaces.dart' show BackendMode, DeviceWorkspace;
export 'workspace_controller.dart'
    show WorkspaceController, WorkspaceViewport, WorkspaceOrigin;

/// Owns the connection, shared directory and primary browsing session.
class LiveSessionController extends ChangeNotifier {
  LiveSessionController({
    required this.initialNodeUrl,
    String? initialLocalVaultDir,
    BackendMode? initialMode,
    this.autoConnect = true,
    this.settings,
    bool? localBackendAvailable,
  }) : localBackendAvailable = localBackendAvailable ?? kBundledBackend,
       _nodeUrl = initialNodeUrl,
       _localVaultDir = initialLocalVaultDir ?? defaultBundledVaultDir,
       _mode =
           initialMode ??
           (kBundledBackend ? BackendMode.localFfi : BackendMode.remoteHttp) {
    if (!this.localBackendAvailable && _mode == BackendMode.localFfi) {
      _mode = BackendMode.remoteHttp;
    }
    _bootstrapWorkspaces(
      fallbackMode: _mode,
      fallbackNodeUrl: _nodeUrl,
      fallbackVaultDir: _localVaultDir,
    );
    if (autoConnect) {
      connect();
    }
  }

  final String initialNodeUrl;
  final bool autoConnect;
  final UiSettings? settings;
  final bool localBackendAvailable;

  BackendMode _mode;
  String _nodeUrl;
  String _localVaultDir;

  List<DeviceWorkspace> _workspaces = const [];
  String _selectedWorkspaceId = '';
  bool _loadedExistingTable = false;
  bool _hasSavedSelection = false;
  bool _switching = false;

  SynapBackend? _backend;
  late final WorkspaceController workspace = WorkspaceController()
    ..addListener(notifyListeners)
    ..viewport.addListener(notifyListeners);

  bool _connecting = false;
  bool _disconnected = false;
  String? _error;
  Map<String, dynamic>? _status;
  Map<String, dynamic>? _catalog;
  List<String> _projections = const [];

  /// 每个库没写完的东西。换库、断线重连都留着，回来接着写。
  final _shelves = <String, WritingShelf>{};

  /// 只用来在远端节点上认出这台设备自己的草稿，不含任何内容。
  late final String _writer = () {
    const key = 'writing.device';
    final known = settings?.text(key);
    if (known != null) return known;
    final fresh = newWritingId();
    settings?.setText(key, fresh).ignore();
    return fresh;
  }();

  /// 当前库没写完的东西。重连期间也在，换到还没连上的库时没有。
  WritingShelf? get writings =>
      _shelves[_location] ??
      (backend == null ? null : WritingShelf.of(backend!));

  Future<bool> flushWritings() async {
    final results = await Future.wait([
      for (final shelf in _shelves.values) shelf.flush(),
    ]);
    return results.every((saved) => saved);
  }

  int _catalogRequest = 0;

  int _connectGen = 0;

  BackendMode get mode => _mode;
  String get nodeUrl => _nodeUrl;

  /// 连接代次：每次 `connect()`（含切库重连）递增。异步结果与订阅回调
  /// 都按它丢弃迟到结果；backend 对象身份之外的第二个判据。
  int get generation => _connectGen;
  String get _location => _mode == BackendMode.localFfi
      ? 'local.$_localVaultDir'
      : 'remote.$_nodeUrl';
  String get localVaultDir => _localVaultDir;
  SynapBackend? get backend => _backend;
  bool get connecting => _connecting;

  List<DeviceWorkspace> get workspaces => _workspaces;

  DeviceWorkspace get currentWorkspace => _workspaceById(_selectedWorkspaceId)!;

  /// 工作区目录订阅已断开：数据还在，但推送停了。
  /// 重连由会话层 `connect()` 负责，不靠传输自动重试。
  bool get disconnected => _disconnected;
  String? get error => _error;
  Map<String, dynamic>? get status => _status;
  Map<String, dynamic>? get catalog => _catalog;
  List<String> get projections => _projections;

  String get shortRoot {
    final root = _status?['root'];
    if (root is String && root.length >= 8) return root.substring(0, 8);
    return '-';
  }

  String get serverName {
    final name = _status?['server_name'];
    if (name is String && name.isNotEmpty) return name;
    return _mode == BackendMode.localFfi ? 'synap-local' : _nodeUrl;
  }

  List<Map<String, dynamic>> get schemas {
    final list = _catalog?['schemas'];
    if (list is! List) return const [];
    return [
      for (final item in list)
        if (item is Map) item.cast<String, dynamic>(),
    ];
  }

  List<Map<String, dynamic>> get traits {
    final list = _catalog?['traits'];
    if (list is! List) return const [];
    return [
      for (final item in list)
        if (item is Map) item.cast<String, dynamic>(),
    ];
  }

  List<Map<String, dynamic>> get plugins {
    final list = _catalog?['plugins'];
    if (list is! List) return const [];
    return [
      for (final item in list)
        if (item is Map) item.cast<String, dynamic>(),
    ];
  }

  Future<void> switchMode(
    BackendMode next, {
    String? nodeUrl,
    String? localVaultDir,
    String? workspaceName,
  }) async {
    if (_connecting || _switching) throw StateError('正在连接，请稍后再试');
    if (next == BackendMode.localFfi && !localBackendAvailable) {
      throw StateError('此环境无法打开本地库');
    }
    final location = normalizeWorkspaceLocation(
      next,
      next == BackendMode.localFfi
          ? localVaultDir ?? _localVaultDir
          : nodeUrl ?? _nodeUrl,
    );
    if (location == null) {
      throw StateError(
        next == BackendMode.localFfi ? '请填写本地库目录' : '请填写不含凭据的 HTTP 节点地址',
      );
    }
    final previous = (mode: _mode, url: _nodeUrl, directory: _localVaultDir);
    _switching = true;
    try {
      if (next == BackendMode.localFfi && _isRegistered(next, location)) {
        final generation = _connectGen;
        await _inspectRegisteredLocal(location);
        if (generation != _connectGen) return;
      }
      final active = _shelves[_location];
      if (active != null && !await active.flush()) {
        throw StateError('还有未保存的草稿，请先保存或放弃后再切换工作区');
      }
      _mode = next;
      if (next == BackendMode.localFfi) {
        _localVaultDir = location;
      } else {
        _nodeUrl = location;
      }
      await _connect(workspaceName: workspaceName, inspected: true);
      final failure = _error;
      if (failure == null) return;
      _mode = previous.mode;
      _nodeUrl = previous.url;
      _localVaultDir = previous.directory;
      await _connect();
      throw StateError(
        _error == null
            ? '切换失败，已返回原连接。$failure'
            : '切换失败。$failure\n原连接重试也失败了。$_error',
      );
    } finally {
      _switching = false;
    }
  }

  Future<void> switchWorkspace(DeviceWorkspace entry) async {
    final current = _workspaceById(entry.id);
    if (current == null) {
      throw StateError('工作区不存在或已移除');
    }
    if (current.mode == BackendMode.localFfi) {
      await switchMode(BackendMode.localFfi, localVaultDir: current.location);
      return;
    }
    await switchMode(BackendMode.remoteHttp, nodeUrl: current.location);
  }

  Future<void> renameWorkspace(DeviceWorkspace entry, String name) async {
    final current = _workspaceById(entry.id);
    if (current == null) {
      throw StateError('工作区不存在或已移除');
    }
    final trimmed = name.trim();
    if (trimmed.isEmpty) throw StateError('请填写工作区名称');
    if (current.name == trimmed) return;
    await _saveWorkspaces([
      for (final item in _workspaces)
        item.id == current.id ? current.copyWith(name: trimmed) : item,
    ], _selectedWorkspaceId);
    notifyListeners();
  }

  Future<void> removeWorkspace(DeviceWorkspace entry) async {
    final current = _workspaceById(entry.id);
    if (current == null) {
      throw StateError('工作区不存在或已移除');
    }
    if (current.id == currentWorkspace.id) {
      throw StateError('不能移除当前工作区');
    }
    await _saveWorkspaces([
      for (final item in _workspaces)
        if (item.id != current.id) item,
    ], _selectedWorkspaceId);
    notifyListeners();
  }

  Future<void> connect() async {
    if (!_switching) await _connect();
  }

  Future<void> _connect({String? workspaceName, bool inspected = false}) async {
    final gen = ++_connectGen;
    _connecting = true;
    _error = null;
    _disconnected = false;
    notifyListeners();

    await _teardownBackend();
    if (gen != _connectGen) return;

    try {
      if (!inspected && _mode == BackendMode.localFfi && _loadedExistingTable) {
        await inspectLocalVault(_localVaultDir);
        if (gen != _connectGen) return;
      }
      final backend = createBackend(_nodeUrl, _localVaultDir);
      _backend = backend;
      final status = await backend.status();
      final catalog = await backend.catalog();
      if (gen != _connectGen) {
        await backend.close();
        return;
      }

      final projs = <String>[
        for (final p in (catalog['projections'] as List? ?? const []))
          if (p is Map && p['name'] is String) p['name'] as String,
      ]..sort();

      _status = status;
      _catalog = catalog;
      _projections = projs;
      final local = _mode == BackendMode.localFfi;
      final shelf = _shelves[_location] ??= WritingShelf();
      unawaited(
        shelf.connect(
          backend,
          owner: local ? 'local' : _writer,
          home: local ? WritingHome.device : WritingHome.node,
        ),
      );
      shelf.catalog = catalog;
      final key = 'activeView.$_location';
      void failed(Object error) {
        if (gen != _connectGen) return;
        _disconnected = true;
        _error = '$error';
        notifyListeners();
      }

      await workspace.bind(
        backend,
        projs,
        protectedPages: (catalog['protected_pages'] as List?)?.cast<String>(),
        initialPage: settings?.text(key),
        remember: (id) => settings?.setText(key, id),
        onDirectoryChanged: () =>
            unawaited(refreshCatalog().catchError(failed)),
        onError: failed,
      );
      if (gen != _connectGen) return;
      await _registerCurrentWorkspace(workspaceName);
      if (gen != _connectGen) return;
      _loadedExistingTable = true;
      _connecting = false;
      _keepJoinedCopies(backend);
      notifyListeners();
    } catch (e) {
      if (gen != _connectGen) return;
      // 连接失败与切库走同一条销毁路径：取消订阅、关掉半开的 backend，
      // 不留一个“看起来还在、实际没有会话”的对象。
      await _teardownBackend();
      if (gen != _connectGen) return;
      _connecting = false;
      _error = '$e';
      _status = null;
      _catalog = null;
      _projections = const [];
      notifyListeners();
    }
  }

  /// 建一个 backend。生产只有远端 HTTP 与本地 FFI 两种；测试用子类覆盖
  /// 它来固定异步次序（流逝/迟到的 Future），不引入第二套连接逻辑。
  @protected
  SynapBackend createBackend(String nodeUrl, String vaultDir) =>
      (_mode == BackendMode.remoteHttp || !localBackendAvailable)
      ? HttpBackend(baseUrl: nodeUrl)
      : createDefaultBackend(nodeUrl, dataDir: vaultDir);

  /// 重开已登记本地库前检查目录，避免缺目录被当成新库建出来。
  /// 测试替身可覆盖，避免打到真实维护接口。
  @protected
  Future<void> inspectLocalVault(String directory) =>
      maintainVault(directory, 'inspect');

  Future<void> refreshCatalog() async {
    final backend = _backend;
    if (backend == null) return;
    final request = ++_catalogRequest;
    final catalog = await backend.catalog();
    if (!identical(backend, _backend) || request != _catalogRequest) return;
    _catalog = catalog;
    _shelves[_location]?.catalog = catalog;
    _projections = [
      for (final p in catalog['projections'] as List? ?? [])
        if (p is Map && p['name'] is String) p['name'] as String,
    ]..sort();
    notifyListeners();
  }

  Future<void> _teardownBackend() async {
    final prev = _backend;
    _backend = null;
    _disconnected = false;
    _projections = const [];
    _catalog = null;
    _status = null;
    await workspace.unbind();
    if (prev != null) {
      await WritingShelf.release(prev);
      try {
        await prev.close();
      } catch (_) {}
    }
  }

  void _bootstrapWorkspaces({
    required BackendMode fallbackMode,
    required String fallbackNodeUrl,
    required String fallbackVaultDir,
  }) {
    final snapshot = bootstrapDeviceWorkspaces(
      settings: settings,
      localAvailable: localBackendAvailable,
      defaultNodeUrl: initialNodeUrl,
      defaultVaultDir: defaultBundledVaultDir,
      fallbackMode: fallbackMode,
      fallbackNodeUrl: fallbackNodeUrl,
      fallbackVaultDir: fallbackVaultDir,
    );
    _workspaces = snapshot.items;
    _selectedWorkspaceId = snapshot.selectedId;
    _loadedExistingTable = snapshot.loadedExistingTable;
    _applyWorkspace(snapshot.selected);
  }

  void _applyWorkspace(DeviceWorkspace entry) {
    _mode = entry.mode;
    if (entry.mode == BackendMode.localFfi) {
      _localVaultDir = entry.location;
    } else {
      _nodeUrl = entry.location;
    }
    if (!localBackendAvailable && _mode == BackendMode.localFfi) {
      _mode = BackendMode.remoteHttp;
    }
  }

  bool _isRegistered(BackendMode mode, String location) {
    final id = workspaceId(mode, location);
    return _workspaces.any((item) => item.id == id);
  }

  DeviceWorkspace? _workspaceById(String id) {
    for (final item in _workspaces) {
      if (item.id == id) return item;
    }
    return null;
  }

  Future<void> _inspectRegisteredLocal(String directory) async {
    try {
      await inspectLocalVault(directory);
    } catch (e) {
      throw StateError('无法打开已登记的本地库。$e');
    }
  }

  Future<void> _registerCurrentWorkspace(String? workspaceName) async {
    final location = _mode == BackendMode.localFfi ? _localVaultDir : _nodeUrl;
    final existing = _workspaceById(workspaceId(_mode, location));
    final created = makeWorkspace(
      mode: _mode,
      location: location,
      name: workspaceName ?? existing?.name,
    )!;
    if (_hasSavedSelection &&
        created == _workspaces.first &&
        created.id == _selectedWorkspaceId) {
      return;
    }
    await _saveWorkspaces([
      created,
      for (final item in _workspaces)
        if (item.id != created.id) item,
    ], created.id);
  }

  /// 从别的设备加入得到的副本，一装好就登记成工作区。内核只在这次运行里记得
  /// 它放在哪；人可能选了以后再打开，也可能早就离开了设置页。
  void _keepJoinedCopies(SynapBackend backend) {
    if (backend is! SyncPoolHost) return;
    final SyncPool pool;
    try {
      pool = (backend as SyncPoolHost).syncPool;
    } on StateError {
      return;
    }
    pool.addListener(() {
      final pairing = pool.snapshot.pairing;
      final directory = pairing?.directory;
      if (pairing == null ||
          pairing.outgoing ||
          pairing.step != PairingStep.complete ||
          directory == null ||
          !identical(backend, _backend)) {
        return;
      }
      final copy = makeWorkspace(
        mode: BackendMode.localFfi,
        location: directory,
        name: pairing.peerName.isEmpty ? null : '${pairing.peerName} 的资料库',
      );
      if (copy == null || _workspaceById(copy.id) != null) return;
      unawaited(
        _saveWorkspaces([
          ..._workspaces,
          copy,
        ], _selectedWorkspaceId).then((_) => notifyListeners()),
      );
    });
  }

  Future<void> _saveWorkspaces(
    List<DeviceWorkspace> next,
    String selectedId,
  ) async {
    final prefs = settings;
    if (prefs != null) {
      await saveDeviceWorkspaces(prefs, next, selectedId);
      if (!_hasSavedSelection) await clearLegacyConnectionKeys(prefs);
    }
    _hasSavedSelection = true;
    _workspaces = List.unmodifiable(next);
    _selectedWorkspaceId = selectedId;
  }

  @override
  void dispose() {
    _connectGen++;
    workspace.dispose();
    final backend = _backend;
    _backend = null;
    if (backend != null) {
      WritingShelf.release(backend).whenComplete(backend.close).ignore();
    }
    super.dispose();
  }
}
