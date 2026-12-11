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
import '../scene/scene_model.dart';
import '../views/generic_trait_view.dart' show shortId;
import 'connection_sheet.dart';
import 'inspector_panel.dart';
import 'scene_terminal.dart';

/// 响应式断点：只按视口宽度变形，不按 OS 分裂页面。
const double kCompactBreakpoint = 720;
const double kWideBreakpoint = 1080;

/// Synap 主应用壳：外层框架遵循各平台设计规范，内部场景画布跨平台 100% 共享。
///
/// - 宽屏（>= 1080）：可折叠左侧场景栏 + 顶栏（面包屑/Lens/活跃情景）+ 主场景画布 + 右侧检查抽屉；
/// - 中屏（720–1079）：侧栏收纳为抽屉，保留完整顶栏与宽画布；
/// - 窄屏（< 720）：移动原生质感底部导航栏 + 场景抽屉 + 悬浮快捷录入。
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

  void _openSearch() {
    showDialog<void>(
      context: context,
      barrierColor: Colors.black.withValues(alpha: 0.32),
      builder: (_) => _SearchOnlyDialog(
        state: widget.state,
        liveSession: widget.liveSession,
      ),
    );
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

  @override
  Widget build(BuildContext context) {
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyK, meta: true): _openSearch,
        const SingleActivator(LogicalKeyboardKey.keyK, control: true):
            _openSearch,
      },
      child: Focus(
        autofocus: true,
        child: ListenableBuilder(
          listenable: Listenable.merge(
            [
              widget.state,
              widget.liveSession,
              widget.aiController,
              widget.styleController,
            ],
          ),
          builder: (context, _) {
            return LayoutBuilder(
              builder: (context, constraints) {
                final width = constraints.maxWidth;
                final isCompact = width < kCompactBreakpoint;
                final isWide = width >= kWideBreakpoint;

                if (isCompact) {
                  return _buildCompactShell(context);
                }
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
                  onSearch: () {
                    Navigator.of(context).pop();
                    _openSearch();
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
                onSearch: _openSearch,
                onOpenSettings: _openSettings,
              ),
            ),
            const SynapDivider(vertical: true, pane: true),
          ],
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _HeaderChrome(
                  state: widget.state,
                  liveSession: widget.liveSession,
                  sidebarVisible: showPermanentSidebar,
                  onToggleSidebar: () {
                    if (isWide) {
                      setState(() => _sidebarExpanded = !_sidebarExpanded);
                    } else {
                      _scaffoldKey.currentState?.openDrawer();
                    }
                  },
                  onToggleInspector: () {
                    if (live) return;
                    if (isWide) {
                      widget.state.toggleInspector();
                    } else {
                      _scaffoldKey.currentState?.openEndDrawer();
                    }
                  },
                ),
                if (!t.flatHeaderBar) const SynapDivider(),
                Expanded(
                  child: live
                      ? LiveHostStage(
                          session: widget.liveSession,
                          onOpenSettings: () =>
                              _openSettings(SettingsTab.connection),
                          onSwitchToDemo: () =>
                              widget.liveSession.switchMode(BackendMode.demo),
                        )
                      : SceneStage(
                          state: widget.state,
                          onQuickCapture: _openSearch,
                        ),
                ),
                SceneTerminalDock(
                  state: widget.state,
                  liveSession: widget.liveSession,
                  aiController: widget.aiController,
                  onOpenAiSettings: () => _openSettings(SettingsTab.ai),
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

  /// 手机 / 窄屏壳：原生风格顶栏 + 共享画布 + 平台适配底栏 + 场景抽屉。
  Widget _buildCompactShell(BuildContext context) {
    final t = SynapTokens.of(context);
    final live = widget.liveSession.isLive;
    final state = widget.state;
    final scene = state.activeScene;
    final pageEntity = state.currentPageEntity;
    final primaryTabs = live
        ? [
            for (final p in widget.liveSession.projections.take(4))
              (p, p.split('/').last, Icons.view_stream_outlined),
          ]
        : const [
            ('home', '首页', Icons.grid_view_rounded),
            ('ctx_japan', '情景', Icons.flight_takeoff_rounded),
            ('notes', '随手记', Icons.sticky_note_2_outlined),
            ('todos', '待办', Icons.check_circle_outline_rounded),
          ];
    final currentId = live ? widget.liveSession.activeView : state.activeSceneId;
    final currentTabIdx = primaryTabs.indexWhere((tab) => tab.$1 == currentId);
    final hasBack = live
        ? widget.liveSession.currentEntityId != null
        : pageEntity != null;
    final appBarTitle = live
        ? (widget.liveSession.currentEntityId != null
            ? '记录 ${shortId(widget.liveSession.currentEntityId!)}…'
            : (widget.liveSession.activeView ?? 'Synap'))
        : (pageEntity?.title ?? scene.title);

    return Scaffold(
      key: _scaffoldKey,
      backgroundColor: t.canvasBg,
      drawer: Drawer(
        width: 280,
        backgroundColor: t.sidebarBg,
        surfaceTintColor: Colors.transparent,
        child: SafeArea(
          child: _SceneSidebar(
            state: state,
            liveSession: widget.liveSession,
            styleController: widget.styleController,
            onSelectScene: (id) {
              if (live) {
                widget.liveSession.selectView(id);
              } else {
                state.selectScene(id);
              }
              Navigator.of(context).pop();
            },
            onSearch: () {
              Navigator.of(context).pop();
              _openSearch();
            },
            onOpenSettings: ([tab = SettingsTab.appearance]) {
              Navigator.of(context).pop();
              _openSettings(tab);
            },
          ),
        ),
      ),
      endDrawer: live
          ? null
          : Drawer(
              width: 310,
              backgroundColor: t.sidebarBg,
              surfaceTintColor: Colors.transparent,
              child: SafeArea(
                child: InspectorPanel(
                  state: state,
                  onClose: () => Navigator.of(context).pop(),
                ),
              ),
            ),
      appBar: AppBar(
        backgroundColor: t.chromeBg,
        leading: hasBack
            ? IconButton(
                icon: const Icon(Icons.arrow_back_rounded, size: 20),
                onPressed: live
                    ? widget.liveSession.popToRoot
                    : state.popToSceneRoot,
              )
            : IconButton(
                icon: const Icon(Icons.menu_rounded, size: 20),
                onPressed: () => _scaffoldKey.currentState?.openDrawer(),
              ),
        title: Text(
          appBarTitle,
          style: t.textStyle(SynapTextRole.title).copyWith(fontSize: 16),
        ),
        actions: [
          if (!live && pageEntity == null && scene.lenses.length > 1)
            PopupMenuButton<String>(
              tooltip: '切换视角',
              icon: Icon(Icons.tune_rounded, size: 19, color: t.textSecondary),
              onSelected: (lensId) => state.setLens(scene.id, lensId),
              itemBuilder: (_) => [
                for (final lens in scene.lenses)
                  PopupMenuItem(
                    value: lens.id,
                    child: Row(
                      children: [
                        Icon(lens.icon, size: 16),
                        const SizedBox(width: 8),
                        Text(lens.label),
                      ],
                    ),
                  ),
              ],
            ),
          if (!live)
            IconButton(
              tooltip: '上下文与检查',
              icon: Icon(Icons.dock_rounded, size: 19, color: t.textSecondary),
              onPressed: () => _scaffoldKey.currentState?.openEndDrawer(),
            ),
        ],
        bottom: t.flatHeaderBar
            ? null
            : const PreferredSize(
                preferredSize: Size.fromHeight(1),
                child: SynapDivider(),
              ),
      ),
      body: Column(
        children: [
          Expanded(
            child: live
                ? LiveHostStage(
                    session: widget.liveSession,
                    onOpenSettings: () => _openSettings(SettingsTab.connection),
                    onSwitchToDemo: () =>
                        widget.liveSession.switchMode(BackendMode.demo),
                  )
                : SceneStage(state: state, onQuickCapture: _openSearch),
          ),
          SceneTerminalDock(
            state: state,
            liveSession: widget.liveSession,
            aiController: widget.aiController,
            onOpenAiSettings: () => _openSettings(SettingsTab.ai),
          ),
        ],
      ),
      bottomNavigationBar: primaryTabs.isEmpty
          ? null
          : _PlatformBottomBar(
              tabs: primaryTabs,
              selectedIndex: currentTabIdx < 0 ? 0 : currentTabIdx,
              onSelect: (index) {
                final id = primaryTabs[index].$1;
                if (live) {
                  widget.liveSession.selectView(id);
                } else {
                  state.selectScene(id);
                }
              },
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
    required this.onToggleInspector,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;
  final bool sidebarVisible;
  final VoidCallback onToggleSidebar;
  final VoidCallback onToggleInspector;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final live = liveSession.isLive;
    final scene = state.activeScene;
    final stack = live ? liveSession.entityStack : state.entityStack;
    final rootTitle = live ? (liveSession.activeView ?? 'Synap') : scene.title;
    final activeLens = state.activeLensFor(scene.id);
    final activeCtx = state.activeContext;
    final isLiveProjection =
        live && stack.isEmpty && liveSession.activeView != null;

    return Container(
      height: t.toolbarHeight,
      color: t.chromeBg,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Row(
        children: [
          SynapIconButton(
            icon: sidebarVisible
                ? Icons.view_sidebar_outlined
                : Icons.menu_rounded,
            tooltip: sidebarVisible ? '收起场景栏' : '展开场景栏',
            onPressed: onToggleSidebar,
          ),
          const SizedBox(width: 6),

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
                      child: Icon(Icons.chevron_right_rounded,
                          size: 16, color: t.textMuted),
                    ),
                    _BreadcrumbItem(
                      label: live
                          ? '记录 ${shortId(stack[i])}…'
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

          // Lens 视角切换
          if (isLiveProjection) ...[
            const SizedBox(width: 8),
            SynapSegment<String>(
              value: liveSession.projectionLens,
              items: const [
                (
                  value: 'row',
                  label: '列表',
                  icon: Icons.view_agenda_outlined,
                ),
                (
                  value: 'card',
                  label: '卡片',
                  icon: Icons.dashboard_outlined,
                ),
              ],
              onChanged: liveSession.setProjectionLens,
            ),
          ] else if (!live && stack.isEmpty && scene.lenses.length > 1) ...[
            const SizedBox(width: 8),
            SynapSegment<String>(
              value: activeLens,
              items: [
                for (final lens in scene.lenses)
                  (value: lens.id, label: lens.label, icon: lens.icon),
              ],
              onChanged: (v) => state.setLens(scene.id, v),
            ),
          ],

          // 活跃情景状态胶囊（演示态）
          if (!live && activeCtx != null && scene.id != activeCtx.id) ...[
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
    required this.onSearch,
    required this.onOpenSettings,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;
  final StyleController styleController;
  final ValueChanged<String> onSelectScene;
  final VoidCallback onSearch;
  final void Function([SettingsTab tab]) onOpenSettings;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final live = liveSession.isLive;
    final builtin =
        state.scenes.where((s) => s.group == SceneGroup.builtin).toList();
    final userScenes =
        state.scenes.where((s) => s.group == SceneGroup.user).toList();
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
                // 左上角纯搜索框占位（仅用于搜索，新建统一在底部终端）
                SynapSurface(
                  subtle: true,
                  padding:
                      const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
                  radius: t.controlRadius,
                  onTap: onSearch,
                  child: Row(
                    children: [
                      Icon(Icons.search_rounded, size: 15, color: t.textMuted),
                      const SizedBox(width: 7),
                      Expanded(
                        child: Text(
                          '搜索…',
                          style: TextStyle(fontSize: 12.5, color: t.textMuted),
                        ),
                      ),
                      Text(
                        '⌘K',
                        style: t.textStyle(SynapTextRole.code)
                            .copyWith(fontSize: 11, color: t.textMuted),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),

          // 场景列表：真实模式直接按 catalog 发现的投影平铺；演示模式按内置 + 用户场景平铺
          Expanded(
            child: ListView(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              children: live
                  ? [
                      if (liveSession.projections.isEmpty)
                        Padding(
                          padding: const EdgeInsets.fromLTRB(10, 12, 10, 8),
                          child: Text(
                            '当前库暂无页面\n可在「设置 → 连接与库」切到已有节点',
                            style: t.textStyle(SynapTextRole.caption)
                                .copyWith(height: 1.5),
                          ),
                        )
                      else
                        for (final p in liveSession.projections)
                          SynapNavTile(
                            icon: Icons.view_stream_outlined,
                            label: p,
                            selected: liveSession.activeView == p,
                            onTap: () => onSelectScene(p),
                          ),
                    ]
                  : [
                      for (final s in builtin)
                        SynapNavTile(
                          icon: s.icon,
                          label: s.title,
                          selected: state.activeSceneId == s.id,
                          trailing: s.id == 'attention' &&
                                  state.attentionCount > 0
                              ? _CountPill(count: state.attentionCount)
                              : s.id == 'todos' && state.openTodoCount > 0
                                  ? _CountPill(count: state.openTodoCount)
                                  : null,
                          onTap: () => onSelectScene(s.id),
                        ),
                      const Padding(
                        padding: EdgeInsets.symmetric(
                            horizontal: 8, vertical: 10),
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
                                  label: '活跃', tone: SynapTone.ok)
                              : state.queueForScene(s.id).isNotEmpty
                                  ? _CountPill(
                                      count:
                                          state.queueForScene(s.id).length)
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

/// 纯搜索弹层（左上角搜索框 / ⌘K 触发）：
/// 仅负责检索与跳转场景；后端全文倒排索引尚未落地前，先提供场景/投影名快速过滤占位。
class _SearchOnlyDialog extends StatefulWidget {
  const _SearchOnlyDialog({
    required this.state,
    required this.liveSession,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;

  @override
  State<_SearchOnlyDialog> createState() => _SearchOnlyDialogState();
}

class _SearchOnlyDialogState extends State<_SearchOnlyDialog> {
  final TextEditingController _ctrl = TextEditingController();

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final q = _ctrl.text.trim().toLowerCase();
    final live = widget.liveSession.isLive;

    final items = live
        ? [
            for (final p in widget.liveSession.projections)
              (p, p, Icons.view_stream_outlined),
          ]
        : [
            for (final s in widget.state.scenes) (s.id, s.title, s.icon),
          ];

    final matched = items
        .where((e) => q.isEmpty || e.$2.toLowerCase().contains(q))
        .take(6)
        .toList();

    return Dialog(
      insetPadding: const EdgeInsets.symmetric(horizontal: 20, vertical: 36),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 500),
        child: Padding(
          padding: const EdgeInsets.all(14),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              SynapTextField(
                controller: _ctrl,
                autofocus: true,
                prefixIcon: Icons.search_rounded,
                hintText: '搜索场景或投影名称…',
                onChanged: (_) => setState(() {}),
              ),
              const SizedBox(height: 10),
              if (matched.isEmpty)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 16),
                  child: Center(
                    child: Text('未找到匹配场景',
                        style: t.textStyle(SynapTextRole.caption)),
                  ),
                )
              else
                for (final item in matched)
                  SynapNavTile(
                    icon: item.$3,
                    label: item.$2,
                    selected: false,
                    compact: true,
                    onTap: () {
                      if (live) {
                        widget.liveSession.selectView(item.$1);
                      } else {
                        widget.state.selectScene(item.$1);
                      }
                      Navigator.of(context).pop();
                    },
                  ),
              const SizedBox(height: 8),
              const SynapDivider(),
              const SizedBox(height: 8),
              Text(
                '全文内容搜索将在后端倒排索引就绪后自动接入。',
                style: t.textStyle(SynapTextRole.caption),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 窄屏底栏：Material 3 用原生 `NavigationBar`（药丸指示器），
/// Apple/Windows/Linux/Web 用各自平台克制的 hairline 底栏。
class _PlatformBottomBar extends StatelessWidget {
  const _PlatformBottomBar({
    required this.tabs,
    required this.selectedIndex,
    required this.onSelect,
  });

  final List<(String, String, IconData)> tabs;
  final int selectedIndex;
  final ValueChanged<int> onSelect;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);

    if (t.style == PlatformStyle.material) {
      return NavigationBar(
        selectedIndex: selectedIndex,
        onDestinationSelected: onSelect,
        destinations: [
          for (final tab in tabs)
            NavigationDestination(icon: Icon(tab.$3), label: tab.$2),
        ],
      );
    }

    return Container(
      decoration: BoxDecoration(
        color: t.chromeBg,
        border: Border(
          top: BorderSide(color: t.border, width: t.borderWidth),
        ),
      ),
      child: SafeArea(
        top: false,
        child: SizedBox(
          height: 54,
          child: Row(
            children: [
              for (var i = 0; i < tabs.length; i++)
                Expanded(
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTap: () => onSelect(i),
                    child: Column(
                      mainAxisAlignment: MainAxisAlignment.center,
                      children: [
                        Icon(
                          tabs[i].$3,
                          size: 20,
                          color: i == selectedIndex ? t.accent : t.textMuted,
                        ),
                        const SizedBox(height: 2),
                        Text(
                          tabs[i].$2,
                          style: TextStyle(
                            fontSize: 11,
                            fontWeight: i == selectedIndex
                                ? FontWeight.w600
                                : FontWeight.w400,
                            color: i == selectedIndex ? t.accent : t.textMuted,
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
