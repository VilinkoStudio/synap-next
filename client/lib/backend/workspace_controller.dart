import 'dart:async';
import 'dart:collection';

import 'package:flutter/foundation.dart';

import '../store/projection_rows.dart';
import '../store/range_store.dart';
import '../store/ui_settings.dart';
import 'synap_backend.dart';
import 'workspace_pages.dart';

/// One active Page and its drill-down stack, independent of platform chrome.
class WorkspaceController extends ChangeNotifier {
  WorkspaceController() {
    _lens.addListener(notifyListeners);
  }

  SynapBackend? _backend;
  final _subscriptions = <StreamSubscription<Object?>>[];
  Map<String, String> _contextNames = const {};
  String? contextTitle(String id) {
    final title = _contextNames[id];
    return title == null || title.isEmpty ? null : title;
  }

  Future<bool>? _iconSupport;
  Future<bool> supportsPageIcons() => _iconSupport ??= _readIconSupport();
  Future<bool> _readIconSupport() async {
    final info = await _connection.traitInfo(workspacePageTrait);
    final methods = info['write'];
    return methods is Map && methods.containsKey('set_icon');
  }

  // A missing policy means an old host cannot guarantee safe cleanup.
  Set<String>? _protectedPages;
  bool canDelete(String id) =>
      _backend != null && _protectedPages?.contains(id) == false;

  Future<void> deleteEntity(String id) async {
    final backend = _connection;
    if (!canDelete(id)) throw StateError('当前连接不允许删除此项');
    final generation = _generation;
    await backend.deleteEntity(id);
    if (generation != _generation || !isBoundTo(backend)) return;

    // Page watches own the directory and root selection. A detail can also be
    // open above a completely unrelated page, which will not get a new frame.
    if (_stack.contains(id)) {
      _stack.removeWhere((entry) => entry == id);
      notifyListeners();
    }
  }

  Future<void> removeFromContext(String contextId, String memberId) =>
      _connection.callEntity(contextId, 'std/Context@1', 'remove_member', {
        'member': {r'$ref': memberId},
      });

  bool get canReorderPages => _backend is DraftWrites;
  int _generation = 0;
  int get generation => _generation;

  PageGroup groupOf(WorkspacePage page) {
    if (page.projection != null) return PageGroup.views;
    return _contextNames.containsKey(page.entityId)
        ? PageGroup.contexts
        : PageGroup.pinned;
  }

  final _lens = SavedViewChoice();
  final _stack = <String>[];
  List<WorkspacePage> _pages = const [], _all = const [];
  WorkspacePage? _current;
  RangeStore? _store;
  bool _saveLens = false;
  ValueChanged<String>? _remember;
  String? _pendingPage;

  List<WorkspacePage> get pages => _pages;
  List<WorkspacePage> get allPages => _all;
  WorkspacePage? get currentPage => _current;
  RangeStore? get store => _store;
  String get projectionLens => _lens.value ?? 'row';
  late final List<String> entityStack = UnmodifiableListView(_stack);
  String? get currentEntityId => _stack.lastOrNull;
  bool isBoundTo(SynapBackend backend) => identical(_backend, backend);

  WorkspacePage? pageById(String? id) =>
      allPages.where((p) => p.id == id).firstOrNull ??
      pages.where((p) => p.id == id).firstOrNull;

  /// The Page scopes the terminal. A projection or a Page ID is never a
  /// membership target; only a root entity with an actual Context qualifies.
  Future<String?> resolveCaptureContext() async {
    final pageId = currentPage?.id;
    final target = currentPage?.entityId;
    if (target == null || currentEntityId != null) return null;
    final backend = _connection;
    final entity = await backend.getEntity(target);
    if (!identical(backend, _backend) ||
        currentPage?.id != pageId ||
        currentPage?.entityId != target ||
        currentEntityId != null) {
      throw StateError('当前页面已变化，请重新保存');
    }
    final context = entity['traits']?['std/Context@1'];
    if (context == null) return null;
    if (context is! Map || context['members'] is! List) {
      throw StateError('无法读取情景成员，请刷新后重试');
    }
    return target;
  }

