import 'package:flutter/cupertino.dart';
import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/ai_controller.dart';
import '../backend/demo_preset.dart';
import '../backend/live_session.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import 'live_terminal.dart';
import 'capture_destination.dart';
import 'mobile_capture_sheet.dart';
import 'scrolled_title.dart';
import 'workspace_directory.dart';
import 'workspace_switcher.dart';

class MobileWorkspace extends StatefulWidget {
  const MobileWorkspace({
    super.key,
    required this.session,
    required this.ai,
    required this.apple,
    required this.onSettings,
    required this.onAiSettings,
    this.onWorkspaceSettings,
  });
  final LiveSessionController session;
  final AiController ai;
  final bool apple;
  final VoidCallback onSettings, onAiSettings;
  final VoidCallback? onWorkspaceSettings;
  @override
  State<MobileWorkspace> createState() => _MobileWorkspaceState();
}

class _MobileWorkspaceState extends State<MobileWorkspace> {
  final _nav = GlobalKey<NavigatorState>();
  final search = TextEditingController();
  final searchFocus = FocusNode();
  final captureDraft = TextEditingController();
  final _drafts = <String, String>{};
  bool _cover = true;
  bool _capturing = false;
  int? _draftGeneration;
  Object? _draftBackend;
  String? _titledFor;
  String _entityTitle = '';
  ({String id, Object backend, int generation, String? into})? _saved;

  LiveSessionController get live => widget.session;
  WorkspaceController get workspace => live.workspace;
  WorkspaceViewport get viewport => workspace.viewport;

  @override
  void initState() {
    super.initState();
    live.addListener(_syncVault);
    _draftGeneration = live.generation;
    _draftBackend = live.backend;
  }

