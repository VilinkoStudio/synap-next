import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/ai_controller.dart';
import '../backend/live_session.dart';
import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_logo.dart';
import '../design/synap_tokens.dart';
import '../scene/demo_scenes.dart';
import '../scene/live_host_views.dart';
import '../scene/host_containers.dart';
import '../scene/scene_model.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart' show shortId;
import 'connection_sheet.dart';
import 'desktop_search.dart';
import 'inspector_panel.dart';
import 'live_terminal.dart';
import 'mobile_workspace.dart';
import 'scene_terminal.dart';
import 'workspace_directory.dart';
import 'workspace_history.dart';

/// 桌面窗口放得下常驻侧栏的最小宽度。
const double kWideBreakpoint = 1080;

/// 手机和平板各有三个稳定目的地。桌面和浏览器共用投影目录。
class SynapAppShell extends StatefulWidget {
  const SynapAppShell({
    super.key,
    required this.state,
    required this.liveSession,
    required this.aiController,
    required this.styleController,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;
  final AiController aiController;
  final StyleController styleController;

  @override
  State<SynapAppShell> createState() => _SynapAppShellState();
}

class _SynapAppShellState extends State<SynapAppShell> {
  final GlobalKey<ScaffoldState> _scaffoldKey = GlobalKey<ScaffoldState>();
  bool _sidebarExpanded = true;
  (Object?, String?, String)? _entityHeading;

  static const _chrome = MethodChannel('synap/window');
  bool _nativeHeader = false;
  bool _searchVisible = false;
  String _lastChrome = '';
  WorkspaceRouter? _router;
  Uri? _pendingLocation;
  bool _firstLocation = true;
  @override
  void initState() {
    super.initState();
    // Linux 走自绘顶栏，不接原生 header（见 linux/runner/my_application.cc）；
    // 窗口通道只在 macOS / Windows 上注册。
    if (!kIsWeb &&
        {
          TargetPlatform.macOS,
          TargetPlatform.windows,
        }.contains(defaultTargetPlatform)) {
      _chrome.setMethodCallHandler((call) async {
        if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
        switch (call.method) {
          case 'sidebar':
            _toggleSidebar();
            break;
          case 'back':
            _back();
            break;
          case 'search':
            _openSearch();
            break;
          case 'settings':
            _openSettings();
            break;
          case 'capture':
            _newRecord();
            break;
          case 'inspector':
            _inspector();
            break;
          case 'lens':
            _setLens(call.arguments as String);
            break;
        }
      });
      _attachWindow();
    }
  }

  Future<void> _attachWindow() async {
    try {
      final native = await _chrome.invokeMethod<bool>('attach') ?? false;
      if (mounted && native) setState(() => _nativeHeader = true);
    } on MissingPluginException {
      /* Embedded views use the Flutter toolbar. */
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (kIsWeb && _router == null) {
      _router = Router.of(context).routerDelegate as WorkspaceRouter;
      _pendingLocation = _router!.incoming;
      _router!.onNavigate = _incomingLocation;
    }
  }

  void _incomingLocation(Uri uri) {
    if (mounted) setState(() => _pendingLocation = uri);
  }

  @override
  void dispose() {
    _router?.onNavigate = null;
    if (!kIsWeb) _chrome.setMethodCallHandler(null);
    super.dispose();
  }

  void _toggleSidebar() {
    if (MediaQuery.sizeOf(context).width >= kWideBreakpoint) {
      setState(() => _sidebarExpanded = !_sidebarExpanded);
    } else {
      _scaffoldKey.currentState?.openDrawer();
    }
  }

  void _inspector() {
    if (widget.liveSession.isLive) return;
    if (MediaQuery.sizeOf(context).width >= kWideBreakpoint) {
      widget.state.toggleInspector();
    } else {
      _scaffoldKey.currentState?.openEndDrawer();
    }
  }

  void _back() {
    final live = widget.liveSession;
    final state = widget.state;
    final depth = live.isLive
        ? live.entityStack.length
        : state.entityStack.length;
    if (depth > 1) {
      (live.isLive ? live.popToDepth : state.popToDepth)(depth - 2);
    } else {
      (live.isLive ? live.popToRoot : state.popToSceneRoot)();
    }
  }

  void _setLens(String id) {
    final live = widget.liveSession;
    if (live.isLive) {
      live.setProjectionLens(id);
    } else {
      widget.state.setLens(widget.state.activeSceneId, id);
    }
  }

  void _openSearch() => setState(() => _searchVisible = !_searchVisible);
  void _newRecord() async {
    final live = widget.liveSession;
    if (!live.isLive) {
      await showModalBottomSheet<void>(
        context: context,
        isScrollControlled: true,
        builder: (ctx) => Padding(
          padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(ctx).bottom),
          child: SceneTerminalDock(state: widget.state, liveSession: live),
        ),
      );
      return;
    }
    final backend = live.backend;
    if (backend == null) return;
    final id = await openCreateForm(context, backend, live.catalog);
    if (mounted && id != null && identical(live.backend, backend)) {
      live.openEntity(id);
    }
  }

  void _syncHistory() {
    if (!kIsWeb) return;
    final live = widget.liveSession;
    if (live.isLive && (live.catalog == null || live.connecting)) return;
    final state = widget.state;
    final uri = _pendingLocation;
    _pendingLocation = null;
    if (uri != null && uri.path == '/workspace') {
      final requested = uri.queryParameters['view'];
      final view = live.isLive
          ? (live.pageById(requested) ??
                    live.pages
                        .where((p) => p.projection == requested)
                        .firstOrNull)
                ?.id
          : requested;
      if (workspaceDirectory(state, live).any((e) => e.id == view)) {
        (live.isLive ? live.selectView : state.selectScene)(view!);
        for (final id in uri.queryParametersAll['record'] ?? <String>[]) {
          if (live.isLive || state.entityById(id) != null) {
            (live.isLive ? live.openEntity : state.openEntity)(id);
          }
        }
      }
    }
    final view = live.isLive ? live.activeView : state.activeSceneId;
    if (view == null) return;
    final stack = live.isLive ? live.entityStack : state.entityStack;
    final current = Uri(
      path: '/workspace',
      queryParameters: {'view': view, if (stack.isNotEmpty) 'record': stack},
    );
    if (_firstLocation || uri != null) {
      Router.neglect(context, () => _router!.publish(current));
    } else {
      _router!.publish(current);
    }
    _firstLocation = false;
  }

  void _syncChrome() {
    if (!mounted) return;
    _syncHistory();
    if (!_nativeHeader) return;
    final live = widget.liveSession;
    final state = widget.state;
    final entity = live.isLive
        ? live.currentEntityId
        : state.currentPageEntity?.id;
    final scene = state.activeScene;
    final loaded = _entityHeading;
    final entityTitle =
        loaded != null &&
            identical(loaded.$1, live.backend) &&
            loaded.$2 == entity
        ? loaded.$3
        : '记录 ${shortId(entity ?? '')}';
    final title = live.isLive
        ? (entity != null
              ? entityTitle
              : (live.pageById(live.activeView)?.title ?? 'Synap'))
        : state.currentPageEntity?.title ?? scene.title;
    final lenses = <String, String>{
      if (entity == null && live.isLive && live.activeView != null)
        for (final lens in HostLens.values) lens.name: lens.label,
      if (entity == null && !live.isLive && scene.lenses.length > 1)
        for (final l in scene.lenses) l.id: l.label,
    };
    final data = {
      'title': title,
      'back': entity != null,
      'lenses': lenses,
      'lensOrder': lenses.keys.toList(),
      'lens': live.isLive ? live.projectionLens : state.activeLensFor(scene.id),
      'inspection': !live.isLive,
    };
    final fingerprint = jsonEncode(data);
    if (_lastChrome == fingerprint) return;
    _lastChrome = fingerprint;
    _chrome.invokeMethod<void>('update', data);
  }

  void _openSettings([SettingsTab initialTab = SettingsTab.appearance]) {
    showWorkspaceSettingsDialog(
      context,
      styleController: widget.styleController,
      state: widget.state,
      liveSession: widget.liveSession,
      aiController: widget.aiController,
      initialTab: initialTab,
    );
  }

  Widget _liveStage(LiveSessionController session) {
    final id = session.currentEntityId;
    final backend = session.backend;
    final stage = LiveHostStage(
      showProjectionHeading: false,
      onEntityTitle: (title) {
        if (mounted &&
            session.currentEntityId == id &&
            identical(backend, session.backend)) {
          final heading = (backend, id, title);
          if (_entityHeading != heading) {
            setState(() => _entityHeading = heading);
          }
        }
      },
      session: session,
      onOpenSettings: () => _openSettings(SettingsTab.connection),
      onSwitchToDemo: () => session.switchMode(BackendMode.demo),
    );
    if (session.mode != BackendMode.localFfi || session.backend == null) {
      return stage;
    }
    return LiveSceneTerminal(
      key: ValueKey((
        session.backend,
        session.currentEntityId,
        session.activeView,
      )),
      session: session,
      ai: widget.aiController,
      stage: stage,
      onSettings: () => _openSettings(SettingsTab.ai),
    );
  }

  @override
  Widget build(BuildContext context) {
    final mobile = !kIsWeb &&
        (defaultTargetPlatform == TargetPlatform.iOS || defaultTargetPlatform == TargetPlatform.android);
    return CallbackShortcuts(
      bindings: {
        if (!kIsWeb && defaultTargetPlatform == TargetPlatform.linux)
          const SingleActivator(LogicalKeyboardKey.keyF, control: true):
              _openSearch,
        const SingleActivator(LogicalKeyboardKey.keyK, meta: true): _openSearch,
        const SingleActivator(LogicalKeyboardKey.keyK, control: true):
            _openSearch,
      },
      child: Focus(
        autofocus: true,
        child: ListenableBuilder(
          listenable: Listenable.merge([
            widget.state,
            widget.liveSession,
            if (mobile) widget.aiController,
            widget.styleController,
          ]),
          builder: (context, _) {
            return LayoutBuilder(
              builder: (context, constraints) {
                final width = constraints.maxWidth;
                final isWide = width >= kWideBreakpoint;
                if (mobile) {
                  final session = widget.liveSession;
                  return MobileWorkspace(
                    key: ValueKey((
                      session.mode,
                      session.backend,
                      session.nodeUrl,
                      session.localVaultDir,
                    )),
                    state: widget.state,
                    session: session,
                    ai: widget.aiController,
                    apple:
                        widget.styleController.effectiveStyle ==
                        PlatformStyle.apple,
                    onSettings: _openSettings,
                    onAiSettings: () => _openSettings(SettingsTab.ai),
                  );
                }
                WidgetsBinding.instance.addPostFrameCallback(
                  (_) => _syncChrome(),
                );
                return _buildDesktopShell(context, isWide: isWide);
              },
            );
          },
        ),
      ),
    );
  }

  /// 桌面 / 平板宽屏壳：左场景栏 + 顶栏 + 主画布 + 右侧上下文面板。
  Widget _buildDesktopShell(BuildContext context, {required bool isWide}) {
    final t = SynapTokens.of(context);
    final live = widget.liveSession.isLive;
    final showPermanentSidebar = isWide && _sidebarExpanded;
    final showInlineInspector = !live && isWide && widget.state.inspectorOpen;

    return Scaffold(
      key: _scaffoldKey,
      backgroundColor: t.canvasBg,
      drawer: showPermanentSidebar
          ? null
          : Drawer(
              width: 268,
              backgroundColor: t.sidebarBg,
              surfaceTintColor: Colors.transparent,
              child: SafeArea(
                child: _SceneSidebar(
                  state: widget.state,
                  liveSession: widget.liveSession,
                  styleController: widget.styleController,
                  onSelectScene: (id) {
                    if (live) {
                      widget.liveSession.selectView(id);
                    } else {
                      widget.state.selectScene(id);
                    }
                    Navigator.of(context).pop();
                  },
                  onOpenSettings: ([tab = SettingsTab.appearance]) {
                    Navigator.of(context).pop();
                    _openSettings(tab);
                  },
                ),
              ),
            ),
      endDrawer: (live || showInlineInspector)
          ? null
          : Drawer(
              width: 320,
              backgroundColor: t.sidebarBg,
              surfaceTintColor: Colors.transparent,
              child: SafeArea(
                child: InspectorPanel(
                  state: widget.state,
                  onClose: () => Navigator.of(context).pop(),
                ),
              ),
            ),
      body: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (showPermanentSidebar) ...[
            SizedBox(
              width: 248,
              child: _SceneSidebar(
                state: widget.state,
                liveSession: widget.liveSession,
                styleController: widget.styleController,
                onSelectScene: live
                    ? widget.liveSession.selectView
                    : widget.state.selectScene,
                onOpenSettings: _openSettings,
              ),
            ),
            const SynapDivider(vertical: true, pane: true),
          ],
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (!_nativeHeader ||
                    defaultTargetPlatform == TargetPlatform.windows)
                  _HeaderChrome(
                    nativeCommands: _nativeHeader,
                    entityHeading:
                        _entityHeading?.$2 == widget.liveSession.currentEntityId
                        ? _entityHeading?.$3
                        : null,
                    state: widget.state,
                    liveSession: widget.liveSession,
                    sidebarVisible: showPermanentSidebar,
                    onToggleSidebar: _toggleSidebar,
                    onToggleInspector: _inspector,
                    onSearch: _openSearch,
                    onBack: _back,
                  ),
                if (_searchVisible)
                  ConstrainedBox(
                    constraints: BoxConstraints(
                      maxHeight: MediaQuery.sizeOf(context).height * .46,
                    ),
                    child: SingleChildScrollView(
                      child: WorkspaceSearch(
                        items: workspaceDirectory(
                          widget.state,
                          widget.liveSession,
                        ),
                        onClose: _openSearch,
                        onOpen: (id) {
                          (live
                              ? widget.liveSession.selectView
                              : widget.state.selectScene)(id);
                          setState(() => _searchVisible = false);
                        },
                      ),
                    ),
                  ),
                if (!_nativeHeader && !t.flatHeaderBar) const SynapDivider(),
                Expanded(
                  child: live
                      ? _liveStage(widget.liveSession)
                      : SceneStage(
                          state: widget.state,
                          onQuickCapture: _newRecord,
                        ),
                ),
                if (widget.liveSession.mode != BackendMode.localFfi)
                  SceneTerminalDock(
                    state: widget.state,
                    liveSession: widget.liveSession,
                  ),
              ],
            ),
          ),
          if (showInlineInspector) ...[
            const SynapDivider(vertical: true, pane: true),
            SizedBox(
              width: 304,
              child: InspectorPanel(
                state: widget.state,
                onClose: () => widget.state.toggleInspector(false),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// 顶部工具栏（Chrome）：面包屑路径 + Lens 切换器 + 活跃情景胶囊 + 检查面板开关。
class _HeaderChrome extends StatelessWidget {
  const _HeaderChrome({
    required this.state,
    required this.liveSession,
    required this.sidebarVisible,
    required this.onToggleSidebar,
    required this.onSearch,
    required this.onBack,
    required this.nativeCommands,
    this.entityHeading,
    required this.onToggleInspector,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;
  final bool sidebarVisible;
  final VoidCallback onToggleSidebar;
  final VoidCallback onSearch, onBack;
  final bool nativeCommands;
  final String? entityHeading;
  final VoidCallback onToggleInspector;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final live = liveSession.isLive;
    final scene = state.activeScene;
    final stack = live ? liveSession.entityStack : state.entityStack;
    final rootTitle = live
        ? (liveSession.pageById(liveSession.activeView)?.title ?? 'Synap')
        : scene.title;
    final activeLens = state.activeLensFor(scene.id);
    final activeCtx = state.activeContext;
    final isLiveProjection =
        live && stack.isEmpty && liveSession.activeView != null;

    final lenses = <({String value, String label, IconData? icon})>[
      if (!live && stack.isEmpty && scene.lenses.length > 1)
        for (final lens in scene.lenses)
          (value: lens.id, label: lens.label, icon: lens.icon),
    ];
    final selectedLens = live ? liveSession.projectionLens : activeLens;
    void chooseLens(String id) =>
        live ? liveSession.setProjectionLens(id) : state.setLens(scene.id, id);

    return Container(
      height: t.toolbarHeight,
      color: t.chromeBg,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Row(
        children: [
          if (!nativeCommands)
            SynapIconButton(
              icon: sidebarVisible
                  ? Icons.view_sidebar_outlined
                  : Icons.menu_rounded,
              tooltip: sidebarVisible ? '收起场景栏' : '展开场景栏',
              onPressed: onToggleSidebar,
            ),
          const SizedBox(width: 6),

          if (!nativeCommands && stack.isNotEmpty)
            SynapIconButton(
              icon: Icons.arrow_back,
              tooltip: '返回',
              onPressed: onBack,
            ),
          // 面包屑导航（012：打开任何实体都是推到 page 密度，面包屑即展开路径）
          Expanded(
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Row(
                children: [
                  _BreadcrumbItem(
                    label: rootTitle,
                    isCurrent: stack.isEmpty,
                    onTap: stack.isEmpty
                        ? null
                        : (live ? liveSession.popToRoot : state.popToSceneRoot),
                  ),
                  for (var i = 0; i < stack.length; i++) ...[
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 4),
                      child: Icon(
                        Icons.chevron_right_rounded,
                        size: 16,
                        color: t.textMuted,
                      ),
                    ),
                    _BreadcrumbItem(
                      label: live
                          ? (i == stack.length - 1 && entityHeading != null
                                ? entityHeading!
                                : '记录 ${shortId(stack[i])}…')
                          : (state.entityById(stack[i])?.title ?? stack[i]),
                      isCurrent: i == stack.length - 1,
                      onTap: i == stack.length - 1
                          ? null
                          : () => live
                                ? liveSession.popToDepth(i)
                                : state.popToDepth(i),
                    ),
                  ],
                ],
              ),
            ),
          ),

          if (!nativeCommands)
            SynapIconButton(
              icon: Icons.search,
              tooltip: !kIsWeb && defaultTargetPlatform == TargetPlatform.linux
                  ? '搜索 (Ctrl+F)'
                  : defaultTargetPlatform == TargetPlatform.macOS
                  ? '搜索 (⌘K)'
                  : '搜索 (Ctrl+K)',
              onPressed: onSearch,
            ),
          if (isLiveProjection) ...[
            const SizedBox(width: 8),
            HostLensMenu(
              value: liveSession.projectionLens,
              onChanged: liveSession.setProjectionLens,
            ),
          ] else if (lenses.isNotEmpty) ...[
            const SizedBox(width: 8),
            if (MediaQuery.sizeOf(context).width < 720)
              PopupMenuButton<String>(
                tooltip: '切换视角',
                initialValue: selectedLens,
                onSelected: chooseLens,
                icon: const Icon(Icons.view_agenda_outlined),
                itemBuilder: (_) => [
                  for (final lens in lenses)
                    CheckedPopupMenuItem(
                      value: lens.value,
                      checked: lens.value == selectedLens,
                      child: Text(lens.label),
                    ),
                ],
              )
            else
              SynapSegment<String>(
                value: selectedLens,
                items: lenses,
                onChanged: chooseLens,
              ),
          ],

          // 活跃情景状态胶囊（演示态）
          if (MediaQuery.sizeOf(context).width >= 720 &&
              !live &&
              activeCtx != null &&
              scene.id != activeCtx.id) ...[
            const SizedBox(width: 8),
            SynapBadge(
              label: '活跃 · ${activeCtx.title.split('·').first.trim()}',
              tone: SynapTone.ok,
              icon: Icons.radio_button_checked_rounded,
              onTap: () => state.selectScene(activeCtx.id),
            ),
          ],

          if (!live) ...[
            const SizedBox(width: 8),
            SynapIconButton(
              icon: Icons.dock_rounded,
              tooltip: '上下文与检查面板',
              active: state.inspectorOpen,
              onPressed: onToggleInspector,
            ),
          ],
        ],
      ),
    );
  }
}

class _BreadcrumbItem extends StatelessWidget {
  const _BreadcrumbItem({
    required this.label,
    required this.isCurrent,
    required this.onTap,
  });

  final String label;
  final bool isCurrent;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final text = ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 220),
      child: Text(
        label,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: TextStyle(
          fontSize: 13.5,
          fontWeight: isCurrent ? FontWeight.w600 : FontWeight.w400,
          color: isCurrent ? t.textPrimary : t.textSecondary,
        ),
      ),
    );
    if (onTap == null) return text;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4),
          child: text,
        ),
      ),
    );
  }
}

