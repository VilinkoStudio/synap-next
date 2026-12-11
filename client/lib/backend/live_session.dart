import 'dart:async';

import 'package:flutter/foundation.dart';

import '../store/range_store.dart';
import '../store/ui_settings.dart';
import 'backend_factory.dart';
import 'http_backend.dart';
import 'synap_backend.dart';
import 'workspace_pages.dart';

/// 客户端当前数据源模式：
/// - `localFfi`：原生端内置 Rust 内核（`synap-bridge`）；
/// - `remoteHttp`：远端 `synap-node`（Web 端默认；原生端可随时切换）；
/// - `demo`：离线内存演示模式（供无节点/UI 布局测试使用）。
enum BackendMode { localFfi, remoteHttp, demo }

/// 真实后端会话控制器：用同一套 `SynapBackend` + `RangeStore` 驱动无插件默认宿主视图。
class LiveSessionController extends ChangeNotifier {
  LiveSessionController({
    required this.initialNodeUrl,
    String? initialLocalVaultDir,
    BackendMode? initialMode,
    this.autoConnect = true,
    this.settings,
  }) : _nodeUrl = initialNodeUrl,
       _localVaultDir = initialLocalVaultDir ?? defaultBundledVaultDir,
       _mode =
           initialMode ??
           (kBundledBackend ? BackendMode.localFfi : BackendMode.remoteHttp) {
    _projectionLens.addListener(notifyListeners);
    if (autoConnect && _mode != BackendMode.demo) {
      connect();
    }
  }

  final String initialNodeUrl;
  final bool autoConnect;
  final UiSettings? settings;

  BackendMode _mode;
  String _nodeUrl;
  String _localVaultDir;

  SynapBackend? _backend;
  RangeStore? _store;

  bool _connecting = false;
  String? _error;
  Map<String, dynamic>? _status;
  Map<String, dynamic>? _catalog;
  List<String> _projections = const [];

  StreamSubscription<List<WorkspacePage>>? _directory;
  List<WorkspacePage> _registered = const [];
  int _catalogRequest = 0;

  List<WorkspacePage> get pages => projections.contains(workspacePages)
      ? _registered
      : [
          for (final entry in builtinPageTitles.entries)
            if (projections.contains(entry.key))
              (
                id: entry.key,
                title: entry.value,
                projection: entry.key,
                viewId: null,
              ),
        ];
  WorkspacePage? pageById(String? id) =>
      pages.where((p) => p.id == id).firstOrNull;

  /// Page identity is independent of the projection it queries.
  String? _activeView;

  /// 投影列表视角：`row`（紧凑行）| `card`（卡片瀑布流）
  final _projectionLens = SavedViewChoice();

  /// 实体详情面包屑栈（点击任意 `$ref` 推进到 `Density.page`）。
  final List<String> _entityStack = [];

  int _connectGen = 0;

