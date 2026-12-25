import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/ai_controller.dart';
import '../backend/demo_preset.dart';
import '../backend/live_session.dart';
import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import '../scene/host_containers.dart';
import '../backend/record_actions.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart' show shortId;
import 'connection_sheet.dart';
import 'desktop_search.dart';
import 'live_terminal.dart';
import 'scrolled_title.dart';
import 'mobile_workspace.dart';
import 'workspace_directory.dart';
import 'workspace_switcher.dart';
import 'workspace_history.dart';

/// 桌面窗口放得下常驻侧栏的最小宽度。
const double kWideBreakpoint = SynapBreakpoints.wideSidebar;

/// 桌面、浏览器和手机共用同一份扁平页面目录。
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
    _pastTitle.dispose();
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
    final viewport = widget.liveSession.workspace.viewport;
    final depth = viewport.entityStack.length;
    if (depth > 1) {
      viewport.popToDepth(depth - 2);
    } else {
      viewport.popToRoot();
    }
  }

  void _setLens(String id) =>
      widget.liveSession.workspace.viewport.setProjectionLens(id);

  void _openSearch() => setState(() => _searchVisible = !_searchVisible);
  Future<void> _newRecord() async {
    final live = widget.liveSession;
    final backend = live.backend;
    if (backend == null || !mounted) return;
    final viewport = live.workspace.viewport;
    final origin = viewport.origin;
    try {
      final target = await viewport.resolveCaptureContext();
      if (!mounted || !origin.isCurrent) return;
      final id = await openCreateForm(
        context,
        backend,
        live.catalog,
        create: (schema, args) {
          if (!origin.isCurrent) {
            throw StateError('当前页面已变化，请重新保存');
          }
          return createInScene(backend, schema, args, target);
        },
      );
      if (id != null && mounted && origin.isCurrent) {
        viewport.openEntity(id);
      }
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text('新建记录失败：$error')));
    }
  }

  void _syncHistory() {
    if (!kIsWeb) return;
    final live = widget.liveSession;
    final workspace = live.workspace;
    final viewport = workspace.viewport;
    if (live.catalog == null || live.connecting) return;
    final uri = _pendingLocation;
    _pendingLocation = null;
    if (uri != null && uri.path == '/workspace') {
      final page = workspace.pageById(uri.queryParameters['view']);
      if (page != null) {
        viewport.selectPage(page.id);
        for (final id in uri.queryParametersAll['record'] ?? const <String>[]) {
          viewport.openEntity(id);
        }
      }
    }
    final page = viewport.currentPage;
    if (page == null) return;
    final stack = viewport.entityStack;
    final current = Uri(
      path: '/workspace',
      queryParameters: {'view': page.id, if (stack.isNotEmpty) 'record': stack},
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
    final viewport = live.workspace.viewport;
    final entity = viewport.currentEntityId;
    final loaded = _entityHeading;
    final entityTitle =
        loaded != null &&
            identical(loaded.$1, live.backend) &&
            loaded.$2 == entity
        ? loaded.$3
        : '记录 ${shortId(entity ?? '')}';
    final title = entity != null
        ? entityTitle
        : (viewport.currentPage?.title ?? 'Synap');
    final lenses = <String, String>{
      if (entity == null && viewport.currentPage?.projection != null)
        for (final lens in HostLens.values) lens.name: lens.label,
    };
    final data = {
      'title': title,
      'back': entity != null,
      'lenses': lenses,
      'lensOrder': lenses.keys.toList(),
      'lens': viewport.projectionLens,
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

  /// 页内大标题是否已经滚出去。换页时换新的，旧页面迟到的通知改不到它。
  ValueNotifier<bool> _pastTitle = ValueNotifier(false);
  (String?, String?)? _titlePage;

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

  String? get _pinTitle {
    final session = widget.liveSession;
    final id = session.workspace.viewport.currentEntityId;
    final loaded = _entityHeading;
    if (id == null || loaded == null) return null;
    if (!identical(loaded.$1, session.backend) || loaded.$2 != id) return null;
    final title = loaded.$3.trim();
    return title.isEmpty ? null : title;
  }

  Widget _liveStage(LiveSessionController session) {
    final viewport = session.workspace.viewport;
    final id = viewport.currentEntityId;
    final backend = session.backend;
    return LiveSceneTerminal(
      key: ValueKey((backend, id, viewport.currentPage?.id)),
      session: session,
      viewport: viewport,
      ai: widget.aiController,
      stage: LiveHostStage(
        showProjectionHeading: true,
        onEntityTitle: (title) {
          if (mounted &&
              viewport.currentEntityId == id &&
              identical(backend, session.backend)) {
            final heading = (backend, id, title);
            if (_entityHeading != heading) {
              setState(() => _entityHeading = heading);
            }
          }
        },
        session: session,
        viewport: viewport,
        onOpenSettings: () => _openSettings(SettingsTab.connection),
        onSeedDemo: _seedDemo,
      ),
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
            widget.liveSession.workspace,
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
                    onWorkspaceSettings: () =>
                        _openSettings(SettingsTab.connection),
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

  /// 桌面宽屏壳：左侧页面目录、顶栏和主画布。
  Widget _buildDesktopShell(BuildContext context, {required bool isWide}) {
    final t = SynapTokens.of(context);
    final showPermanentSidebar = isWide && _sidebarExpanded;
    final viewport = widget.liveSession.workspace.viewport;
    final page = (viewport.currentPage?.id, viewport.currentEntityId);
    if (page != _titlePage) {
      _titlePage = page;
      _pastTitle = replaceScrolledTitleNotifier(_pastTitle);
    }

    final shell = Scaffold(
      key: _scaffoldKey,
      backgroundColor: t.canvasBg,
      drawer: showPermanentSidebar
          ? null
          : Drawer(
              width: 268,
              backgroundColor: t.sidebarBg,
              surfaceTintColor: Colors.transparent,
              child: SafeArea(
                child: _PageSidebar(
                  liveSession: widget.liveSession,
                  styleController: widget.styleController,
                  onSelectPage: (id) {
                    widget.liveSession.workspace.viewport.selectPage(id);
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
              child: _PageSidebar(
                liveSession: widget.liveSession,
                styleController: widget.styleController,
                onSelectPage: widget.liveSession.workspace.viewport.selectPage,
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
                    pastTitle: _pastTitle,
                    entityHeading: _pinTitle,
                    liveSession: widget.liveSession,
                    sidebarVisible: showPermanentSidebar,
                    onToggleSidebar: _toggleSidebar,
                    onSearch: _openSearch,
                    onBack: _back,
                  )
                else if (widget
                        .liveSession
                        .workspace
                        .viewport
                        .currentEntityId !=
                    null)
                  Align(
                    alignment: Alignment.centerRight,
                    child: SynapIconButton(
                      icon: Icons.push_pin_outlined,
                      tooltip: '将当前资料添加到侧栏',
                      onPressed: () => pinWorkspaceEntity(
                        context,
                        widget.liveSession.workspace.viewport,
                        title: _pinTitle,
                      ),
                    ),
                  ),
                if (!_nativeHeader && !t.flatHeaderBar) const SynapDivider(),
                Expanded(
                  child: ScrolledPastTitle(
                    past: _pastTitle,
                    child: _liveStage(widget.liveSession),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
    if (!_searchVisible) return shell;
    // 搜索浮在页面上，不推动正在读的内容。
    return Stack(
      children: [
        shell,
        Positioned.fill(
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: _openSearch,
            child: ColoredBox(
              color: Colors.black.withValues(alpha: t.isDark ? 0.36 : 0.12),
            ),
          ),
        ),
        Align(
          alignment: const Alignment(0, -0.62),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxWidth: 560,
              maxHeight: MediaQuery.sizeOf(context).height * .6,
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: WorkspaceSearch(
                items: workspaceDirectory(
                  widget.liveSession.workspace,
                  includeHidden: true,
                ),
                onClose: _openSearch,
                onOpen: (id) {
                  widget.liveSession.workspace.viewport.selectPage(id);
                  setState(() => _searchVisible = false);
                },
              ),
            ),
          ),
        ),
      ],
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
    required this.nativeCommands,
    required this.pastTitle,
    this.entityHeading,
  });

  final ValueListenable<bool> pastTitle;

  final LiveSessionController liveSession;
  final bool sidebarVisible;
  final VoidCallback onToggleSidebar;
  final VoidCallback onSearch, onBack;
  final bool nativeCommands;
  final String? entityHeading;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final viewport = liveSession.workspace.viewport;
    final stack = viewport.entityStack;
    final rootTitle = viewport.currentPage?.title ?? 'Synap';
    final showLens = stack.isEmpty && viewport.currentPage?.projection != null;
    final separator = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: Icon(Icons.chevron_right_rounded, size: 16, color: t.textMuted),
    );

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
              tooltip: sidebarVisible ? '收起侧栏' : '展开侧栏',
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
                  // 页内大标题还看得见时，顶栏不再重复一遍。
                  if (stack.isEmpty)
                    TitleWhenScrolled(
                      past: pastTitle,
                      child: _BreadcrumbItem(
                        label: rootTitle,
                        isCurrent: true,
                        onTap: null,
                      ),
                    )
                  else
                    _BreadcrumbItem(
                      label: rootTitle,
                      isCurrent: false,
                      onTap: viewport.popToRoot,
                    ),
                  for (var i = 0; i < stack.length; i++) ...[
                    if (i < stack.length - 1) separator,
                    if (i == stack.length - 1)
                      TitleWhenScrolled(
                        past: pastTitle,
                        child: Row(
                          children: [
                            separator,
                            _BreadcrumbItem(
                              label:
                                  entityHeading ??
                                  '记录 ${shortId(stack[i])}…',
                              isCurrent: true,
                              onTap: null,
                            ),
                          ],
                        ),
                      )
                    else
                      _BreadcrumbItem(
                        label: '记录 ${shortId(stack[i])}…',
                        isCurrent: false,
                        onTap: () => viewport.popToDepth(i),
                      ),
                  ],
                ],
              ),
            ),
          ),

          if (viewport.currentEntityId != null)
            SynapIconButton(
              icon: Icons.push_pin_outlined,
              tooltip: '将当前资料添加到侧栏',
              onPressed: () =>
                  pinWorkspaceEntity(context, viewport, title: entityHeading),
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
          if (showLens) ...[
            const SizedBox(width: 6),
            HostLensMenu(
              value: viewport.projectionLens,
              onChanged: viewport.setProjectionLens,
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
    return Semantics(
      button: true,
      child: Material(
        type: MaterialType.transparency,
        child: InkWell(
          onTap: onTap,
          mouseCursor: SystemMouseCursors.click,
          borderRadius: BorderRadius.circular(t.controlRadius),
          hoverColor: t.hoverBg,
          focusColor: t.hoverBg,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4),
            child: text,
          ),
        ),
      ),
    );
  }
}

/// 桌面与抽屉共用同一份工作区目录。
class _PageSidebar extends StatelessWidget {
  const _PageSidebar({
    required this.liveSession,
    required this.styleController,
    required this.onSelectPage,
    required this.onOpenSettings,
  });

  final LiveSessionController liveSession;
  final StyleController styleController;
  final ValueChanged<String> onSelectPage;
  final void Function([SettingsTab tab]) onOpenSettings;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final viewport = liveSession.workspace.viewport;

    return Container(
      color: t.sidebarBg,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 12, 12, 8),
            child: WorkspaceSwitcher(
              session: liveSession,
              onManage: () => onOpenSettings(SettingsTab.connection),
            ),
          ),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              children: [
                WorkspacePageDirectory(
                  viewport: viewport,
                  onOpen: onSelectPage,
                ),
              ],
            ),
          ),
          const SynapDivider(),
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 6, 8, 8),
            child: SynapNavTile(
              icon: Icons.settings_outlined,
              label: '设置',
              selected: false,
              onTap: () => onOpenSettings(SettingsTab.appearance),
            ),
          ),
        ],
      ),
    );
  }
}