  Future<void> bind(
    SynapBackend backend,
    List<String> projections, {
    List<String>? protectedPages,
    required String? initialPage,
    required ValueChanged<String> remember,
    required VoidCallback onDirectoryChanged,
    required ValueChanged<Object> onError,
  }) async {
    _generation++;
    _backend = backend;
    _protectedPages = protectedPages?.toSet();
    _remember = remember;
    _saveLens = projections.contains('synap.settings/view_preferences');
    if (!projections.contains(workspacePages)) {
      notifyListeners();
      return;
    }
    // Older nodes expose the same capability through the full Context list.
    final contextSource = projections.contains(workspaceContextPages)
        ? workspaceContextPages
        : projections.contains(workspaceContexts)
        ? workspaceContexts
        : null;
    final (listedPages, directory, contexts) = await (
      readWorkspacePages(backend),
      readWorkspacePages(backend, projection: workspaceAllPages),
      contextSource != null
          ? readProjectionRows(
              backend,
              projection: contextSource,
              fromRow: contextNameFromRow,
            )
          : Future.value(const <MapEntry<String, String>>[]),
    ).wait;
    if (!identical(_backend, backend)) return;
    _pages = listedPages;
    _all = directory;
    _contextNames = Map.fromEntries(contexts);
    if (contextSource != null) {
      _subscriptions.add(
        watchProjectionRows(
          backend,
          projection: contextSource,
          fromRow: contextNameFromRow,
        ).listen(
          (entries) {
            if (!identical(_backend, backend)) return;
            final updated = Map.fromEntries(entries);
            if (mapEquals(_contextNames, updated)) return;
            _contextNames = updated;
            notifyListeners();
          },
          onError: (Object error) {
            if (identical(_backend, backend)) onError(error);
          },
        ),
      );
    }
    _activate(pageById(initialPage) ?? pages.firstOrNull);

    void subscribe(String projection) {
      final listed = projection == workspacePages;
      _subscriptions.add(
        watchWorkspacePages(backend, projection: projection).listen(
          (rows) {
            if (!identical(_backend, backend) ||
                listEquals(listed ? _pages : _all, rows)) {
              return;
            }
            if (listed) _pages = rows;
            // Each subscription has its own snapshot. Never infer deletion from
            // disappearing from the pinned list. The full directory owns identity.
            if (!listed) {
              _all = rows;
              final id = _current?.id;
              final next = rows.where((p) => p.id == id).firstOrNull;
              _activate(next ?? rows.where((p) => p.listed).firstOrNull);
            }
            if (_pendingPage case final id?) {
              if (_all.any((p) => p.id == id)) selectPage(id);
            }
            notifyListeners();
            if (!listed) onDirectoryChanged();
          },
          onError: (Object error) {
            if (identical(_backend, backend)) onError(error);
          },
        ),
      );
    }

    subscribe(workspacePages);
    subscribe(workspaceAllPages);
    // The first watch frame can equal the snapshot, even after switching vaults.
    notifyListeners();
  }

  void _activate(WorkspacePage? next) {
    final old = _current;
    _current = next;
    if (old?.id == next?.id && (next == null || old!.sameSource(next))) return;
    _stack.clear();
    _store?.dispose();
    _store = next?.openStore(_connection);
    _store?.addListener(notifyListeners);
    _lens.bind(
      next?.projection != null && _saveLens ? _backend : null,
      'layout/${next?.id}',
    );
  }

  void selectPage(String pageId) {
    final page = pageById(pageId);
    if (page == null) return;
    _pendingPage = null;
    _stack.clear();
    _activate(page);
    _remember?.call(pageId);
    notifyListeners();
  }

  void openEntity(String entityId) {
    if (entityId == currentEntityId) return;
    _pendingPage = null;
    _stack.add(entityId);
    notifyListeners();
  }

  void popToRoot() {
    if (_stack.isEmpty) return;
    _stack.clear();
    notifyListeners();
  }

  void popToDepth(int depth) {
    if (depth < 0 || depth >= _stack.length) return;
    _stack.removeRange(depth + 1, _stack.length);
    notifyListeners();
  }

  void setProjectionLens(String lens) => _lens.select(lens);

  SynapBackend get _connection => _backend ?? (throw StateError('请先连接一个库'));

  Future<void> setPageListed(String id, bool listed) => _connection.callEntity(
    id,
    workspacePageTrait,
    'set_listed',
    {'listed': listed},
  );