  BackendMode get mode => _mode;
  bool get isLive => _mode != BackendMode.demo;
  String get nodeUrl => _nodeUrl;
  String get _viewPreferenceKey => _mode == BackendMode.localFfi
      ? 'activeView.local.$_localVaultDir'
      : 'activeView.remote.$_nodeUrl';
  String get localVaultDir => _localVaultDir;
  SynapBackend? get backend => _backend;
  RangeStore? get store => _store;
  bool get connecting => _connecting;
  String? get error => _error;
  Map<String, dynamic>? get status => _status;
  Map<String, dynamic>? get catalog => _catalog;
  List<String> get projections => _projections;
  String? get activeView => _activeView;
  String get projectionLens => _projectionLens.value ?? 'row';
  List<String> get entityStack => List.unmodifiable(_entityStack);
  String? get currentEntityId =>
      _entityStack.isEmpty ? null : _entityStack.last;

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
  }) async {
    if (next == BackendMode.localFfi && !kBundledBackend) {
      next = BackendMode.remoteHttp;
    }
    final url = nodeUrl?.trim() ?? '';
    final dir = localVaultDir?.trim() ?? '';
    final nextUrl = url.isEmpty ? _nodeUrl : url;
    final nextDir = dir.isEmpty ? _localVaultDir : dir;
    if (_connecting) throw StateError('正在连接，请稍后再试');
    final previous = (mode: _mode, url: _nodeUrl, directory: _localVaultDir);
    _entityStack.clear();
    _mode = next;
    _nodeUrl = nextUrl;
    _localVaultDir = nextDir;
    if (_mode == BackendMode.demo) {
      _connectGen++;
      await _teardownBackend();
      _connecting = false;
      _error = null;
      _status = null;
      _catalog = null;
      await settings?.saveConnection(next.name, nextUrl, nextDir);
      notifyListeners();
      return;
    }
    await connect();
    if (_error != null) {
      final failure = _error!;
      _mode = previous.mode;
      _nodeUrl = previous.url;
      _localVaultDir = previous.directory;
      await _teardownBackend();
      if (_mode != BackendMode.demo) {
        await connect();
      } else {
        _error = null;
        _status = null;
        _catalog = null;
        _projections = const [];
      }
      notifyListeners();
      throw StateError(_error == null
          ? '切换失败，已返回原连接。$failure'
          : '切换失败。$failure\n原连接重试也失败了。$_error');
    }
    await settings?.saveConnection(next.name, nextUrl, nextDir);
    if (_mode == BackendMode.localFfi) await settings?.rememberVault(_localVaultDir);
  }

  Future<void> connect() async {
    if (_mode == BackendMode.demo) return;
    final gen = ++_connectGen;
    _connecting = true;
    _error = null;
    notifyListeners();

    await _teardownBackend();
    if (gen != _connectGen) return;

    final backend = (_mode == BackendMode.remoteHttp || !kBundledBackend)
        ? HttpBackend(baseUrl: _nodeUrl)
        : createDefaultBackend(_nodeUrl, dataDir: _localVaultDir);
    _backend = backend;

    try {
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
      _connecting = false;
      _error = null;

      _activeView = settings?.text(_viewPreferenceKey);
      if (projs.contains(workspacePages)) {
        _connecting = true;
        final initial = await readWorkspacePages(backend);
        if (!identical(backend, _backend) || gen != _connectGen) return;
        _registered = initial;
        _connecting = false;
        _resolvePage();
        _directory = watchWorkspacePages(backend).listen(
          (pages) {
            if (!identical(backend, _backend) || listEquals(pages, _registered)) {
              return;
            }
            _registered = pages;
            _connecting = false;
            _error = null;
            _resolvePage();
            notifyListeners();
            unawaited(
              refreshCatalog().catchError((Object error) {
                if (identical(backend, _backend)) {
                  _error = '$error';
                  notifyListeners();
                }
              }),
            );
          },
          onError: (Object error) {
            if (!identical(backend, _backend)) return;
            _connecting = false;
            _error = '$error';
            notifyListeners();
          },
        );
      } else {
        _resolvePage();
      }
      notifyListeners();
    } catch (e) {
      if (gen != _connectGen) return;
      _connecting = false;
      _error = '$e';
      _status = null;
      _catalog = null;
      _projections = const [];
      notifyListeners();
    }
  }

  Future<void> refreshCatalog() async {
    final backend = _backend;
    if (backend == null) return;
    final request = ++_catalogRequest;
    final catalog = await backend.catalog();
    if (!identical(backend, _backend) || request != _catalogRequest) return;
    _catalog = catalog;
    _projections = [
      for (final p in catalog['projections'] as List? ?? [])
        if (p is Map && p['name'] is String) p['name'] as String,
    ]..sort();
    _store?.refresh();
    notifyListeners();
  }

  void _resolvePage() {
    final current = pageById(_activeView);
    // Older clients saved projection names. Resolve those only to listed pages.
    final next =
        current ??
        pages.where((p) => p.projection == _activeView).firstOrNull ??
        pages.firstOrNull;
    if (current == null) _entityStack.clear();
    _activeView = next?.id;
    if (next == null) {
      _disposeStore();
    } else {
      _openProjectionStore(next.projection);
    }
  }

  void selectView(String viewId) {
    final page = pageById(viewId);
    if (page == null) return;
    _activeView = viewId;
    settings?.setText(_viewPreferenceKey, viewId);
    _entityStack.clear();
    if (_backend != null) {
      _openProjectionStore(page.projection);
    }
    notifyListeners();
  }

  void setProjectionLens(String lens) {
    _projectionLens.select(lens);
  }

  void openEntity(String entityId) {
    if (_entityStack.isNotEmpty && _entityStack.last == entityId) return;
    _entityStack.add(entityId);
    notifyListeners();
  }

  void popToRoot() {
    if (_entityStack.isEmpty) return;
    _entityStack.clear();
    notifyListeners();
  }

  void popToDepth(int depth) {
    if (depth < 0 || depth >= _entityStack.length) return;
    _entityStack.removeRange(depth + 1, _entityStack.length);
    notifyListeners();
  }

  void _openProjectionStore(String projection) {
    final backend = _backend;
    if (backend == null) return;
    _projectionLens.bind(
      _projections.contains('synap.settings/view_preferences') ? backend : null,
      'layout/$_activeView',
    );
    if (_store != null && _store!.projection == projection) {
      return;
    }
    _disposeStore();
    final store = RangeStore(backend: backend, projection: projection);
    store.addListener(_onStoreChanged);
    _store = store;
    store.start();
  }

  void _onStoreChanged() {
    notifyListeners();
  }

  void _disposeStore() {
    _store?.removeListener(_onStoreChanged);
    _store?.dispose();
    _store = null;
  }

  Future<void> _teardownBackend() async {
    _directory?.cancel();
    _directory = null;
    _registered = const [];
    _activeView = null;
    _projections = const [];
    _catalog = null;
    _projectionLens.bind(null, '');
    _disposeStore();
    final prev = _backend;
    _backend = null;
    if (prev != null) {
      try {
        await prev.close();
      } catch (_) {}
    }
  }

  @override
  void dispose() {
    _connectGen++;
    _directory?.cancel();
    _projectionLens.dispose();
    _disposeStore();
    final backend = _backend;
    _backend = null;
    backend?.close();
    super.dispose();
  }
}
