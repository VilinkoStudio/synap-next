import 'dart:async';

import 'package:flutter/foundation.dart';

import '../store/projection_rows.dart';
import '../store/range_store.dart';
import '../store/ui_settings.dart';
import 'backend_factory.dart';
import 'http_backend.dart';
import 'synap_backend.dart';
import 'workspace_pages.dart';

/// 客户端数据源模式：
/// - `localFfi`：原生端内置 Rust 内核（`synap-bridge`）；
/// - `remoteHttp`：远端 `synap-node`（Web 端默认；原生端可随时切换）。
///
/// 演示不再是独立模式：空库引导页提供「载入演示工作区」，
/// 把预设包（`DemoPreset`）写进当前真实库，之后全走同一链路。
enum BackendMode { localFfi, remoteHttp }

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
    if (autoConnect) {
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
  bool _disconnected = false;
  String? _error;
  Map<String, dynamic>? _status;
  Map<String, dynamic>? _catalog;
  List<String> _projections = const [];

  StreamSubscription<List<WorkspacePage>>? _directory;
  StreamSubscription<List<WorkspacePage>>? _allPagesWatch;
  StreamSubscription<List<WorkspaceContext>>? _contextWatch;
  List<WorkspacePage> _registered = const [];
  List<WorkspacePage> _allPages = const [];
  List<WorkspaceContext> _contexts = const [];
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
                window: null,
                tags: const <String>['日常'],
                position: 0,
                listed: true,
              ),
        ];
  WorkspacePage? pageById(String? id) =>
      pages.where((p) => p.id == id).firstOrNull;

  /// 设置页使用的完整页面目录（含未列出页）；旧节点没有该投影时为空。
  List<WorkspacePage> get allPages => _allPages;

  /// 情景目录；旧节点没有该投影时为空。
  List<WorkspaceContext> get contexts => _contexts;

  WorkspaceContext? contextById(String? id) =>
      _contexts.where((c) => c.id == id).firstOrNull;

  /// 当前选中的情景；与 [activeView] 互斥。
  String? get activeContext => _activeContext;

  /// Page identity is independent of the projection it queries.
  String? _activeView;

  /// 情景身份与页面互斥：选中情景时页面视图让位。
  String? _activeContext;

  /// 投影列表视角：`row`（紧凑行）| `card`（卡片瀑布流）
  final _projectionLens = SavedViewChoice();

  /// 实体详情面包屑栈（点击任意 `$ref` 推进到 `Density.page`）。
  final List<String> _entityStack = [];

  int _connectGen = 0;

  BackendMode get mode => _mode;
  String get nodeUrl => _nodeUrl;

  /// 连接代次：每次 `connect()`（含切库重连）递增。异步结果与订阅回调
  /// 都按它丢弃迟到结果；backend 对象身份之外的第二个判据。
  int get generation => _connectGen;
  String get _viewPreferenceKey => _mode == BackendMode.localFfi
      ? 'activeView.local.$_localVaultDir'
      : 'activeView.remote.$_nodeUrl';
  String get localVaultDir => _localVaultDir;
  SynapBackend? get backend => _backend;
  RangeStore? get store => _store;
  bool get connecting => _connecting;

  /// 会话级订阅（页面/情景目录）已断开：数据还在，但推送停了。
  /// 重连由会话层 `connect()` 负责，不靠传输自动重试。
  bool get disconnected => _disconnected;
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
    await connect();
    if (_error != null) {
      final failure = _error!;
      _mode = previous.mode;
      _nodeUrl = previous.url;
      _localVaultDir = previous.directory;
      await _teardownBackend();
      await connect();
      notifyListeners();
      throw StateError(
        _error == null
            ? '切换失败，已返回原连接。$failure'
            : '切换失败。$failure\n原连接重试也失败了。$_error',
      );
    }
    await settings?.saveConnection(next.name, nextUrl, nextDir);
    if (_mode == BackendMode.localFfi) {
      await settings?.rememberVault(_localVaultDir);
    }
  }

  Future<void> connect() async {
    final gen = ++_connectGen;
    _connecting = true;
    _error = null;
    _disconnected = false;
    notifyListeners();

    await _teardownBackend();
    if (gen != _connectGen) return;

    final backend = createBackend(_nodeUrl, _localVaultDir);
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
            if (!identical(backend, _backend) ||
                sameWorkspacePages(pages, _registered)) {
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
          onDone: () {
            if (!identical(backend, _backend)) return;
            _disconnected = true;
            _connecting = false;
            notifyListeners();
          },
        );
      } else {
        _resolvePage();
      }
      if (projs.contains(workspaceAllPages)) {
        _allPagesWatch =
            watchWorkspacePages(
              backend,
              projection: workspaceAllPages,
              queryKey: 'main',
            ).listen((all) {
              if (!identical(backend, _backend) ||
                  sameWorkspacePages(all, _allPages)) {
                return;
              }
              _allPages = all;
              notifyListeners();
            }, onError: (Object _) {}, onDone: () {
              if (!identical(backend, _backend)) return;
              _disconnected = true;
              notifyListeners();
            });
      }
      if (projs.contains(workspaceContexts)) {
        _contextWatch =
            watchProjectionRows<WorkspaceContext>(
              backend,
              projection: workspaceContexts,
              fromRow: contextFromRow,
            ).listen((contexts) {
              if (!identical(backend, _backend) ||
                  sameWorkspaceContexts(contexts, _contexts)) {
                return;
              }
              _contexts = contexts;
              notifyListeners();
            }, onError: (Object _) {}, onDone: () {
              if (!identical(backend, _backend)) return;
              _disconnected = true;
              notifyListeners();
            });
      }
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
      (_mode == BackendMode.remoteHttp || !kBundledBackend)
          ? HttpBackend(baseUrl: nodeUrl)
          : createDefaultBackend(nodeUrl, dataDir: vaultDir);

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
    if (_activeContext != null) return;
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

  void selectView(String viewId) => selectPage(viewId);

  /// 打开一个页面：清掉情景选择与实体栈，订阅该页面的投影。
  void selectPage(String pageId) {
    final page = pageById(pageId);
    if (page == null) return;
    _activeContext = null;
    _activeView = pageId;
    settings?.setText(_viewPreferenceKey, pageId);
    _entityStack.clear();
    if (_backend != null) {
      _openProjectionStore(page.projection);
    }
    notifyListeners();
  }

  /// 打开一个情景：页面让位，投影 store 停掉，由情景工作区自己读实体。
  void selectContext(String contextId) {
    _activeContext = contextId;
    _activeView = null;
    _entityStack.clear();
    _disposeStore();
    notifyListeners();
  }

  /// 设置页开关：只改 Page 的 listed 字段，侧栏由 pages 订阅自动刷新。
  Future<void> setPageListed(String pageId, bool listed) async {
    final backend = _backend;
    if (backend == null) return;
    await backend.callEntity(pageId, 'synap.workspace/Page@1', 'set_listed', {
      'listed': listed,
    });
  }

  /// 新建情景并立即打开它；`std/context@1` 一次落成标题/正文/标签/成员。
  Future<String?> createContext({
    required String title,
    String body = '',
    List<String> tags = const [],
  }) async {
    final backend = _backend;
    final clean = title.trim();
    if (backend == null || clean.isEmpty) return null;
    final id = await backend.createEntity('std/context@1', {
      'title': clean,
      'text': body,
      'tags': tags,
      'members': const <Object>[],
    });
    if (!identical(backend, _backend)) return id;
    selectContext(id);
    return id;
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
    // 先等订阅真正取消，再关 backend：否则旧连接的迟到帧可能落到新会话上。
    final watches = [_directory, _allPagesWatch, _contextWatch];
    _directory = null;
    _allPagesWatch = null;
    _contextWatch = null;
    for (final watch in watches) {
      try {
        await watch?.cancel();
      } catch (_) {}
    }
    _disconnected = false;
    _registered = const [];
    _allPages = const [];
    _contexts = const [];
    _activeView = null;
    _activeContext = null;
    _projections = const [];
    _catalog = null;
    _status = null;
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
    _allPagesWatch?.cancel();
    _contextWatch?.cancel();
    _projectionLens.dispose();
    _disposeStore();
    final backend = _backend;
    _backend = null;
    backend?.close();
    super.dispose();
  }
}
