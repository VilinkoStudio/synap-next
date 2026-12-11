import '../backend/workspace_pages.dart';
import 'dart:async';
import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import '../backend/ai_controller.dart';
import '../backend/live_session.dart';
import 'mobile_capture_sheet.dart';
import '../scene/demo_scenes.dart';
import '../scene/live_host_views.dart';
import '../scene/host_containers.dart';
import '../scene/scene_model.dart';
import '../store/range_store.dart';
import '../store/ui_settings.dart';
import '../views/generic_trait_view.dart';
import 'live_terminal.dart';
import 'workspace_directory.dart';

enum _Tab {
  today('今天', Icons.today_outlined, CupertinoIcons.today),
  contexts('情景', Icons.layers_outlined, CupertinoIcons.square_stack_3d_up),
  browse('浏览', Icons.grid_view, CupertinoIcons.square_grid_2x2);

  const _Tab(this.label, this.icon, this.appleIcon);
  final String label;
  final IconData icon, appleIcon;
}

enum _PageKind { tool, entity, attention, terminal, archive }

class _Destination {
  _Destination(this.kind, this.id, this.title);
  final _PageKind kind;
  final String id;
  String title;
}

class MobileWorkspace extends StatefulWidget {
  const MobileWorkspace({
    super.key,
    required this.state,
    required this.session,
    required this.ai,
    required this.apple,
    required this.onSettings,
    required this.onAiSettings,
  });
  final WorkspaceState state;
  final LiveSessionController session;
  final AiController ai;
  final bool apple;
  final VoidCallback onSettings, onAiSettings;
  @override
  State<MobileWorkspace> createState() => _MobileWorkspaceState();
}

class _MobileWorkspaceState extends State<MobileWorkspace> {
  _Tab tab = _Tab.today;
  final paths = {for (final t in _Tab.values) t: <_Destination>[]};
  final navigators = {
    for (final t in _Tab.values) t: GlobalKey<NavigatorState>(),
  };
  final feeds = <String, RangeStore>{};
  final search = TextEditingController();
  final searchFocus = FocusNode();
  final captureDraft = TextEditingController();
  late final List<String> pinned, recent, recentContexts, archived;
  String active = '';
  String activeTitle = '';
  Timer? midnight;

  LiveSessionController get live => widget.session;
  WorkspaceState get demo => widget.state;
  UiSettings? get prefs => live.settings;
  String get scope =>
      'mobile.${live.mode.name}.${live.mode == BackendMode.localFfi ? live.localVaultDir : live.nodeUrl}';
  List<String> _read(String name) =>
      prefs?.preferences.getStringList('$scope.$name')?.toList() ?? [];
  void _save(String name, List<String> value) =>
      prefs?.preferences.setStringList('$scope.$name', value);
  void _remember(String name, String id, List<String> values) {
    values.remove(id);
    values.insert(0, id);
    if (values.length > 16) values.removeLast();
    _save(name, values);
  }

  @override
  void initState() {
    super.initState();
    active = prefs?.text('$scope.context') ?? '';
    activeTitle = prefs?.text('$scope.contextTitle') ?? '';
    pinned = _read('pins');
    archived = _read('archive');
    recent = _read('recent');
    recentContexts = _read('contexts');
    _syncFeeds();
    _scheduleMidnight();
  }

  void _scheduleMidnight() {
    final now = DateTime.now();
    midnight = Timer(
      DateTime(now.year, now.month, now.day + 1).difference(now),
      () {
        if (mounted) {
          setState(() {});
          _scheduleMidnight();
        }
      },
    );
  }

