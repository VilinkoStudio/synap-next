import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/ai_controller.dart';
import '../backend/demo_preset.dart';
import '../backend/live_session.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import 'live_terminal.dart';
import 'mobile_capture_sheet.dart';
import 'sync_presence.dart';
import 'workspace_directory.dart';

class MobileWorkspace extends StatefulWidget {
  const MobileWorkspace({
    super.key,
    required this.session,
    required this.ai,
    required this.apple,
    required this.onSettings,
    required this.onAiSettings,
    this.onSyncSettings,
  });
  final LiveSessionController session;
  final AiController ai;
  final bool apple;
  final VoidCallback onSettings, onAiSettings;
  final VoidCallback? onSyncSettings;
  @override
  State<MobileWorkspace> createState() => _MobileWorkspaceState();
}

class _MobileWorkspaceState extends State<MobileWorkspace> {
  final _nav = GlobalKey<NavigatorState>();
  final search = TextEditingController();
  final searchFocus = FocusNode();
  final captureDraft = TextEditingController();
  bool _cover = true;
  String? _titledFor;
  String _entityTitle = '';

  LiveSessionController get live => widget.session;
  WorkspaceController get workspace => live.workspace;

  @override
  void dispose() {
    searchFocus.dispose();
    search.dispose();
    captureDraft.dispose();
    super.dispose();
  }

  bool _narrow(BuildContext context) =>
      MediaQuery.sizeOf(context).width < SynapBreakpoints.twoPane;

  void _onTitle(String title) {
    final id = workspace.currentEntityId ?? workspace.currentPage?.entityId;
    if (!mounted || id == null || (_titledFor == id && _entityTitle == title)) {
      return;
    }
    setState(() {
      _titledFor = id;
      _entityTitle = title;
    });
  }

  String _stageTitle() {
    final page = workspace.currentPage;
    final entity = workspace.currentEntityId;
    if (entity != null) {
      return _titledFor == entity && _entityTitle.isNotEmpty
          ? _entityTitle
          : '记录';
    }
    if (page?.entityId != null &&
        _titledFor == page!.entityId &&
        _entityTitle.isNotEmpty) {
      return _entityTitle;
    }
    return page?.title ?? 'Synap';
  }

  void _popEntity() {
    final depth = workspace.entityStack.length;
    if (depth > 1) {
      workspace.popToDepth(depth - 2);
    } else {
      workspace.popToRoot();
    }
  }

  void _back(bool narrow) {
    if (workspace.entityStack.isNotEmpty) {
      _popEntity();
      return;
    }
    if (narrow) setState(() => _cover = true);
  }

  void _open(String id) {
    workspace.selectPage(id);
    searchFocus.unfocus();
    setState(() => _cover = false);
  }

