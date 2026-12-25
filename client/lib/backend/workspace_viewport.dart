part of 'workspace_controller.dart';

/// A command belongs to the location that offered it, even after an await.
/// Moving away and back to the same IDs still invalidates the old command.
@immutable
class WorkspaceOrigin {
  WorkspaceOrigin._(WorkspaceViewport viewport)
    : _viewport = viewport,
      _revision = viewport._revision,
      _page = viewport.currentPage?.id,
      _entity = viewport.currentEntityId;

  final WorkspaceViewport _viewport;
  final int _revision;
  final String? _page, _entity;

  bool get isCurrent =>
      !_viewport._disposed &&
      _viewport._revision == _revision &&
      _viewport.currentPage?.id == _page &&
      _viewport.currentEntityId == _entity;

  bool isCurrentFor(WorkspaceViewport viewport) =>
      identical(viewport, _viewport) && isCurrent;
}

/// One browsing session over a shared directory. The creator owns its lifetime.
class WorkspaceViewport extends ChangeNotifier {
  WorkspaceViewport(this.workspace) {
    workspace._observers.add(this);
    _activate(workspace.pages.firstOrNull);
    _lens.addListener(notifyListeners);
  }

  final WorkspaceController workspace;
  final _lens = SavedViewChoice();
  final _stack = <String>[];
  WorkspacePage? _current;
  RangeStore? _store;
  ValueChanged<String>? _remember;
  String? _pendingPage;
  bool _disposed = false;
  int _revision = 0;
  Object _binding = Object();

  /// A stable identity for per-vault UI state across widget remounts.
  Object get binding => _binding;
  WorkspaceOrigin get origin => WorkspaceOrigin._(this);
  WorkspacePage? get currentPage => _current;
  RangeStore? get store => _store;
  String get projectionLens => _lens.value ?? 'row';
  late final List<String> entityStack = UnmodifiableListView(_stack);
  String? get currentEntityId => _stack.lastOrNull;

  void _start(WorkspacePage? initial, ValueChanged<String>? remember) {
    _remember = remember;
    _activate(initial);
    notifyListeners();
  }

  void _reset() {
    _binding = Object();
    _revision++;
    _pendingPage = null;
    _remember = null;
    _stack.clear();
    _current = null;
    _store?.dispose();
    _store = null;
    _lens.removeListener(notifyListeners);
    _lens.bind(null, '');
    _lens.addListener(notifyListeners);
    notifyListeners();
  }

  void _forget(String id) {
    if (!_stack.contains(id)) return;
    _stack.removeWhere((entry) => entry == id);
    _revision++;
    notifyListeners();
  }

  // Only all_pages can distinguish deletion from hiding. Never infer it from
  // the listed subset, whose watch may have advanced independently.
  void _reconcile() {
    final pages = workspace.allPages;
    final pending = _pendingPage;
    if (pending != null && pages.any((p) => p.id == pending)) {
      selectPage(pending);
      return;
    }
    final next =
        pages.where((p) => p.id == _current?.id).firstOrNull ??
        pages.where((p) => p.listed).firstOrNull;
    if (next == _current) return;
    _activate(next);
    notifyListeners();
  }

  void _activate(WorkspacePage? next) {
    final old = _current;
    _current = next;
    if (old?.id == next?.id && (next == null || old!.sameSource(next))) {
      if (old?.viewId != next?.viewId) _revision++;
      return;
    }
    _revision++;
    _stack.clear();
    _store?.dispose();
    _store = next?.openStore(workspace._connection);
    _store?.addListener(notifyListeners);
    // Only the primary viewport owns the remembered per-page preference.
    _lens.bind(
      next?.projection != null && workspace._saveLens && _remember != null
          ? workspace._backend
          : null,
      'layout/${next?.id}',
    );
  }

  void selectPage(String pageId) {
    final page = workspace.pageById(pageId);
    if (page == null) return;
    _pendingPage = null;
    if (_stack.isNotEmpty) {
      _stack.clear();
      _revision++;
    }
    _activate(page);
    _remember?.call(pageId);
    notifyListeners();
  }

  void openEntity(String entityId) {
    if (entityId == currentEntityId) return;
    _pendingPage = null;
    _stack.add(entityId);
    _revision++;
    notifyListeners();
  }

  void popToRoot() {
    if (_stack.isEmpty) return;
    _pendingPage = null;
    _stack.clear();
    _revision++;
    notifyListeners();
  }

  void popToDepth(int depth) {
    if (depth < 0 || depth >= _stack.length - 1) return;
    _pendingPage = null;
    _stack.removeRange(depth + 1, _stack.length);
    _revision++;
    notifyListeners();
  }

  void setProjectionLens(String lens) => _lens.select(lens);

  /// Only an actual Context at the root can receive implicit captures.
  Future<String?> resolveCaptureContext() async {
    final target = currentPage?.entityId;
    if (target == null || currentEntityId != null) return null;
    final source = origin;
    final entity = await workspace._connection.getEntity(target);
    if (!source.isCurrent) throw StateError('当前页面已变化，请重新保存');
    final context = entity['traits']?['std/Context@1'];
    if (context == null) return null;
    if (context is! Map || context['members'] is! List) {
      throw StateError('无法读取情景成员，请刷新后重试');
    }
    return target;
  }

  /// True if the creator can still navigate to the published page.
  Future<bool> createContext({required String title, String body = ''}) async {
    final source = origin;
    final page = await workspace._createContext(title, body);
    if (!source.isCurrent) return false;
    // Publication and its directory frame may arrive in either order.
    _pendingPage = page;
    if (workspace.pageById(page) != null) selectPage(page);
    return true;
  }

  @override
  void dispose() {
    _disposed = true;
    workspace._observers.remove(this);
    _store?.dispose();
    _lens.dispose();
    super.dispose();
  }
}
