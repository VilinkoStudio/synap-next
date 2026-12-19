import 'package:flutter/material.dart';

import '../backend/ai_controller.dart';
import '../backend/live_session.dart';
import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'plugin_catalog_pane.dart';
import 'settings_panes/about_pane.dart';
import 'settings_panes/ai_pane.dart';
import 'settings_panes/appearance_pane.dart';
import 'settings_panes/connection_pane.dart';
import 'settings_panes/sidebar_pane.dart';
import 'settings_panes/stats_pane.dart';
import 'settings_panes/sync_pane.dart';
import 'vault_data_pane.dart';
import 'vault_security_pane.dart';

/// 设置页签索引。
enum SettingsTab {
  appearance,
  sidebar,
  connection,
  sync,
  data,
  security,
  ai,
  catalog,
  stats,
  about,
}

/// 规范的桌面端多页分页设置框（左分类栏 + 右侧设置面板）：
/// - 外观：平台设计规范、明暗模式；
/// - 连接与库：本地 FFI / 远端 HTTP、库路径与节点 URL；
/// - 同步：本地内核的 synap-relay 对端；远端节点由 `--relay` 启动参数管理；
/// - AI 终端：场景终端整理助手的 OpenAI-compatible 端点配置（配好即自动整理）；
/// - 插件与定义：实时目录元数据；
/// - 库统计：只读数量与客户端往返耗时；
/// - 关于与调试：Synap 标志、协议检查器入口。
Future<void> showWorkspaceSettingsDialog(
  BuildContext context, {
  required StyleController styleController,
  required bool bundledBackendAvailable,
  String? bundledInitError,
  required LiveSessionController liveSession,
  required AiController aiController,
  SettingsTab initialTab = SettingsTab.appearance,
}) {
  return showDialog<void>(
    context: context,
    barrierColor: Colors.black.withValues(alpha: 0.34),
    builder: (_) => _WorkspaceSettingsDialog(
      styleController: styleController,
      bundledBackendAvailable: bundledBackendAvailable,
      bundledInitError: bundledInitError,
      liveSession: liveSession,
      aiController: aiController,
      initialTab: initialTab,
    ),
  );
}

class _WorkspaceSettingsDialog extends StatefulWidget {
  const _WorkspaceSettingsDialog({
    required this.styleController,
    required this.bundledBackendAvailable,
    this.bundledInitError,
    required this.liveSession,
    required this.aiController,
    required this.initialTab,
  });

  final StyleController styleController;
  final bool bundledBackendAvailable;
  final String? bundledInitError;
  final LiveSessionController liveSession;
  final AiController aiController;
  final SettingsTab initialTab;

  @override
  State<_WorkspaceSettingsDialog> createState() =>
      _WorkspaceSettingsDialogState();
}

class _WorkspaceSettingsDialogState extends State<_WorkspaceSettingsDialog> {
  late SettingsTab _tab;
  late TextEditingController _urlCtrl;
  late TextEditingController _vaultCtrl;
  late BackendMode _selectedMode;

  late TextEditingController _aiBaseUrlCtrl;
  late TextEditingController _aiKeyCtrl;
  late TextEditingController _aiModelCtrl;

  @override
  void initState() {
    super.initState();
    _tab = widget.initialTab;
    _urlCtrl = TextEditingController(text: widget.liveSession.nodeUrl);
    _vaultCtrl = TextEditingController(text: widget.liveSession.localVaultDir);
    _selectedMode = widget.liveSession.mode;
    _aiBaseUrlCtrl = TextEditingController(text: widget.aiController.baseUrl);
    _aiKeyCtrl = TextEditingController();
    _aiModelCtrl = TextEditingController(text: widget.aiController.model);
  }

  @override
  void dispose() {
    _urlCtrl.dispose();
    _vaultCtrl.dispose();
    _aiBaseUrlCtrl.dispose();
    _aiKeyCtrl.dispose();
    _aiModelCtrl.dispose();
    super.dispose();
  }

