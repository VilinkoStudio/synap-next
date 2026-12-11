import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/demo_scenes.dart';
import '../scene/scene_model.dart';
import 'connection_sheet.dart';
import 'inspector_panel.dart';
import 'quick_capture.dart';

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
    required this.styleController,
  });

  final WorkspaceState state;
  final StyleController styleController;

  @override
  State<SynapAppShell> createState() => _SynapAppShellState();
}

class _SynapAppShellState extends State<SynapAppShell> {
  final GlobalKey<ScaffoldState> _scaffoldKey = GlobalKey<ScaffoldState>();
  bool _sidebarExpanded = true;

  void _openQuickCapture() {
    showQuickCaptureModal(context, state: widget.state);
  }

  void _openSettings() {
    showWorkspaceSettingsDialog(
      context,
      styleController: widget.styleController,
      state: widget.state,
    );
  }

  @override
  Widget build(BuildContext context) {
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyK, meta: true):
            _openQuickCapture,
        const SingleActivator(LogicalKeyboardKey.keyK, control: true):
            _openQuickCapture,
      },
      child: Focus(
        autofocus: true,
        child: ListenableBuilder(
          listenable: Listenable.merge([widget.state, widget.styleController]),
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
    final showPermanentSidebar = isWide && _sidebarExpanded;
    final showInlineInspector = isWide && widget.state.inspectorOpen;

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
                  styleController: widget.styleController,
                  onSelectScene: (id) {
                    widget.state.selectScene(id);
                    Navigator.of(context).pop();
                  },
                  onQuickCapture: () {
                    Navigator.of(context).pop();
                    _openQuickCapture();
                  },
                  onOpenSettings: () {
                    Navigator.of(context).pop();
                    _openSettings();
                  },
                ),
              ),
            ),
      endDrawer: showInlineInspector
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
                styleController: widget.styleController,
                onSelectScene: widget.state.selectScene,
                onQuickCapture: _openQuickCapture,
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
                  sidebarVisible: showPermanentSidebar,
                  onToggleSidebar: () {
                    if (isWide) {
                      setState(() => _sidebarExpanded = !_sidebarExpanded);
                    } else {
                      _scaffoldKey.currentState?.openDrawer();
                    }
                  },
                  onToggleInspector: () {
                    if (isWide) {
                      widget.state.toggleInspector();
                    } else {
                      _scaffoldKey.currentState?.openEndDrawer();
                    }
                  },
                  onQuickCapture: _openQuickCapture,
                ),
                if (!t.flatHeaderBar) const SynapDivider(),
                Expanded(
                  child: SceneStage(
                    state: widget.state,
                    onQuickCapture: _openQuickCapture,
                  ),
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
    final state = widget.state;
    final scene = state.activeScene;
    final pageEntity = state.currentPageEntity;
    final primaryTabs = const [
      ('home', '首页', Icons.grid_view_rounded),
      ('ctx_japan', '情景', Icons.flight_takeoff_rounded),
      ('notes', '随手记', Icons.sticky_note_2_outlined),
      ('todos', '待办', Icons.check_circle_outline_rounded),
    ];
    final currentTabIdx =
        primaryTabs.indexWhere((tab) => tab.$1 == state.activeSceneId);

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
            styleController: widget.styleController,
            onSelectScene: (id) {
              state.selectScene(id);
              Navigator.of(context).pop();
            },
            onQuickCapture: () {
              Navigator.of(context).pop();
              _openQuickCapture();
            },
            onOpenSettings: () {
              Navigator.of(context).pop();
              _openSettings();
            },
          ),
        ),
      ),
      endDrawer: Drawer(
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
        leading: pageEntity != null
            ? IconButton(
                icon: const Icon(Icons.arrow_back_rounded, size: 20),
                onPressed: state.popToSceneRoot,
              )
            : IconButton(
                icon: const Icon(Icons.menu_rounded, size: 20),
                onPressed: () => _scaffoldKey.currentState?.openDrawer(),
              ),
        title: Text(
          pageEntity?.title ?? scene.title,
          style: t.textStyle(SynapTextRole.title).copyWith(fontSize: 16),
        ),
        actions: [
          if (pageEntity == null && scene.lenses.length > 1)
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
      body: SceneStage(state: state, onQuickCapture: _openQuickCapture),
      floatingActionButton: t.style == PlatformStyle.material
          ? FloatingActionButton(
              onPressed: _openQuickCapture,
              backgroundColor: t.accent,
              foregroundColor: t.onAccent,
              child: const Icon(Icons.add_rounded),
            )
          : FloatingActionButton.small(
              onPressed: _openQuickCapture,
              elevation: 1,
              backgroundColor: t.accent,
              foregroundColor: t.onAccent,
              child: const Icon(Icons.add_rounded),
            ),
      bottomNavigationBar: _PlatformBottomBar(
        tabs: primaryTabs,
        selectedIndex: currentTabIdx < 0 ? 0 : currentTabIdx,
        onSelect: (index) => state.selectScene(primaryTabs[index].$1),
      ),
    );
  }
}