  @override
  void didUpdateWidget(MobileWorkspace oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.session != widget.session) {
      oldWidget.session.removeListener(_syncVault);
      live.addListener(_syncVault);
      _clearVaultDrafts();
    }
  }

  @override
  void dispose() {
    live.removeListener(_syncVault);
    searchFocus.dispose();
    search.dispose();
    captureDraft.dispose();
    _pastTitle.dispose();
    super.dispose();
  }

  void _syncVault() {
    if (live.generation == _draftGeneration &&
        identical(live.backend, _draftBackend)) {
      return;
    }
    _clearVaultDrafts();
  }

  void _clearVaultDrafts() {
    _draftGeneration = live.generation;
    _draftBackend = live.backend;
    _drafts.clear();
    captureDraft.clear();
    _saved = null;
  }

  String _draftKey({required bool narrow}) {
    if (_cover && narrow) return 'directory';
    final page = viewport.currentPage?.id ?? '';
    final entity = viewport.currentEntityId;
    return entity == null ? 'page:$page' : 'page:$page/entity:$entity';
  }

  void _storeDraft(String key) {
    final text = captureDraft.text;
    if (text.isEmpty) {
      _drafts.remove(key);
    } else {
      _drafts[key] = text;
    }
  }

  bool _narrow(BuildContext context) =>
      MediaQuery.sizeOf(context).width < SynapBreakpoints.twoPane;

  void _onTitle(String title) {
    final id = viewport.currentEntityId ?? viewport.currentPage?.entityId;
    if (!mounted || id == null || (_titledFor == id && _entityTitle == title)) {
      return;
    }
    setState(() {
      _titledFor = id;
      _entityTitle = title;
    });
  }

  String _stageTitle() {
    final page = viewport.currentPage;
    final entity = viewport.currentEntityId;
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

  ValueNotifier<bool> _pastTitle = ValueNotifier(false);
  (String?, String?)? _titlePage;

  void _popEntity() {
    final depth = viewport.entityStack.length;
    if (depth > 1) {
      viewport.popToDepth(depth - 2);
    } else {
      viewport.popToRoot();
    }
  }

  void _back(bool narrow) {
    if (viewport.entityStack.isNotEmpty) {
      _popEntity();
      return;
    }
    if (narrow) setState(() => _cover = true);
  }

  void _open(String id) {
    viewport.selectPage(id);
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
    if (_capturing || live.backend == null) return;
    _capturing = true;
    try {
      final backend = live.backend;
      final generation = live.generation;
      final narrow = _narrow(context);
      final origin = viewport.origin;
      final cover = _cover;
      final key = _draftKey(narrow: narrow);
      String? initial;
      try {
        if (!cover || !narrow) {
          initial = await viewport.resolveCaptureContext();
        }
      } catch (e) {
        if (mounted) {
          ScaffoldMessenger.of(
            context,
          ).showSnackBar(SnackBar(content: Text('$e')));
        }
        return;
      }
      if (!mounted || !origin.isCurrent || _cover != cover) {
        return;
      }
      final restored = _drafts[key] ?? '';
      captureDraft.value = TextEditingValue(
        text: restored,
        selection: TextSelection.collapsed(offset: restored.length),
      );
      final page = viewport.currentPage;
      final result = await showModalBottomSheet<Object?>(
        context: context,
        isScrollControlled: true,
        useSafeArea: true,
        builder: (ctx) => MobileCaptureSheet(
          controller: captureDraft,
          session: live,
          viewport: viewport,
          initialContext: initial,
          initialLabel: initial == null
              ? null
              : workspace.contextTitle(initial) ?? page?.title,
        ),
      );
      if (!mounted) return;
      if (live.generation != generation || !identical(live.backend, backend)) {
        captureDraft.clear();
        return;
      }
      if (result is MobileCaptureSaved && result.id.isNotEmpty) {
        _storeDraft(key);
        captureDraft.clear();
        setState(() {
          _saved = (
            id: result.id,
            backend: backend!,
            generation: generation,
            into: result.into,
          );
        });
        return;
      }
      _storeDraft(key);
      if (result is! MobileTerminalRequest) return;
      if (!origin.isCurrent) return;
      final chosen = result.contextId;
      if (chosen != null && chosen.isNotEmpty) {
        final match = workspace.allPages
            .where((item) => item.entityId == chosen)
            .firstOrNull;
        if (match == null) {
          ScaffoldMessenger.of(context).showSnackBar(
            const SnackBar(content: Text('这个情景还没有页面，请先在详情里把它添加到侧栏。')),
          );
          return;
        }
        if (viewport.currentPage?.id != match.id) {
          viewport.selectPage(match.id);
        }
      }
      setState(() => _cover = false);
    } finally {
      _capturing = false;
    }
  }

  void _openSaved() {
    final saved = _saved;
    if (saved == null) return;
    if (live.generation != saved.generation ||
        !identical(live.backend, saved.backend)) {
      setState(() => _saved = null);
      return;
    }
    viewport.openEntity(saved.id);
    setState(() {
      _saved = null;
      _cover = false;
    });
  }

  Widget _savedBar() {
    final saved = _saved;
    if (saved == null ||
        live.generation != saved.generation ||
        !identical(live.backend, saved.backend)) {
      return const SizedBox.shrink();
    }
    return Material(
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      child: SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 4, 4, 4),
          child: Row(
            children: [
              const Icon(Icons.check_circle_outline, size: 16),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  captureSavedLabel(saved.into),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              TextButton(onPressed: _openSaved, child: const Text('查看')),
              IconButton(
                tooltip: '收起保存提示',
                onPressed: () => setState(() => _saved = null),
                icon: const Icon(Icons.close, size: 16),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _withSaved(Widget body) => Column(
    children: [
      Expanded(child: body),
      _savedBar(),
    ],
  );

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
            selected: viewport.currentPage?.id == item.id,
            onTap: () => _open(item.id),
          ),
        if (found.isEmpty) const ListTile(title: Text('没有匹配的页面')),
      ];
    }
    final empty = workspace.pages.isEmpty && workspace.allPages.isEmpty;
    return [
      searchField,
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8),
        child: WorkspaceSwitcher(
          session: live,
          onManage: widget.onWorkspaceSettings ?? widget.onSettings,
        ),
      ),
      WorkspacePageDirectory(
        viewport: viewport,
        onOpen: _open,
        onCreated: () => setState(() => _cover = false),
      ),
      if (empty)
        SizedBox(
          height: 480,
          child: LiveHostStage(
            session: live,
            viewport: viewport,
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
        viewport: viewport,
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
      showProjectionHeading: true,
      onEntityTitle: _onTitle,
      session: live,
      viewport: viewport,
      onOpenSettings: widget.onSettings,
      onSeedDemo: _seedDemo,
    );
    if (live.backend == null) return stage;
    return LiveSceneTerminal(
      key: ValueKey(live.backend),
      session: live,
      viewport: viewport,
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
    if (viewport.currentEntityId != null)
      IconButton(
        tooltip: '将当前资料添加到侧栏',
        icon: const Icon(Icons.push_pin_outlined),
        onPressed: () => pinWorkspaceEntity(
          context,
          viewport,
          title: _titledFor == viewport.currentEntityId ? _entityTitle : null,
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
    ValueListenable<bool>? past,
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
    final text = Text(title, maxLines: 1, overflow: TextOverflow.ellipsis);
    final heading = past == null
        ? text
        : TitleWhenScrolled(past: past, child: text);
    if (widget.apple) {
      return CupertinoNavigationBar(
        transitionBetweenRoutes: false,
        automaticallyImplyLeading: false,
        leading: leading,
        middle: heading,
        trailing: Row(mainAxisSize: MainAxisSize.min, children: actions),
      );
    }
    return AppBar(leading: leading, title: heading, actions: actions);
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
    final showBack = viewport.entityStack.isNotEmpty || narrow;
    final page = (viewport.currentPage?.id, viewport.currentEntityId);
    if (page != _titlePage) {
      _titlePage = page;
      _pastTitle = replaceScrolledTitleNotifier(_pastTitle);
    }
    return PopScope(
      canPop: viewport.entityStack.isEmpty,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _popEntity();
      },
      child: Scaffold(
        appBar: _bar(
          _stageTitle(),
          past: _pastTitle,
          back: showBack,
          capture: true,
          narrow: narrow,
        ),
        body: ScrolledPastTitle(past: _pastTitle, child: _stageBody()),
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
            child: _withSaved(narrow ? _narrowBody() : _wideBody()),
          ),
        );
      },
    );
  }
}