  Future<void> _applyConnection() async {
    try {
      await widget.liveSession.switchMode(
        _selectedMode,
        nodeUrl: _urlCtrl.text.trim(),
        localVaultDir: _vaultCtrl.text.trim(),
      );
      if (mounted) Navigator.of(context).pop();
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('$error')));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final styleCtrl = widget.styleController;

    return ListenableBuilder(
      listenable: Listenable.merge([
        styleCtrl,
        widget.liveSession,
        widget.aiController,
      ]),
      builder: (context, _) {
        return Dialog(
          clipBehavior: Clip.antiAlias,
          insetPadding: const EdgeInsets.symmetric(
            horizontal: 24,
            vertical: 28,
          ),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 740, maxHeight: 540),
            child: LayoutBuilder(
              builder: (context, constraints) {
                final narrow =
                    constraints.maxWidth < SynapBreakpoints.dialogNarrow;
                if (narrow) {
                  return Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      _buildTopBar(t, showTabs: true),
                      const SynapDivider(),
                      Expanded(child: _buildActivePane(t)),
                    ],
                  );
                }

                return Row(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    // 左侧设置分类栏
                    Container(
                      width: 192,
                      color: t.sidebarBg,
                      padding: const EdgeInsets.fromLTRB(10, 14, 10, 12),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          Padding(
                            padding: const EdgeInsets.fromLTRB(10, 2, 8, 12),
                            child: Text(
                              '设置',
                              style: t.textStyle(SynapTextRole.title),
                            ),
                          ),
                          Expanded(
                            child: SingleChildScrollView(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: [
                                  SynapNavTile(
                                    icon: Icons.palette_outlined,
                                    label: '外观',
                                    selected: _tab == SettingsTab.appearance,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.appearance,
                                    ),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.view_sidebar_outlined,
                                    label: '侧栏',
                                    selected: _tab == SettingsTab.sidebar,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.sidebar,
                                    ),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.storage_outlined,
                                    label: '连接与库',
                                    selected: _tab == SettingsTab.connection,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.connection,
                                    ),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.sync_rounded,
                                    label: '同步',
                                    selected: _tab == SettingsTab.sync,
                                    onTap: () =>
                                        setState(() => _tab = SettingsTab.sync),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.auto_awesome_outlined,
                                    label: 'AI 终端',
                                    selected: _tab == SettingsTab.ai,
                                    trailing: widget.aiController.isConfigured
                                        ? const SynapBadge(
                                            label: '已启用',
                                            tone: SynapTone.ok,
                                          )
                                        : null,
                                    onTap: () =>
                                        setState(() => _tab = SettingsTab.ai),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.import_export,
                                    label: '数据与备份',
                                    selected: _tab == SettingsTab.data,
                                    onTap: () =>
                                        setState(() => _tab = SettingsTab.data),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.lock_outline,
                                    label: '安全与恢复',
                                    selected: _tab == SettingsTab.security,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.security,
                                    ),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.schema_outlined,
                                    label: '插件与定义',
                                    selected: _tab == SettingsTab.catalog,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.catalog,
                                    ),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.query_stats_outlined,
                                    label: '库统计',
                                    selected: _tab == SettingsTab.stats,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.stats,
                                    ),
                                  ),
                                  SynapNavTile(
                                    icon: Icons.info_outline_rounded,
                                    label: '关于与调试',
                                    selected: _tab == SettingsTab.about,
                                    onTap: () => setState(
                                      () => _tab = SettingsTab.about,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                    const SynapDivider(vertical: true, pane: true),
                    // 右侧分页内容区
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _buildTopBar(t, showTabs: false),
                          const SynapDivider(),
                          Expanded(child: _buildActivePane(t)),
                        ],
                      ),
                    ),
                  ],
                );
              },
            ),
          ),
        );
      },
    );
  }

  Widget _buildTopBar(SynapTokens t, {required bool showTabs}) {
    final title = switch (_tab) {
      SettingsTab.appearance => '外观',
      SettingsTab.sidebar => '侧栏',
      SettingsTab.connection => '连接与库',
      SettingsTab.sync => '同步',
      SettingsTab.security => '安全与恢复',
      SettingsTab.data => '数据与备份',
      SettingsTab.ai => 'AI 终端',
      SettingsTab.catalog => '插件与定义',
      SettingsTab.stats => '库统计',
      SettingsTab.about => '关于与调试',
    };
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 12, 12, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Text(title, style: t.textStyle(SynapTextRole.title)),
              const Spacer(),
              SynapIconButton(
                icon: Icons.close_rounded,
                tooltip: '关闭设置',
                onPressed: () => Navigator.of(context).pop(),
              ),
            ],
          ),
          if (showTabs) ...[
            const SizedBox(height: 10),
            LayoutBuilder(
              builder: (context, constraints) {
                // 窄屏可横向滚动；固定最小宽度也保证 Cupertino 分段控件
                // 始终拿到有限宽度，不会因无界约束而崩。
                final width = constraints.maxWidth < 480
                    ? 480.0
                    : constraints.maxWidth;
                return SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: SizedBox(
                    width: width,
                    child: SynapSegment<SettingsTab>(
                      value: _tab,
                      items: const [
                        (
                          value: SettingsTab.appearance,
                          label: '外观',
                          icon: null,
                        ),
                        (value: SettingsTab.sidebar, label: '侧栏', icon: null),
                        (
                          value: SettingsTab.connection,
                          label: '连接',
                          icon: null,
                        ),
                        (value: SettingsTab.sync, label: '同步', icon: null),
                        (value: SettingsTab.security, label: '安全', icon: null),
                        (value: SettingsTab.data, label: '数据', icon: null),
                        (value: SettingsTab.ai, label: 'AI', icon: null),
                        (value: SettingsTab.catalog, label: '插件', icon: null),
                        (value: SettingsTab.stats, label: '统计', icon: null),
                        (value: SettingsTab.about, label: '关于', icon: null),
                      ],
                      onChanged: (v) => setState(() => _tab = v),
                    ),
                  ),
                );
              },
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildActivePane(SynapTokens t) {
    return SingleChildScrollView(
      padding: const EdgeInsets.all(20),
      child: switch (_tab) {
        SettingsTab.appearance => AppearancePane(
          styleController: widget.styleController,
        ),
        SettingsTab.sidebar => SidebarPane(session: widget.liveSession),
        SettingsTab.connection => ConnectionPane(
          session: widget.liveSession,
          bundledBackendAvailable: widget.bundledBackendAvailable,
          bundledInitError: widget.bundledInitError,
          selectedMode: _selectedMode,
          onModeChanged: (v) => setState(() => _selectedMode = v),
          urlController: _urlCtrl,
          onApply: _applyConnection,
        ),
        SettingsTab.sync => SyncPane(session: widget.liveSession),
        SettingsTab.data => VaultDataPane(
          key: ValueKey(
            '${widget.liveSession.mode}/${widget.liveSession.localVaultDir}',
          ),
          session: widget.liveSession,
        ),
        SettingsTab.security => VaultSecurityPane(
          key: ValueKey(widget.liveSession.localVaultDir),
          session: widget.liveSession,
        ),
        SettingsTab.ai => AiPane(
          aiController: widget.aiController,
          baseUrlController: _aiBaseUrlCtrl,
          apiKeyController: _aiKeyCtrl,
          modelController: _aiModelCtrl,
        ),
        SettingsTab.catalog => PluginCatalogPane(
          key: ObjectKey(widget.liveSession.backend),
          session: widget.liveSession,
        ),
        SettingsTab.stats => StatsPane(
          key: ValueKey(
            '${widget.liveSession.mode}/${widget.liveSession.generation}/${widget.liveSession.localVaultDir}/${widget.liveSession.nodeUrl}',
          ),
          session: widget.liveSession,
        ),
        SettingsTab.about => AboutPane(
          session: widget.liveSession,
          bundledBackendAvailable: widget.bundledBackendAvailable,
          urlController: _urlCtrl,
        ),
      },
    );
  }
}