/// 顶部工具栏（Chrome）：面包屑路径 + Lens 切换器 + 活跃情景胶囊 + 检查面板开关。
class _HeaderChrome extends StatelessWidget {
  const _HeaderChrome({
    required this.state,
    required this.sidebarVisible,
    required this.onToggleSidebar,
    required this.onToggleInspector,
    required this.onQuickCapture,
  });

  final WorkspaceState state;
  final bool sidebarVisible;
  final VoidCallback onToggleSidebar;
  final VoidCallback onToggleInspector;
  final VoidCallback onQuickCapture;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final scene = state.activeScene;
    final stack = state.entityStack;
    final activeLens = state.activeLensFor(scene.id);
    final activeCtx = state.activeContext;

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
                    label: scene.title,
                    isCurrent: stack.isEmpty,
                    onTap: stack.isEmpty ? null : state.popToSceneRoot,
                  ),
                  for (var i = 0; i < stack.length; i++) ...[
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 4),
                      child: Icon(Icons.chevron_right_rounded,
                          size: 16, color: t.textMuted),
                    ),
                    _BreadcrumbItem(
                      label: state.entityById(stack[i])?.title ?? stack[i],
                      isCurrent: i == stack.length - 1,
                      onTap: i == stack.length - 1
                          ? null
                          : () => state.popToDepth(i),
                    ),
                  ],
                ],
              ),
            ),
          ),

          // Lens 视角切换（仅当前场景支持多视角且在场景根层时出现）
          if (stack.isEmpty && scene.lenses.length > 1) ...[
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

          // 活跃情景状态胶囊（克制提示当前录入归属）
          if (activeCtx != null && scene.id != activeCtx.id) ...[
            const SizedBox(width: 8),
            SynapBadge(
              label: '活跃 · ${activeCtx.title.split('·').first.trim()}',
              tone: SynapTone.ok,
              icon: Icons.radio_button_checked_rounded,
              onTap: () => state.selectScene(activeCtx.id),
            ),
          ],

          const SizedBox(width: 8),
          SynapIconButton(
            icon: Icons.bolt_rounded,
            tooltip: '快捷录入 / 跳转 (⌘K)',
            onPressed: onQuickCapture,
          ),
          const SizedBox(width: 2),
          SynapIconButton(
            icon: Icons.dock_rounded,
            tooltip: '上下文与检查面板',
            active: state.inspectorOpen,
            onPressed: onToggleInspector,
          ),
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
    required this.styleController,
    required this.onSelectScene,
    required this.onQuickCapture,
    required this.onOpenSettings,
  });

  final WorkspaceState state;
  final StyleController styleController;
  final ValueChanged<String> onSelectScene;
  final VoidCallback onQuickCapture;
  final VoidCallback onOpenSettings;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final daily =
        state.scenes.where((s) => s.group == SceneGroup.daily).toList();
    final contexts =
        state.scenes.where((s) => s.group == SceneGroup.contexts).toList();
    final spaces =
        state.scenes.where((s) => s.group == SceneGroup.spaces).toList();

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
                    Container(
                      width: 24,
                      height: 24,
                      decoration: BoxDecoration(
                        color: t.accent,
                        borderRadius: BorderRadius.circular(t.controlRadius),
                      ),
                      child: Icon(Icons.hub_outlined,
                          size: 14, color: t.onAccent),
                    ),
                    const SizedBox(width: 8),
                    Text(
                      'Synap',
                      style: TextStyle(
                        fontSize: 14.5,
                        fontWeight: FontWeight.w700,
                        letterSpacing: -0.2,
                        color: t.textPrimary,
                      ),
                    ),
                    const Spacer(),
                    SynapBadge(
                      label: state.bundledBackendAvailable ? '本地端' : 'Web',
                      tone: SynapTone.neutral,
                    ),
                  ],
                ),
                const SizedBox(height: 10),
                SynapSurface(
                  subtle: true,
                  padding:
                      const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
                  radius: t.controlRadius,
                  onTap: onQuickCapture,
                  child: Row(
                    children: [
                      Icon(Icons.search_rounded, size: 15, color: t.textMuted),
                      const SizedBox(width: 7),
                      Expanded(
                        child: Text(
                          '搜索或记一句…',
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

          // 场景分组列表
          Expanded(
            child: ListView(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              children: [
                _GroupHeader(title: '日常'),
                for (final s in daily)
                  SynapNavTile(
                    icon: s.icon,
                    label: s.title,
                    selected: state.activeSceneId == s.id,
                    trailing: s.id == 'attention' && state.attentionCount > 0
                        ? _CountPill(count: state.attentionCount)
                        : null,
                    onTap: () => onSelectScene(s.id),
                  ),
                const SizedBox(height: 14),
                _GroupHeader(title: '情景 CONTEXTS'),
                for (final s in contexts)
                  SynapNavTile(
                    icon: s.icon,
                    dotColor: s.dotColor,
                    label: s.title,
                    selected: state.activeSceneId == s.id,
                    trailing: state.activeContextId == s.id
                        ? SynapBadge(label: '活跃', tone: SynapTone.ok)
                        : null,
                    onTap: () => onSelectScene(s.id),
                  ),
                const SizedBox(height: 14),
                _GroupHeader(title: '工具 SPACES'),
                for (final s in spaces)
                  SynapNavTile(
                    icon: s.icon,
                    label: s.title,
                    selected: state.activeSceneId == s.id,
                    trailing: s.id == 'todos' && state.openTodoCount > 0
                        ? _CountPill(count: state.openTodoCount)
                        : null,
                    onTap: () => onSelectScene(s.id),
                  ),
              ],
            ),
          ),

          const SynapDivider(),

          // 底部：平台规范一键切换 + 明暗切换 + 连接设置
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 8, 10, 10),
            child: Row(
              children: [
                Expanded(
                  child: PopupMenuButton<PlatformStyle>(
                    tooltip: '切换平台设计规范',
                    position: PopupMenuPosition.over,
                    onSelected: styleController.setStyle,
                    itemBuilder: (_) => [
                      for (final style in PlatformStyle.values)
                        PopupMenuItem(
                          value: style,
                          child: Row(
                            children: [
                              Icon(
                                style.icon,
                                size: 16,
                                color: styleController.style == style
                                    ? t.accent
                                    : t.textSecondary,
                              ),
                              const SizedBox(width: 8),
                              Text(style.label),
                              if (styleController.style == style) ...[
                                const Spacer(),
                                Icon(Icons.check_rounded,
                                    size: 16, color: t.accent),
                              ],
                            ],
                          ),
                        ),
                    ],
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                          horizontal: 8, vertical: 6),
                      decoration: BoxDecoration(
                        color: t.surfaceSubtleBg,
                        borderRadius: BorderRadius.circular(t.controlRadius),
                        border: Border.all(
                            color: t.cardBorder, width: t.borderWidth),
                      ),
                      child: Row(
                        children: [
                          Icon(styleController.effectiveStyle.icon,
                              size: 15, color: t.accent),
                          const SizedBox(width: 6),
                          Expanded(
                            child: Text(
                              styleController.style == PlatformStyle.auto
                                  ? '规范: ${styleController.effectiveStyle.shortLabel}'
                                  : styleController.style.shortLabel,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 12,
                                fontWeight: FontWeight.w500,
                                color: t.textPrimary,
                              ),
                            ),
                          ),
                          Icon(Icons.unfold_more_rounded,
                              size: 14, color: t.textMuted),
                        ],
                      ),
                    ),
                  ),
                ),
                const SizedBox(width: 4),
                SynapIconButton(
                  icon: styleController.appearance.icon,
                  tooltip: '切换明暗 (${styleController.appearance.label})',
                  size: 16,
                  onPressed: styleController.cycleAppearance,
                ),
                SynapIconButton(
                  icon: Icons.tune_rounded,
                  tooltip: '外观与节点连接设置',
                  size: 16,
                  onPressed: onOpenSettings,
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _GroupHeader extends StatelessWidget {
  const _GroupHeader({required this.title});

  final String title;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 4, 10, 4),
      child: Text(title, style: t.sectionLabelStyle),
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