  Future<void> renamePage(String id, String title) {
    final name = title.trim();
    if (name.isEmpty) throw ArgumentError('请输入入口名称');
    return _connection.callEntity(id, 'std/Titled@1', 'set_title', {
      'title': name,
    });
  }

  Future<void> setPageIcon(String id, String icon) => _connection.callEntity(
    id,
    workspacePageTrait,
    'set_icon',
    {'icon': icon},
  );

  // Keep the slots of other groups intact, even for interleaved positions.
  // Drag callbacks carry identities: resolve their indices against the latest frame.
  Future<void> moveWithinGroup(String id, String destination) async {
    final source = pages.where((p) => p.id == id).firstOrNull;
    if (source == null || id == destination) return;
    final group = groupOf(source);
    final slots = [
      for (var i = 0; i < pages.length; i++)
        if (groupOf(pages[i]) == group) i,
    ];
    final from = slots.indexWhere((i) => pages[i].id == id);
    final to = slots.indexWhere((i) => pages[i].id == destination);
    if (to < 0) return;
    final ordered = [...pages];
    final step = to > from ? 1 : -1;
    for (var i = from; i != to; i += step) {
      ordered[slots[i]] = pages[slots[i + step]];
    }
    ordered[slots[to]] = source;
    await _writeOrder(ordered);
  }

  Future<void> _writeOrder(List<WorkspacePage> ordered) async {
    final backend = _connection;
    if (backend is! DraftWrites) throw StateError('当前连接不支持原子调整顺序');
    // Positions need not be unique. Reuse existing slots when possible and
    // resolve ties in the same publication, never show a partially moved list.
    final positions = [for (final page in pages) page.position];
    await backend.publishTogether((draft) async {
      for (var i = 0; i < ordered.length; i++) {
        if (i > 0 && positions[i] <= positions[i - 1]) {
          positions[i] = positions[i - 1] + 1;
        }
        if (ordered[i].position != positions[i]) {
          await backend.callEntity(
            ordered[i].id,
            workspacePageTrait,
            'set_position',
            {'position': positions[i]},
            draft: draft,
          );
        }
      }
    });
  }

  Future<void> pinEntity(String id, String title) async {
    final existing = allPages.where((p) => p.entityId == id).firstOrNull;
    if (existing != null) {
      if (!existing.listed) await setPageListed(existing.id, true);
      return;
    }
    await _connection.createEntity(workspacePageSchema, {
      'title': title.trim().isEmpty ? '未命名' : title.trim(),
      'entity': {r'$ref': id},
      'position': _nextPosition,
    });
  }

  int get _nextPosition => (allPages.lastOrNull?.position ?? 0) + 10;

  Future<void> createContext({required String title, String body = ''}) async {
    final backend = _connection;
    if (backend is! DraftWrites) throw StateError('当前连接不支持创建情景');
    final position = _nextPosition;
    final created = await backend.publishTogether(
      (draft) => createContextPage(backend, draft, title, body, position),
    );
    if (!identical(_backend, backend)) return;
    // Publication and the directory frame can arrive in either order.
    _pendingPage = created.page;
    if (pageById(created.page) != null) selectPage(created.page);
  }

  Future<void> unbind() async {
    _backend = null;
    _protectedPages = null;
    _remember = null;
    _pendingPage = null;
    _current = null;
    _stack.clear();
    _store?.dispose();
    _store = null;
    _pages = _all = const [];
    _contextNames = const {};
    _iconSupport = null;
    _generation++;
    _lens.bind(null, '');
    final cancelled = [for (final sub in _subscriptions) sub.cancel()];
    _subscriptions.clear();
    await Future.wait(cancelled);
  }

  @override
  void dispose() {
    _lens.removeListener(notifyListeners);
    unawaited(unbind());
    _lens.dispose();
    super.dispose();
  }
}

Future<({String entity, String page})> createContextPage(
  DraftWrites backend,
  String draft,
  String title,
  String body,
  int position, {
  List<String> members = const [],
}) async {
  final entity = await backend.createEntity(workspaceContextSchema, {
    'title': title.trim(),
    'text': body,
    'members': [
      for (final id in members) {r'$ref': id},
    ],
  }, draft: draft);
  final page = await backend.createEntity(workspacePageSchema, {
    'title': title.trim(),
    'entity': {r'$ref': entity},
    'icon': 'context',
    'position': position,
  }, draft: draft);
  return (entity: entity, page: page);
}
