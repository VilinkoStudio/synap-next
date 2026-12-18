import 'dart:async';

import 'package:flutter/foundation.dart';

import '../store/ui_settings.dart';
import 'backend_factory.dart';
import 'http_backend.dart';
import 'synap_backend.dart';
import 'workspace_controller.dart';

export 'workspace_controller.dart' show WorkspaceController;

/// 客户端数据源模式：
/// - `localFfi`：原生端内置 Rust 内核（`synap-bridge`）；
/// - `remoteHttp`：远端 `synap-node`（Web 端默认；原生端可随时切换）。
///
/// 演示不再是独立模式：空库引导页提供「载入演示工作区」，
/// 把预设包（`DemoPreset`）写进当前真实库，之后全走同一链路。
enum BackendMode { localFfi, remoteHttp }

/// Owns the connection and metadata; navigation belongs to [workspace].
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
  late final WorkspaceController workspace = WorkspaceController()
    ..addListener(notifyListeners);

  bool _connecting = false;
  bool _disconnected = false;
  String? _error;
  Map<String, dynamic>? _status;
  Map<String, dynamic>? _catalog;
  List<String> _projections = const [];

  int _catalogRequest = 0;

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
  bool get connecting => _connecting;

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
      final key = _viewPreferenceKey;
      void failed(Object error) {
        if (gen != _connectGen) return;
        _disconnected = true;
        _error = '$error';
        notifyListeners();
      }

      await workspace.bind(
        backend,
        projs,
        initialPage: settings?.text(key),
        remember: (id) => settings?.setText(key, id),
        onDirectoryChanged: () =>
            unawaited(refreshCatalog().catchError(failed)),
        onError: failed,
      );
      if (gen != _connectGen) return;
      _connecting = false;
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
      try {
        await prev.close();
      } catch (_) {}
    }
  }

  @override
  void dispose() {
    _connectGen++;
    workspace.dispose();
    final backend = _backend;
    _backend = null;
    backend?.close();
    super.dispose();
  }
}
