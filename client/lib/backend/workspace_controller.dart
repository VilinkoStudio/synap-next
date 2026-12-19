import 'dart:async';
import 'dart:collection';

import 'package:flutter/foundation.dart';

import '../store/projection_rows.dart';
import '../store/range_store.dart';
import '../store/ui_settings.dart';
import 'synap_backend.dart';
import 'workspace_pages.dart';

part 'workspace_viewport.dart';

/// Shared directory and vault mutations. A viewport owns its own navigation.
class WorkspaceController extends ChangeNotifier {
  late final WorkspaceViewport viewport = WorkspaceViewport(this);

  // Attached consumers, not a layout or a focus order. Directory updates and
  // deletion affect every browser; navigation never fans out to its peers.
  final _observers = <WorkspaceViewport>{};
  void _broadcast(void Function(WorkspaceViewport) update) {
    for (final observer in _observers.toList(growable: false)) {
      if (!observer._disposed) update(observer);
    }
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

    _broadcast((view) => view._forget(id));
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

  List<WorkspacePage> _pages = const [], _all = const [];
  bool _saveLens = false;

  List<WorkspacePage> get pages => _pages;
  List<WorkspacePage> get allPages => _all;
  bool isBoundTo(SynapBackend backend) => identical(_backend, backend);

  WorkspacePage? pageById(String? id) =>
      allPages.where((p) => p.id == id).firstOrNull ??
      pages.where((p) => p.id == id).firstOrNull;

  Future<void> bind(
    SynapBackend backend,
    List<String> projections, {
    List<String>? protectedPages,
    required String? initialPage,
    required ValueChanged<String> remember,
    required VoidCallback onDirectoryChanged,
    required ValueChanged<Object> onError,
  }) async {
    if (_backend != null) {
      final cancelled = unbind();
      final token = _generation;
      await cancelled;
      if (_generation != token) return;
    }
    final generation = ++_generation;
    bool current() => generation == _generation;
    _backend = backend;
    _protectedPages = protectedPages?.toSet();
    final primary = viewport;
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
    if (!current()) return;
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
            if (!current()) return;
            final updated = Map.fromEntries(entries);
            if (mapEquals(_contextNames, updated)) return;
            _contextNames = updated;
            notifyListeners();
          },
          onError: (Object error) {
            if (current()) onError(error);
          },
        ),
      );
    }
    final initial = pageById(initialPage) ?? pages.firstOrNull;
    _broadcast(
      (view) =>
          view._start(initial, identical(view, primary) ? remember : null),
    );

    void subscribe(String projection) {
      final listed = projection == workspacePages;
      _subscriptions.add(
        watchWorkspacePages(backend, projection: projection).listen(
          (rows) {
            if (!current() || listEquals(listed ? _pages : _all, rows)) {
              return;
            }
            if (listed) {
              _pages = rows;
            } else {
              _all = rows;
              _broadcast((view) => view._reconcile());
            }
            notifyListeners();
            if (!listed) onDirectoryChanged();
          },
          onError: (Object error) {
            if (current()) onError(error);
          },
        ),
      );
    }

    subscribe(workspacePages);
    subscribe(workspaceAllPages);
    // The first watch frame can equal the snapshot, even after switching vaults.
    notifyListeners();
  }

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

  Future<String> _createContext(String title, String body) async {
    final backend = _connection;
    if (backend is! DraftWrites) throw StateError('当前连接不支持创建情景');
    final position = _nextPosition;
    final created = await backend.publishTogether(
      (draft) => createContextPage(backend, draft, title, body, position),
    );
    return created.page;
  }

  Future<void> unbind() async {
    _generation++;
    _backend = null;
    _protectedPages = null;
    _pages = _all = const [];
    _contextNames = const {};
    _iconSupport = null;
    final cancelled = [for (final sub in _subscriptions) sub.cancel()];
    _subscriptions.clear();
    _broadcast((view) => view._reset());
    await Future.wait(cancelled);
  }

  @override
  void dispose() {
    viewport.dispose();
    unawaited(unbind());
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
