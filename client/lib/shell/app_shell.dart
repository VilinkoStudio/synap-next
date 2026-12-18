import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/ai_controller.dart';
import '../backend/demo_preset.dart';
import '../backend/live_session.dart';
import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_logo.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import '../scene/sidebar_model.dart';
import '../scene/host_containers.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart' show shortId;
import 'connection_sheet.dart';
import 'desktop_search.dart';
import 'live_terminal.dart';
import 'mobile_workspace.dart';
import 'sync_presence.dart';
import 'workspace_directory.dart';
import 'workspace_history.dart';

/// 桌面窗口放得下常驻侧栏的最小宽度。
const double kWideBreakpoint = SynapBreakpoints.wideSidebar;

/// 手机和平板各有三个稳定目的地。桌面和浏览器共用投影目录。
class SynapAppShell extends StatefulWidget {
  const SynapAppShell({
    super.key,
    required this.liveSession,
    required this.aiController,
    required this.styleController,
    this.bundledBackendAvailable = false,
    this.bundledInitError,
  });

  final LiveSessionController liveSession;
  final AiController aiController;
  final StyleController styleController;
  final bool bundledBackendAvailable;
  final String? bundledInitError;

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

  void _back() {
    final live = widget.liveSession;
    final depth = live.entityStack.length;
    if (depth > 1) {
      live.popToDepth(depth - 2);
    } else {
      live.popToRoot();
    }
  }

  void _setLens(String id) => widget.liveSession.setProjectionLens(id);

  void _openSearch() => setState(() => _searchVisible = !_searchVisible);
  void _newRecord() async {
    final live = widget.liveSession;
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
    if (live.catalog == null || live.connecting) return;
    final uri = _pendingLocation;
    _pendingLocation = null;
    if (uri != null && uri.path == '/workspace') {
      final requested = uri.queryParameters['view'];
      final view =
          (live.pageById(requested) ??
                  live.pages
                      .where((p) => p.projection == requested)
                      .firstOrNull)
              ?.id;
      if (workspaceDirectory(live).any((e) => e.id == view)) {
        live.selectView(view!);
        for (final id in uri.queryParametersAll['record'] ?? <String>[]) {
          live.openEntity(id);
        }
      }
    }
    final view = live.activeView;
    if (view == null) return;
    final stack = live.entityStack;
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
    final entity = live.currentEntityId;
    final loaded = _entityHeading;
    final entityTitle =
        loaded != null &&
            identical(loaded.$1, live.backend) &&
            loaded.$2 == entity
        ? loaded.$3
        : '记录 ${shortId(entity ?? '')}';
    final title = entity != null
        ? entityTitle
        : (live.contextById(live.activeContext)?.title ??
              live.pageById(live.activeView)?.title ??
              'Synap');
    final lenses = <String, String>{
      if (entity == null && live.activeView != null)
        for (final lens in HostLens.values) lens.name: lens.label,
    };
    final data = {
      'title': title,
      'back': entity != null,
      'lenses': lenses,
      'lensOrder': lenses.keys.toList(),
      'lens': live.projectionLens,
      'inspection': false,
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
      bundledBackendAvailable: widget.bundledBackendAvailable,
      bundledInitError: widget.bundledInitError,
      liveSession: widget.liveSession,
      aiController: widget.aiController,
      initialTab: initialTab,
    );
  }

  bool _seedingDemo = false;