  @override
  void didUpdateWidget(MobileWorkspace oldWidget) {
    super.didUpdateWidget(oldWidget);
    _syncFeeds();
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  void _syncFeeds() {
    final backend = live.backend;
    final wanted = {
      if (backend != null)
        ...[
          'sys/timeline',
          contextProjection,
          attentionProjection,
        ].where(live.projections.contains),
    };
    for (final key
        in feeds.keys.where((key) => !wanted.contains(key)).toList()) {
      feeds.remove(key)!.dispose();
    }
    for (final key in wanted.where((key) => !feeds.containsKey(key))) {
      final store = RangeStore(backend: backend!, projection: key);
      feeds[key] = store
        ..start()
        ..addListener(_changed);
    }
  }

  @override
  void dispose() {
    for (final s in feeds.values) {
      s.dispose();
    }
    searchFocus.dispose();
    search.dispose();
    captureDraft.dispose();
    midnight?.cancel();
    super.dispose();
  }

  List<DirectoryItem> get directory => workspaceDirectory(demo, live);
  List<Map> _rows(String name) => [
    for (final r in feeds[name]?.rows ?? <WindowRow>[])
      if (r.value is Map) r.value as Map,
  ];
  Map<String, String> get contexts => live.isLive
      ? {
          for (final row in _rows(contextProjection))
            if (refIdOf(row['id']) case final id?) id: _title(row, id),
        }
      : {for (final s in demo.scenes.where((s) => s.isContext)) s.id: s.title};

  String _title(Map row, String id) {
    for (final value in [row['title'], row['excerpt']]) {
      if (value is String && value.trim().isNotEmpty) return value;
    }
    return '记录 ${shortId(id)}';
  }

  String get activeId => live.isLive ? active : demo.activeContextId ?? '';
  String get activeLabel => contexts[activeId] ?? activeTitle;
  void _activate(String id, String title) {
    if (!live.isLive) {
      demo.toggleActiveContext(id);
      return;
    }
    setState(() {
      active = active == id ? '' : id;
      activeTitle = active.isEmpty ? '' : title;
    });
    prefs?.setText('$scope.context', active);
    prefs?.setText('$scope.contextTitle', activeTitle);
  }

  void _push(_Destination page) {
    final last = paths[tab]!.lastOrNull;
    if (last?.kind == page.kind && last?.id == page.id) return;
    setState(() => paths[tab]!.add(page));
  }

  void _entity(String id, [String? label]) => _push(
    _Destination(
      _PageKind.entity,
      id,
      label ??
          (live.isLive
              ? '记录 ${shortId(id)}'
              : demo.entityById(id)?.title ?? id),
    ),
  );
  void _tool(String id) {
    final item = directory.where((e) => e.id == id).firstOrNull;
    if (item == null) return;
    _remember('recent', id, recent);
    _push(_Destination(_PageKind.tool, id, item.title));
  }

  void _context(String id, String label) {
    _remember('contexts', id, recentContexts);
    if (live.isLive) {
      _entity(id, label);
    } else {
      _tool(id);
    }
  }

  Widget _section(String text) => Padding(
    padding: const EdgeInsets.fromLTRB(16, 20, 16, 4),
    child: Text(text, style: Theme.of(context).textTheme.titleSmall),
  );
  Widget _row(
    String title,
    VoidCallback onTap, {
    String? detail,
    IconData? icon,
    Widget? trailing,
  }) => ListTile(
    leading: icon == null ? null : Icon(icon),
    title: Text(title, maxLines: 2, overflow: TextOverflow.ellipsis),
    subtitle: detail == null
        ? null
        : Text(detail, maxLines: 2, overflow: TextOverflow.ellipsis),
    trailing: trailing ?? const Icon(Icons.chevron_right),
    onTap: onTap,
  );
  List<Widget> _feedStatus(String name) {
    final store = feeds[name];
    if (store == null) return [];
    if (store.error != null || store.disconnected) {
      return [_row(store.error ?? '连接已中断', store.reconnect, detail: '点按重试')];
    }
    if (store.loading) return [const LinearProgressIndicator()];
    return [];
  }

  Widget _more(String projection) => feeds[projection]?.hasMore == true
      ? TextButton(
          onPressed: feeds[projection]!.loadMore,
          child: const Text('加载更多'),
        )
      : const SizedBox.shrink();
  Widget _list(List<Widget> children) =>
      ListView(padding: const EdgeInsets.only(bottom: 96), children: children);

  List<Widget> _attentionItems() {
    if (!live.isLive) {
      return [
        for (final e in demo.allEntities.where(
          (e) => e.attentionReason != null && e.done != true,
        ))
          _row(
            e.title,
            () => _entity(e.id, e.title),
            detail: e.attentionReason,
          ),
        for (final e in demo.attentionTerminalEntries)
          _row(
            e.body,
            () => _push(_Destination(_PageKind.tool, 'attention', '待处理')),
            detail: '草稿待审阅',
          ),
      ];
    }
    return [
      for (final row in _rows(attentionProjection))
        if (refIdOf(row['id']) case final id?)
          _row(
            _title(row, id),
            () => _entity(id, _title(row, id)),
            detail: row['reason'] as String?,
          ),
      for (final e in widget.ai.entries.where(
        (e) => e.status == 'awaiting_review' || e.status == 'failed',
      ))
        _row(
          e.text,
          () => _push(
            _Destination(_PageKind.terminal, e.sceneId, e.sceneTitle ?? '场景终端'),
          ),
          detail: e.error ?? '草稿待审阅',
        ),
    ];
  }

  Widget _today() {
    final now = DateTime.now();
    final attention = _attentionItems();
    final records = <Widget>[];
    if (live.isLive) {
      for (final row in _rows('sys/timeline')) {
        final ms = row['at_ms'];
        final id = refIdOf(row['id']);
        final schema = row['schema'];
        if (id == null ||
            ms is! int ||
            !DateUtils.isSameDay(
              now,
              DateTime.fromMillisecondsSinceEpoch(ms),
            )) {
          continue;
        }
        if (schema is String &&
            (schema.startsWith('synap.settings/') ||
                schema.startsWith('synap.terminal/') ||
                schema == 'synap.workspace/page')) {
          continue;
        }
        records.add(
          _row(
            _title(row, id),
            () => _entity(id, _title(row, id)),
            detail: TimeOfDay.fromDateTime(
              DateTime.fromMillisecondsSinceEpoch(ms),
            ).format(context),
          ),
        );
      }
    } else {
      final items =
          demo.allEntities
              .where((e) => DateUtils.isSameDay(e.at, now) && e.stage == null)
              .toList()
            ..sort((a, b) => b.at.compareTo(a.at));
      for (final e in items) {
        records.add(
          _row(
            e.title,
            () => _entity(e.id, e.title),
            detail: TimeOfDay.fromDateTime(e.at).format(context),
          ),
        );
      }
    }
    final status = _feedStatus('sys/timeline');
    return _list([
      if (activeId.isNotEmpty)
        _row(
          '继续$activeLabel',
          () => _context(activeId, activeLabel),
          icon: Icons.layers_outlined,
        ),
      if (attention.isNotEmpty) ...[
        _row(
          '待处理',
          () => _push(_Destination(_PageKind.attention, 'attention', '待处理')),
          detail:
              '${attention.length}${feeds[attentionProjection]?.hasMore == true ? '+' : ''} 项需要查看',
          icon: Icons.inbox_outlined,
        ),
        ...attention.take(2),
      ],
      ..._feedStatus(attentionProjection),
      _section('${now.month}月${now.day}日的记录'),
      ...status,
      ...records,
      if (records.isEmpty && status.isEmpty)
        _row('记下第一条', _capture, icon: Icons.edit_outlined),
      if (_rows('sys/timeline').lastOrNull?['at_ms'] case final int ms)
        if (DateUtils.isSameDay(now, DateTime.fromMillisecondsSinceEpoch(ms)))
          _more('sys/timeline'),
    ]);
  }

  Widget _contexts({bool archive = false}) {
    final all = contexts;
    final ids = {
      if (all.containsKey(activeId)) activeId,
      ...recentContexts.where(all.containsKey),
      ...all.keys,
    }.where((id) => archived.contains(id) == archive);
    return _list([
      if (!archive &&
          live.isLive &&
          live.schemas.any((s) => s['id'] == 'std/context@1'))
        _row('新建情景', _newContext, icon: Icons.create_new_folder_outlined),
      ..._feedStatus(contextProjection),
      for (final id in ids)
        _row(
          all[id]!,
          () => _context(id, all[id]!),
          detail: id == activeId ? '当前录入情景' : null,
          icon: Icons.folder_outlined,
          trailing: PopupMenuButton<String>(
            tooltip: '情景操作',
            onSelected: (command) {
              if (command == 'active') {
                _activate(id, all[id]!);
                return;
              }
              if (!archive && activeId == id) _activate(id, all[id]!);
              setState(() {
                if (archive) {
                  archived.remove(id);
                } else {
                  archived.add(id);
                }
                _save('archive', archived);
              });
            },
            itemBuilder: (_) => [
              if (!archive)
                PopupMenuItem(
                  value: 'active',
                  child: Text(id == activeId ? '结束录入情景' : '设为录入情景'),
                ),
              PopupMenuItem(
                value: 'archive',
                child: Text(archive ? '移回情景列表' : '在本机归档'),
              ),
            ],
          ),
        ),
      if (!archive && all.keys.any(archived.contains))
        _row(
          '已归档',
          () => _push(_Destination(_PageKind.archive, 'archive', '已归档')),
          icon: Icons.archive_outlined,
        ),
      if (all.isEmpty && _feedStatus(contextProjection).isEmpty)
        ListTile(
          title: Text(
            live.isLive && !live.projections.contains(contextProjection)
                ? '当前库尚未提供情景目录'
                : '还没有情景',
          ),
        ),
      _more(contextProjection),
    ]);
  }

  Future<void> _newContext() async {
    final backend = live.backend;
    var name = '';
    final result = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('新建情景'),
        content: TextField(
          autofocus: true,
          decoration: const InputDecoration(labelText: '名称'),
          onChanged: (s) => name = s,
          onSubmitted: (s) => Navigator.pop(ctx, s),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: const Text('取消'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(ctx, name),
            child: const Text('创建'),
          ),
        ],
      ),
    );
    if (!mounted ||
        backend == null ||
        result == null ||
        result.trim().isEmpty) {
      return;
    }
    try {
      final id = await backend.createEntity('std/context@1', {
        'title': result.trim(),
      });
      if (mounted) _context(id, result.trim());
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('$e')));
      }
    }
  }

  Widget _browse() {
    final query = search.text.trim().toLowerCase();
    final all = directory
        .where((e) => '${e.title} ${e.id}'.toLowerCase().contains(query))
        .toList();
    Widget tile(DirectoryItem e) => _row(
      e.title,
      () => _tool(e.id),
      icon: e.icon,
      trailing: IconButton(
        tooltip: pinned.contains(e.id) ? '取消固定' : '固定',
        icon: Icon(
          pinned.contains(e.id) ? Icons.push_pin : Icons.push_pin_outlined,
        ),
        onPressed: () => setState(() {
          if (!pinned.remove(e.id)) pinned.add(e.id);
          _save('pins', pinned);
        }),
      ),
    );
    final favorites = all.where((e) => pinned.contains(e.id)).toList();
    final latest = [
      for (final id in recent)
        ...all.where((e) => e.id == id && !pinned.contains(id)),
    ];
    return _list([
      Padding(
        padding: const EdgeInsets.all(12),
        child: widget.apple
            ? CupertinoSearchTextField(
                controller: search,
                focusNode: searchFocus,
                placeholder: '搜索工具和视图',
                onChanged: (_) => setState(() {}),
              )
            : TextField(
                controller: search,
                focusNode: searchFocus,
                onChanged: (_) => setState(() {}),
                decoration: const InputDecoration(
                  prefixIcon: Icon(Icons.search),
                  hintText: '搜索工具和视图',
                ),
              ),
      ),
      if (query.isEmpty && favorites.isNotEmpty) ...[
        _section('已固定'),
        ...favorites.map(tile),
      ],
      if (query.isEmpty && latest.isNotEmpty) ...[
        _section('最近使用'),
        ...latest.take(4).map(tile),
      ],
      _section(query.isEmpty ? '全部工具和视图' : '搜索结果'),
      ...all.map(tile),
      if (all.isEmpty)
        ListTile(title: Text(query.isEmpty ? '当前库没有可用视图' : '没有匹配的工具或视图')),
    ]);
  }

  Future<void> _capture([String? contextId]) async {
    final result = await showModalBottomSheet<String>(
      context: navigators[tab]!.currentContext!,
      isScrollControlled: true,
      useSafeArea: true,
      builder: (ctx) => MobileCaptureSheet(
        controller: captureDraft,
        session: live,
        demo: demo,
        contexts: {if (activeId.isNotEmpty) activeId: activeLabel, ...contexts},
        initialContext: contextId ?? activeId,
      ),
    );
    if (mounted && result != null) {
      _push(
        _Destination(_PageKind.terminal, result, contexts[result] ?? '场景终端'),
      );
    }
  }

  Page<void> _page(Object key, Widget child) => widget.apple
      ? CupertinoPage(key: ValueKey(key), child: child)
      : MaterialPage(key: ValueKey(key), child: child);
  Widget _screen(_Tab owner, [_Destination? p]) {
    Widget body;
    Widget? action;
    if (p == null) {
      body =
          live.isLive &&
              (live.connecting || live.error != null || live.backend == null)
          ? LiveHostStage(
              session: live,
              onOpenSettings: widget.onSettings,
              onSwitchToDemo: () => live.switchMode(BackendMode.demo),
            )
          : switch (owner) {
              _Tab.today => _today(),
              _Tab.contexts => _contexts(),
              _Tab.browse => _browse(),
            };
    } else if (p.kind == _PageKind.archive) {
      body = _contexts(archive: true);
    } else if (p.kind == _PageKind.attention) {
      body = _list([
        ..._attentionItems(),
        ..._feedStatus(attentionProjection),
        _more(attentionProjection),
      ]);
    } else if (p.kind == _PageKind.terminal) {
      body = LiveSceneTerminal(
        session: live,
        sceneId: p.id,
        sceneTitle: p.title,
        onOpenEntity: _entity,
        ai: widget.ai,
        onSettings: widget.onAiSettings,
      );
    } else if (!live.isLive) {
      final scene = demo.scenes.where((s) => s.id == p.id).firstOrNull;
      if (scene != null && scene.lenses.length > 1) {
        action = PopupMenuButton<String>(
          tooltip: '切换视角',
          onSelected: (id) => demo.setLens(scene.id, id),
          itemBuilder: (_) => [
            for (final l in scene.lenses)
              PopupMenuItem(value: l.id, child: Text(l.label)),
          ],
        );
      }
      body = DemoPageNavigation(
        openScene: _tool,
        openEntity: _entity,
        child: SceneStage(
          state: demo,
          sceneId: scene?.id ?? 'home',
          entityId: p.kind == _PageKind.entity ? p.id : null,
          onQuickCapture: () =>
              _capture(scene?.isContext == true ? scene!.id : null),
        ),
      );
    } else if (p.kind == _PageKind.entity) {
      body = LiveEntityPageView(
        key: ValueKey(p.id),
        onTitle: (title) {
          if (mounted && p.title != title) setState(() => p.title = title);
        },
        backend: live.backend!,
        entityId: p.id,
        catalog: live.catalog,
        onOpenEntity: _entity,
      );
    } else {
      final page = live.pageById(p.id);
      if (page != null) p.title = page.title;
      body = page == null
          ? const Center(child: Text('页面已从目录移除'))
          : _MobileProjection(
              key: ValueKey((live.backend, page.id, page.projection)),
              session: live,
              page: page,
              onOpen: _entity,
            );
    }
    final title = p?.title ?? owner.label;
    final captureContext = p != null && contexts.containsKey(p.id)
        ? p.id
        : null;
    void compose() => _capture(captureContext);
    final actions = <Widget>[
      ?action,
      if (widget.apple && p?.kind != _PageKind.terminal)
        IconButton(
          tooltip: '记一条',
          icon: const Icon(CupertinoIcons.square_pencil),
          onPressed: compose,
        ),
      if (p == null)
        IconButton(
          tooltip: '设置',
          icon: Icon(
            widget.apple ? CupertinoIcons.gear : Icons.settings_outlined,
          ),
          onPressed: widget.onSettings,
        ),
    ];
    return Scaffold(
      appBar: widget.apple
          ? CupertinoNavigationBar(
              transitionBetweenRoutes: false,
              middle: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
              trailing: Row(mainAxisSize: MainAxisSize.min, children: actions),
            )
          : AppBar(title: Text(title), actions: actions),
      body: body,
      floatingActionButton: widget.apple || p?.kind == _PageKind.terminal
          ? null
          : FloatingActionButton(
              heroTag: null,
              tooltip: '记一条',
              onPressed: compose,
              child: const Icon(Icons.edit_outlined),
            ),
    );
  }

  void _focusBrowse() {
    setState(() {
      tab = _Tab.browse;
      paths[tab]!.clear();
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) searchFocus.requestFocus();
    });
  }

  @override
  Widget build(BuildContext context) {
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final children = [
      for (final t in _Tab.values)
        NavigatorPopHandler<Object?>(
          enabled: t == tab,
          onPopWithResult: (result) {
            if (t == tab) navigators[t]!.currentState?.maybePop();
          },
          child: Navigator(
            key: navigators[t],
            pages: [
              _page(t, _screen(t)),
              for (final p in paths[t]!) _page(p, _screen(t, p)),
            ],
            onDidRemovePage: (page) {
              final key = page.key;
              if (key is ValueKey && paths[t]!.contains(key.value)) {
                setState(() => paths[t]!.remove(key.value));
              }
            },
          ),
        ),
    ];
    void select(int i) => setState(() => tab = _Tab.values[i]);
    final body = CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyK, meta: true):
            _focusBrowse,
        const SingleActivator(LogicalKeyboardKey.keyK, control: true):
            _focusBrowse,
      },
      child: Focus(
        autofocus: true,
        child: IndexedStack(index: tab.index, children: children),
      ),
    );
    if (wide && widget.apple) {
      return Scaffold(
        body: SafeArea(
          child: Row(
            children: [
              SizedBox(
                width: 168,
                child: ListView(
                  padding: const EdgeInsets.symmetric(
                    vertical: 12,
                    horizontal: 8,
                  ),
                  children: [
                    for (final t in _Tab.values)
                      ListTile(
                        selected: tab == t,
                        selectedTileColor: CupertinoColors.systemFill
                            .resolveFrom(context),
                        shape: RoundedRectangleBorder(
                          borderRadius: BorderRadius.circular(10),
                        ),
                        leading: Icon(t.appleIcon),
                        title: Text(t.label),
                        onTap: () => select(t.index),
                      ),
                  ],
                ),
              ),
              const VerticalDivider(width: 1),
              Expanded(child: body),
            ],
          ),
        ),
      );
    }
    if (wide) {
      return Scaffold(
        body: SafeArea(
          child: Row(
            children: [
              NavigationRail(
                labelType: MediaQuery.sizeOf(context).width >= 1080
                    ? NavigationRailLabelType.none
                    : NavigationRailLabelType.all,
                extended: MediaQuery.sizeOf(context).width >= 1080,
                selectedIndex: tab.index,
                onDestinationSelected: select,
                destinations: [
                  for (final t in _Tab.values)
                    NavigationRailDestination(
                      icon: Icon(widget.apple ? t.appleIcon : t.icon),
                      label: Text(t.label),
                    ),
                ],
              ),
              const VerticalDivider(width: 1),
              Expanded(child: body),
            ],
          ),
        ),
      );
    }
    return Scaffold(
      body: body,
      bottomNavigationBar: widget.apple
          ? SafeArea(
              top: false,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(18, 0, 18, 8),
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(28),
                  child: CupertinoTabBar(
                    currentIndex: tab.index,
                    onTap: select,
                    items: [
                      for (final t in _Tab.values)
                        BottomNavigationBarItem(
                          icon: Icon(t.appleIcon),
                          label: t.label,
                        ),
                    ],
                  ),
                ),
              ),
            )
          : NavigationBar(
              selectedIndex: tab.index,
              onDestinationSelected: select,
              destinations: [
                for (final t in _Tab.values)
                  NavigationDestination(icon: Icon(t.icon), label: t.label),
              ],
            ),
    );
  }
}