/// 左侧场景导航栏：顶部快捷入口 + 分组场景列表 + 底部平台规范快切与连接状态。
class _SceneSidebar extends StatelessWidget {
  const _SceneSidebar({
    required this.state,
    required this.liveSession,
    required this.styleController,
    required this.onSelectScene,
    required this.onOpenSettings,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;
  final StyleController styleController;
  final ValueChanged<String> onSelectScene;
  final void Function([SettingsTab tab]) onOpenSettings;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final live = liveSession.isLive;
    final builtin = state.scenes
        .where((s) => s.group == SceneGroup.builtin)
        .toList();
    final userScenes = state.scenes
        .where((s) => s.group == SceneGroup.user)
        .toList();
    final modeBadge = switch (liveSession.mode) {
      BackendMode.localFfi => 'FFI 本地',
      BackendMode.remoteHttp => 'HTTP 节点',
      BackendMode.demo => '离线演示',
    };

    return Container(
      color: t.sidebarBg,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          // 顶部工作区标识 + 快捷入口按钮
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 12, 12, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    const SynapLogoMark(size: 24),
                    const SizedBox(width: 8),
                    Text(
                      'Synap',
                      style: TextStyle(
                        fontSize: 15,
                        fontWeight: FontWeight.w700,
                        letterSpacing: -0.2,
                        color: t.textPrimary,
                      ),
                    ),
                    const Spacer(),
                    SynapBadge(
                      label: modeBadge,
                      tone: live ? SynapTone.ok : SynapTone.neutral,
                      onTap: () => onOpenSettings(SettingsTab.connection),
                    ),
                  ],
                ),
                const SizedBox(height: 10),
              ],
            ),
          ),

          // 场景列表：真实模式直接按 catalog 发现的投影平铺；演示模式按内置 + 用户场景平铺
          Expanded(
            child: ListView(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              children: live
                  ? [
                      if (liveSession.pages.isEmpty)
                        Padding(
                          padding: const EdgeInsets.fromLTRB(10, 12, 10, 8),
                          child: Text(
                            '当前库暂无页面\n可在「设置 → 连接与库」切到已有节点',
                            style: t
                                .textStyle(SynapTextRole.caption)
                                .copyWith(height: 1.5),
                          ),
                        )
                      else
                        for (final p in workspaceDirectory(state, liveSession))
                          SynapNavTile(
                            icon: Icons.view_stream_outlined,
                            label: p.title,
                            selected: liveSession.activeView == p.id,
                            onTap: () => onSelectScene(p.id),
                          ),
                    ]
                  : [
                      for (final s in builtin)
                        SynapNavTile(
                          icon: s.icon,
                          label: s.title,
                          selected: state.activeSceneId == s.id,
                          trailing:
                              s.id == 'attention' && state.attentionCount > 0
                              ? _CountPill(count: state.attentionCount)
                              : s.id == 'todos' && state.openTodoCount > 0
                              ? _CountPill(count: state.openTodoCount)
                              : null,
                          onTap: () => onSelectScene(s.id),
                        ),
                      const Padding(
                        padding: EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 10,
                        ),
                        child: SynapDivider(),
                      ),
                      for (final s in userScenes)
                        SynapNavTile(
                          icon: s.icon,
                          dotColor: s.dotColor,
                          label: s.title,
                          selected: state.activeSceneId == s.id,
                          trailing: state.activeContextId == s.id
                              ? const SynapBadge(
                                  label: '活跃',
                                  tone: SynapTone.ok,
                                )
                              : state.queueForScene(s.id).isNotEmpty
                              ? _CountPill(
                                  count: state.queueForScene(s.id).length,
                                )
                              : null,
                          onTap: () => onSelectScene(s.id),
                        ),
                    ],
            ),
          ),

          const SynapDivider(),

          // 底部精简入口：统一进入多页设置框（外观 / 暗色模式 / 连接与库）
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 6, 8, 8),
            child: SynapNavTile(
              icon: Icons.settings_outlined,
              label: '设置',
              selected: false,
              compact: true,
              trailing: Text(
                styleController.effectiveStyle.shortLabel,
                style: t.textStyle(SynapTextRole.caption),
              ),
              onTap: () => onOpenSettings(SettingsTab.appearance),
            ),
          ),
        ],
      ),
    );
  }
}

class _CountPill extends StatelessWidget {
  const _CountPill({required this.count});

  final int count;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Text(
      '$count',
      style: TextStyle(
        fontSize: 11.5,
        fontWeight: FontWeight.w600,
        color: t.textMuted,
        fontFeatures: const [FontFeature.tabularFigures()],
      ),
    );
  }
}