  Future<void> _seedDemo() async {
    final session = widget.liveSession;
    final backend = session.backend;
    if (_seedingDemo || backend == null) return;
    setState(() => _seedingDemo = true);
    try {
      await DemoPreset.seed(backend);
      await session.refreshCatalog();
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('载入演示失败：$e')));
      }
    } finally {
      if (mounted) setState(() => _seedingDemo = false);
    }
  }

  Widget _liveStage(LiveSessionController session) {
    final id = session.currentEntityId;
    final backend = session.backend;
    final contextId = session.activeContext;
    final stage = contextId != null && id == null
        ? ContextWorkspaceView(
            key: ValueKey((backend, contextId)),
            session: session,
            contextId: contextId,
            ai: widget.aiController,
          )
        : LiveHostStage(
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
            onSeedDemo: _seedDemo,
          );
    return LiveSceneTerminal(
      key: ValueKey((
        session.backend,
        session.currentEntityId,
        session.activeView,
        contextId,
      )),
      session: session,
      ai: widget.aiController,
      sceneId: contextId,
      captureContext: id == null ? contextId : null,
      sceneTitle: session.contextById(contextId)?.title,
      stage: stage,
      onSettings: () => _openSettings(SettingsTab.ai),
    );
  }

  @override
  Widget build(BuildContext context) {
    final mobile =
        !kIsWeb &&
        (defaultTargetPlatform == TargetPlatform.iOS ||
            defaultTargetPlatform == TargetPlatform.android);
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
                    session: session,
                    ai: widget.aiController,
                    apple:
                        widget.styleController.effectiveStyle ==
                        PlatformStyle.apple,
                    onSettings: _openSettings,
                    onAiSettings: () => _openSettings(SettingsTab.ai),
                    onSyncSettings: () => _openSettings(SettingsTab.sync),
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

  /// 桌面 / 平板宽屏壳：左场景栏 + 顶栏 + 主画布。
  Widget _buildDesktopShell(BuildContext context, {required bool isWide}) {
    final t = SynapTokens.of(context);
    final showPermanentSidebar = isWide && _sidebarExpanded;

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
                  liveSession: widget.liveSession,
                  styleController: widget.styleController,
                  onSelectScene: (id) {
                    widget.liveSession.selectPage(id);
                    Navigator.of(context).pop();
                  },
                  onSelectContext: (id) {
                    widget.liveSession.selectContext(id);
                    Navigator.of(context).pop();
                  },
                  onOpenSettings: ([tab = SettingsTab.appearance]) {
                    Navigator.of(context).pop();
                    _openSettings(tab);
                  },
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
                liveSession: widget.liveSession,
                styleController: widget.styleController,
                onSelectScene: widget.liveSession.selectPage,
                onSelectContext: widget.liveSession.selectContext,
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
                    liveSession: widget.liveSession,
                    sidebarVisible: showPermanentSidebar,
                    onToggleSidebar: _toggleSidebar,
                    onSearch: _openSearch,
                    onBack: _back,
                    onOpenSync: () => _openSettings(SettingsTab.sync),
                  ),
                if (_searchVisible)
                  ConstrainedBox(
                    constraints: BoxConstraints(
                      maxHeight: MediaQuery.sizeOf(context).height * .46,
                    ),
                    child: SingleChildScrollView(
                      child: WorkspaceSearch(
                        items: workspaceDirectory(widget.liveSession),
                        onClose: _openSearch,
                        onOpen: (id) {
                          widget.liveSession.selectView(id);
                          setState(() => _searchVisible = false);
                        },
                      ),
                    ),
                  ),
                if (!_nativeHeader && !t.flatHeaderBar) const SynapDivider(),
                Expanded(child: _liveStage(widget.liveSession)),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// 顶部工具栏（Chrome）：面包屑路径 + Lens 切换器。
class _HeaderChrome extends StatelessWidget {
  const _HeaderChrome({
    required this.liveSession,
    required this.sidebarVisible,
    required this.onToggleSidebar,
    required this.onSearch,
    required this.onBack,
    required this.onOpenSync,
    required this.nativeCommands,
    this.entityHeading,
  });

  final LiveSessionController liveSession;
  final bool sidebarVisible;
  final VoidCallback onToggleSidebar;
  final VoidCallback onSearch, onBack, onOpenSync;
  final bool nativeCommands;
  final String? entityHeading;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final stack = liveSession.entityStack;
    final rootTitle =
        liveSession.contextById(liveSession.activeContext)?.title ??
        liveSession.pageById(liveSession.activeView)?.title ??
        'Synap';
    final showLens = stack.isEmpty && liveSession.activeView != null;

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
                    onTap: stack.isEmpty ? null : liveSession.popToRoot,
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
                      label: i == stack.length - 1 && entityHeading != null
                          ? entityHeading!
                          : '记录 ${shortId(stack[i])}…',
                      isCurrent: i == stack.length - 1,
                      onTap: i == stack.length - 1
                          ? null
                          : () => liveSession.popToDepth(i),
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
          const SizedBox(width: 2),
          SyncPresenceEntry.button(
            session: liveSession,
            onOpenSync: onOpenSync,
          ),
          if (showLens) ...[
            const SizedBox(width: 6),
            HostLensMenu(
              value: liveSession.projectionLens,
              onChanged: liveSession.setProjectionLens,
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

/// 左侧场景导航栏：顶部快捷入口 + 按标签分组的页面/情景 + 底部设置入口。
class _SceneSidebar extends StatelessWidget {
  const _SceneSidebar({
    required this.liveSession,
    required this.styleController,
    required this.onSelectScene,
    required this.onSelectContext,
    required this.onOpenSettings,
  });

  final LiveSessionController liveSession;
  final StyleController styleController;
  final ValueChanged<String> onSelectScene;
  final ValueChanged<String> onSelectContext;
  final void Function([SettingsTab tab]) onOpenSettings;

  Future<void> _newContext(BuildContext context) async {
    final result = await showDialog<({String title, String tag})>(
      context: context,
      builder: (_) => const _NewContextDialog(),
    );
    if (result == null || !context.mounted) return;
    try {
      await liveSession.createContext(
        title: result.title,
        tags: result.tag.isEmpty ? const [] : [result.tag],
      );
    } catch (error) {
      if (context.mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('新建情景失败：$error')));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final modeBadge = switch (liveSession.mode) {
      BackendMode.localFfi => 'FFI 本地',
      BackendMode.remoteHttp => 'HTTP 节点',
    };
    final groups = buildSidebarGroups(
      pages: liveSession.pages,
      contexts: liveSession.contexts,
    );
    final activeContext = liveSession.activeContext;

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
                      tone: SynapTone.ok,
                      onTap: () => onOpenSettings(SettingsTab.connection),
                    ),
                  ],
                ),
                const SizedBox(height: 10),
              ],
            ),
          ),

          // 场景列表：页面与情景按首标签分组，日常永远排第一。
          Expanded(
            child: ListView(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              children: [
                if (liveSession.pages.isEmpty && liveSession.contexts.isEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(10, 12, 10, 8),
                    child: Text(
                      '当前库暂无页面或情景\n可在「设置 → 连接与库」切到已有节点',
                      style: t
                          .textStyle(SynapTextRole.caption)
                          .copyWith(height: 1.5),
                    ),
                  ),
                for (final group in groups) ...[
                  _SidebarGroupHeader(
                    label: group.label,
                    onAdd: group.key == '情景'
                        ? () => _newContext(context)
                        : null,
                  ),
                  for (final item in group.items)
                    SynapNavTile(
                      icon: item is SidebarContextItem
                          ? Icons.layers_outlined
                          : Icons.view_stream_outlined,
                      label: item.title,
                      selected: item is SidebarContextItem
                          ? activeContext == item.id
                          : activeContext == null &&
                                liveSession.activeView == item.id,
                      trailing:
                          item is SidebarContextItem && item.memberCount > 0
                          ? Text(
                              '${item.memberCount}',
                              style: t.textStyle(SynapTextRole.caption),
                            )
                          : null,
                      onTap: () => item is SidebarContextItem
                          ? onSelectContext(item.id)
                          : onSelectScene(item.id),
                    ),
                ],
              ],
            ),
          ),

          const SynapDivider(),

          // 底部精简入口：同步与设备状态直达 + 统一设置框
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 6, 8, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                SyncPresenceEntry.sidebar(
                  session: liveSession,
                  onOpenSync: () => onOpenSettings(SettingsTab.sync),
                ),
                const SizedBox(height: 2),
                SynapNavTile(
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
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _NewContextDialog extends StatefulWidget {
  const _NewContextDialog();

  @override
  State<_NewContextDialog> createState() => _NewContextDialogState();
}

class _NewContextDialogState extends State<_NewContextDialog> {
  final _title = TextEditingController();
  final _tag = TextEditingController();

  @override
  void dispose() {
    _title.dispose();
    _tag.dispose();
    super.dispose();
  }

  void _submit() {
    final title = _title.text.trim();
    if (title.isEmpty) return;
    Navigator.pop(context, (title: title, tag: _tag.text.trim()));
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('新建情景'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          SynapTextField(
            controller: _title,
            autofocus: true,
            hintText: '情景名称',
            onSubmitted: (_) => _submit(),
          ),
          const SizedBox(height: 10),
          SynapTextField(controller: _tag, hintText: '可选分组标签，如 日常 / 工作'),
        ],
      ),
      actions: [
        SynapButton(
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: () => Navigator.pop(context),
        ),
        SynapButton(
          label: '创建',
          kind: SynapButtonKind.primary,
          onPressed: _submit,
        ),
      ],
    );
  }
}

class _SidebarGroupHeader extends StatelessWidget {
  const _SidebarGroupHeader({required this.label, this.onAdd});

  final String label;
  final VoidCallback? onAdd;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 12, 4, 4),
      child: Row(
        children: [
          Expanded(child: Text(label, style: t.sectionLabelStyle)),
          if (onAdd != null)
            SynapIconButton(
              icon: Icons.add_rounded,
              tooltip: '新建情景',
              onPressed: onAdd,
            ),
        ],
      ),
    );
  }
}