class _MobileProjection extends StatefulWidget {
  const _MobileProjection({
    super.key,
    required this.session,
    required this.page,
    required this.onOpen,
  });
  final LiveSessionController session;
  final WorkspacePage page;
  final ValueChanged<String> onOpen;
  @override
  State<_MobileProjection> createState() => _MobileProjectionState();
}

class _MobileProjectionState extends State<_MobileProjection> {
  late final store = RangeStore(
    backend: widget.session.backend!,
    projection: widget.page.projection,
  )..start();
  final choice = SavedViewChoice();
  @override
  void initState() {
    super.initState();
    choice.bind(
      widget.session.projections.contains('synap.settings/view_preferences')
          ? widget.session.backend
          : null,
      'layout/${widget.page.id}',
    );
  }

  @override
  void dispose() {
    store.dispose();
    choice.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: Listenable.merge([store, choice]),
    builder: (_, _) => Column(
      children: [
        Align(
          alignment: Alignment.centerRight,
          child: HostLensMenu(value: choice.value, onChanged: choice.select),
        ),
        Expanded(
          child: LiveProjectionView(
            page: widget.page,
            session: widget.session,
            store: store,
            projection: widget.page.projection,
            lens: choice.value ?? 'row',
            onLensChanged: choice.select,
            onOpenEntity: widget.onOpen,
            showHeading: false,
          ),
        ),
      ],
    ),
  );
}