  void _focusSearch() {
    setState(() => _cover = true);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) searchFocus.requestFocus();
    });
  }

  Future<void> _capture() async {
    String? initial;
    try {
      if (!_cover || !_narrow(context)) {
        initial = await workspace.resolveCaptureContext();
      }
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('$e')));
      }
      return;
    }
    if (!mounted) return;
    final page = workspace.currentPage;
    final result = await showModalBottomSheet<Object?>(
      context: context,
      isScrollControlled: true,
      useSafeArea: true,
      builder: (ctx) => MobileCaptureSheet(
        controller: captureDraft,
        session: live,
        initialContext: initial,
        initialLabel: page?.entityId == initial ? page?.title : null,
      ),
    );
    if (!mounted || result is! MobileTerminalRequest) return;
    final chosen = result.contextId;
    if (chosen != null && chosen.isNotEmpty) {
      final match = workspace.allPages
          .where((item) => item.entityId == chosen)
          .firstOrNull;
      if (match == null) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('这个情景还没有页面，请先在详情里固定它。')));
        return;
      }
      workspace.selectPage(match.id);
    }
    setState(() => _cover = false);
  }

  void _openSyncSettings() => (widget.onSyncSettings ?? widget.onSettings)();

  Page<void> _route(String name, Widget child) => widget.apple
      ? CupertinoPage(key: ValueKey(name), child: child)
      : MaterialPage(key: ValueKey(name), child: child);

  Widget _section(String text) => Padding(
    padding: const EdgeInsets.fromLTRB(16, 18, 16, 4),
    child: Text(text, style: Theme.of(context).textTheme.titleSmall),
  );

  Widget _searchField() => Padding(
    padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
    child: widget.apple
        ? CupertinoSearchTextField(
            controller: search,
            focusNode: searchFocus,
            placeholder: '搜索页面',
            onChanged: (_) => setState(() {}),
          )
        : TextField(
            controller: search,
            focusNode: searchFocus,
            onChanged: (_) => setState(() {}),
            decoration: const InputDecoration(
              prefixIcon: Icon(Icons.search),
              hintText: '搜索页面',
            ),
          ),
  );

  List<Widget> _directoryChildren() {
    final query = search.text.trim().toLowerCase();
    final searchField = _searchField();
    if (query.isNotEmpty) {
      final found = [
        for (final item in workspaceDirectory(workspace, includeHidden: true))
          if ('${item.title} ${item.id}'.toLowerCase().contains(query)) item,
      ];
      return [
        searchField,
        _section('搜索结果'),
        for (final item in found)
          SynapNavTile(
            icon: item.icon,
            label: item.title,
            selected: workspace.currentPage?.id == item.id,
            onTap: () => _open(item.id),
          ),
        if (found.isEmpty) const ListTile(title: Text('没有匹配的页面')),
      ];
    }
    final empty = workspace.pages.isEmpty && workspace.allPages.isEmpty;
    return [
      searchField,
      SyncPresenceEntry.browse(session: live, onOpenSync: _openSyncSettings),
      Padding(
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
        child: WorkspaceDirectoryActions(
          workspace: workspace,
          entityTitle: _titledFor == workspace.currentEntityId
              ? _entityTitle
              : null,
          labeled: true,
          onCreated: () => setState(() => _cover = false),
        ),
      ),
      WorkspacePageDirectory(workspace: workspace, onOpen: _open),
      if (empty)
        SizedBox(
          height: 480,
          child: LiveHostStage(
            session: live,
            onOpenSettings: widget.onSettings,
            onSeedDemo: _seedDemo,
          ),
        ),
    ];
  }

  Widget _directoryBody() {
    if (live.connecting || live.error != null || live.backend == null) {
      return LiveHostStage(
        session: live,
        onOpenSettings: widget.onSettings,
        onSeedDemo: _seedDemo,
      );
    }
    return ListView(
      padding: const EdgeInsets.only(bottom: 24),
      children: _directoryChildren(),
    );
  }

  Future<void> _seedDemo() async {
    final backend = live.backend;
    if (backend == null) return;
    try {
      await DemoPreset.seed(backend);
      await live.refreshCatalog();
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('载入演示失败：$e')));
      }
    }
  }

  Widget _stageBody() {
    final stage = LiveHostStage(
      showProjectionHeading: false,
      onEntityTitle: _onTitle,
      session: live,
      onOpenSettings: widget.onSettings,
      onSeedDemo: _seedDemo,
    );
    if (live.backend == null) return stage;
    return LiveSceneTerminal(
      key: ValueKey(live.backend),
      session: live,
      ai: widget.ai,
      stage: stage,
      onSettings: widget.onAiSettings,
    );
  }

  List<Widget> _actions({required bool capture}) => [
    if (capture)
      IconButton(
        tooltip: '记一条',
        icon: Icon(
          widget.apple ? CupertinoIcons.square_pencil : Icons.edit_outlined,
        ),
        onPressed: live.backend == null ? null : _capture,
      ),
    if (workspace.currentEntityId != null)
      IconButton(
        tooltip: '固定当前记录',
        icon: const Icon(Icons.push_pin_outlined),
        onPressed: () => pinWorkspaceEntity(
          context,
          workspace,
          title: _titledFor == workspace.currentEntityId ? _entityTitle : null,
        ),
      ),
    IconButton(
      tooltip: '设置',
      icon: Icon(widget.apple ? CupertinoIcons.gear : Icons.settings_outlined),
      onPressed: widget.onSettings,
    ),
  ];

  PreferredSizeWidget _bar(
    String title, {
    bool back = false,
    bool capture = false,
    required bool narrow,
  }) {
    final leading = back
        ? IconButton(
            tooltip: '返回',
            icon: Icon(widget.apple ? CupertinoIcons.back : Icons.arrow_back),
            onPressed: () => _back(narrow),
          )
        : null;
    final actions = _actions(capture: capture);
    if (widget.apple) {
      return CupertinoNavigationBar(
        transitionBetweenRoutes: false,
        automaticallyImplyLeading: false,
        leading: leading,
        middle: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
        trailing: Row(mainAxisSize: MainAxisSize.min, children: actions),
      );
    }
    return AppBar(leading: leading, title: Text(title), actions: actions);
  }

  Widget _directoryScaffold(bool narrow) {
    return Scaffold(
      appBar: _bar('目录', capture: widget.apple, narrow: narrow),
      body: _directoryBody(),
      floatingActionButton: widget.apple || live.backend == null
          ? null
          : FloatingActionButton(
              heroTag: null,
              tooltip: '记一条',
              onPressed: _capture,
              child: const Icon(Icons.edit_outlined),
            ),
    );
  }

  Widget _stageScaffold(bool narrow) {
    final showBack = workspace.entityStack.isNotEmpty || narrow;
    return PopScope(
      canPop: workspace.entityStack.isEmpty,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _popEntity();
      },
      child: Scaffold(
        appBar: _bar(
          _stageTitle(),
          back: showBack,
          capture: true,
          narrow: narrow,
        ),
        body: _stageBody(),
      ),
    );
  }

  Widget _narrowBody() {
    return Navigator(
      key: _nav,
      pages: [
        _route('directory', _directoryScaffold(true)),
        if (!_cover) _route('stage', _stageScaffold(true)),
      ],
      onDidRemovePage: (page) {
        if (page.key == const ValueKey('stage') && !_cover) {
          setState(() => _cover = true);
        }
      },
    );
  }

  Widget _wideBody() {
    return Row(
      children: [
        SizedBox(width: 288, child: _directoryScaffold(false)),
        const VerticalDivider(width: 1),
        Expanded(child: _stageScaffold(false)),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: live,
      builder: (context, _) {
        final narrow = _narrow(context);
        return CallbackShortcuts(
          bindings: {
            const SingleActivator(LogicalKeyboardKey.keyK, meta: true):
                _focusSearch,
            const SingleActivator(LogicalKeyboardKey.keyK, control: true):
                _focusSearch,
          },
          child: Focus(
            autofocus: true,
            child: narrow ? _narrowBody() : _wideBody(),
          ),
        );
      },
    );
  }
}
