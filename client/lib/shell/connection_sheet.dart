import 'package:flutter/material.dart';

import '../backend/ai_controller.dart';
import '../backend/live_session.dart';
import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_logo.dart';
import '../design/synap_tokens.dart';
import '../scene/scene_model.dart';
import 'live_node_page.dart';
import 'vault_security_pane.dart';
import 'vault_library_pane.dart';
import 'vault_data_pane.dart';
import 'vault_diagnostics_pane.dart';

/// 设置页签索引。
enum SettingsTab { appearance, connection, data, security, ai, catalog, about }

/// 规范的桌面端多页分页设置框（左分类栏 + 右侧设置面板）：
/// - 外观：平台设计规范、明暗模式；
/// - 连接与库：本地 FFI / 远端 HTTP / 离线演示、库路径与节点 URL；
/// - AI 终端：内置场景终端 Worker 开关与 OpenAI-compatible 端点配置；
/// - 库与定义：实时目录元数据；
/// - 关于与调试：Synap 标志、协议检查器入口。
Future<void> showWorkspaceSettingsDialog(
  BuildContext context, {
  required StyleController styleController,
  required WorkspaceState state,
  required LiveSessionController liveSession,
  required AiController aiController,
  SettingsTab initialTab = SettingsTab.appearance,
}) {
  return showDialog<void>(
    context: context,
    barrierColor: Colors.black.withValues(alpha: 0.34),
    builder: (_) => _WorkspaceSettingsDialog(
      styleController: styleController,
      state: state,
      liveSession: liveSession,
      aiController: aiController,
      initialTab: initialTab,
    ),
  );
}

class _WorkspaceSettingsDialog extends StatefulWidget {
  const _WorkspaceSettingsDialog({
    required this.styleController,
    required this.state,
    required this.liveSession,
    required this.aiController,
    required this.initialTab,
  });

  final StyleController styleController;
  final WorkspaceState state;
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

  late bool _aiEnabled;
  late TextEditingController _aiBaseUrlCtrl;
  late TextEditingController _aiKeyCtrl;
  late TextEditingController _aiModelCtrl;
  String? _aiMessage;
  bool _fetchingModels = false;
  bool _savingAi = false;
  bool _loadedAi = false;

  @override
  void initState() {
    super.initState();
    _tab = widget.initialTab;
    _urlCtrl = TextEditingController(text: widget.liveSession.nodeUrl);
    _vaultCtrl = TextEditingController(text: widget.liveSession.localVaultDir);
    _selectedMode = widget.liveSession.mode;
    _aiEnabled = widget.aiController.enabled;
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
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('$error')));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final styleCtrl = widget.styleController;

    return ListenableBuilder(
      listenable: Listenable.merge(
        [styleCtrl, widget.state, widget.liveSession, widget.aiController],
      ),
      builder: (context, _) {
        return Dialog(
          clipBehavior: Clip.antiAlias,
          insetPadding: const EdgeInsets.symmetric(horizontal: 24, vertical: 28),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 740, maxHeight: 540),
            child: LayoutBuilder(
              builder: (context, constraints) {
                final narrow = constraints.maxWidth < 560;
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
                            child: Text('设置',
                                style: t.textStyle(SynapTextRole.title)),
                          ),
                          SynapNavTile(
                            icon: Icons.palette_outlined,
                            label: '外观',
                            selected: _tab == SettingsTab.appearance,
                            onTap: () =>
                                setState(() => _tab = SettingsTab.appearance),
                          ),
                          SynapNavTile(
                            icon: Icons.storage_outlined,
                            label: '连接与库',
                            selected: _tab == SettingsTab.connection,
                            onTap: () =>
                                setState(() => _tab = SettingsTab.connection),
                          ),
                          SynapNavTile(
                            icon: Icons.auto_awesome_outlined,
                            label: 'AI 终端',
                            selected: _tab == SettingsTab.ai,
                            trailing: widget.aiController.isConfigured
                                ? const SynapBadge(
                                    label: '已启用', tone: SynapTone.ok)
                                : null,
                            onTap: () => setState(() => _tab = SettingsTab.ai),
                          ),
                          SynapNavTile(
                            icon: Icons.import_export,
                            label: '数据与备份',
                            selected: _tab == SettingsTab.data,
                            onTap: () => setState(() => _tab = SettingsTab.data),
                          ),
                          SynapNavTile(
                            icon: Icons.lock_outline,
                            label: '安全与恢复',
                            selected: _tab == SettingsTab.security,
                            onTap: () =>
                                setState(() => _tab = SettingsTab.security),
                          ),
                          SynapNavTile(
                            icon: Icons.schema_outlined,
                            label: '库与定义',
                            selected: _tab == SettingsTab.catalog,
                            onTap: () =>
                                setState(() => _tab = SettingsTab.catalog),
                          ),
                          SynapNavTile(
                            icon: Icons.info_outline_rounded,
                            label: '关于与调试',
                            selected: _tab == SettingsTab.about,
                            onTap: () =>
                                setState(() => _tab = SettingsTab.about),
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
      SettingsTab.connection => '连接与库',
      SettingsTab.security => '安全与恢复',
      SettingsTab.data => '数据与备份',
      SettingsTab.ai => 'AI 终端',
      SettingsTab.catalog => '库与定义',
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
            SynapSegment<SettingsTab>(
              value: _tab,
              items: const [
                (value: SettingsTab.appearance, label: '外观', icon: null),
                (value: SettingsTab.connection, label: '连接', icon: null),
                (value: SettingsTab.security, label: '安全', icon: null),
                (value: SettingsTab.data, label: '数据', icon: null),
                (value: SettingsTab.ai, label: 'AI', icon: null),
                (value: SettingsTab.catalog, label: '定义', icon: null),
                (value: SettingsTab.about, label: '关于', icon: null),
              ],
              onChanged: (v) => setState(() => _tab = v),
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
        SettingsTab.appearance => _buildAppearancePane(t),
        SettingsTab.connection => _buildConnectionPane(t),
        SettingsTab.data => VaultDataPane(
          key: ValueKey('${widget.liveSession.mode}/${widget.liveSession.localVaultDir}'),
          session: widget.liveSession,
        ),
        SettingsTab.security => VaultSecurityPane(
          key: ValueKey(widget.liveSession.localVaultDir),
          session: widget.liveSession,
        ),
        SettingsTab.ai => _buildAiPane(t),
        SettingsTab.catalog => _buildCatalogPane(t),
        SettingsTab.about => _buildAboutPane(t),
      },
    );
  }

  /// 分页 1：外观（暗色模式 + 平台设计规范）
  Widget _buildAppearancePane(SynapTokens t) {
    final styleCtrl = widget.styleController;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('明暗模式', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSegment<ThemeAppearance>(
          value: styleCtrl.appearance,
          items: [
            for (final a in ThemeAppearance.values)
              (value: a, label: a.label, icon: a.icon),
          ],
          onChanged: styleCtrl.setAppearance,
        ),
        const SizedBox(height: 24),
        Row(
          children: [
            Text('平台设计规范', style: t.sectionLabelStyle),
            const Spacer(),
            SynapBadge(
              label: '当前本机：${styleCtrl.nativeStyle.shortLabel}',
              tone: SynapTone.neutral,
            ),
          ],
        ),
        const SizedBox(height: 6),
        Text(
          '外壳与基础控件贴合对应平台设计规范；内部页面与默认兜底渲染全平台共享同一套代码。',
          style: t.textStyle(SynapTextRole.caption),
        ),
        const SizedBox(height: 12),
        for (final style in PlatformStyle.values) ...[
          SynapSurface(
            selected: styleCtrl.style == style,
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            onTap: () => styleCtrl.setStyle(style),
            child: Row(
              children: [
                Icon(
                  style.icon,
                  size: 18,
                  color: styleCtrl.style == style ? t.accent : t.textSecondary,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        style.label,
                        style: TextStyle(
                          fontSize: 13.5,
                          fontWeight: styleCtrl.style == style
                              ? FontWeight.w600
                              : FontWeight.w500,
                          color: t.textPrimary,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        style.description,
                        style: t.textStyle(SynapTextRole.caption),
                      ),
                    ],
                  ),
                ),
                if (styleCtrl.style == style)
                  Icon(Icons.check_rounded, size: 17, color: t.accent),
              ],
            ),
          ),
          const SizedBox(height: 8),
        ],
      ],
    );
  }

  /// 分页 2：连接与库（本地 FFI / 远端 HTTP / 离线演示）
  Widget _buildConnectionPane(SynapTokens t) {
    final modeItems = <({BackendMode value, String label, IconData? icon})>[
      if (widget.state.bundledBackendAvailable)
        (
          value: BackendMode.localFfi,
          label: '本地内核 (FFI)',
          icon: Icons.memory_rounded,
        ),
      const (
        value: BackendMode.remoteHttp,
        label: '远端节点 (HTTP)',
        icon: Icons.dns_outlined,
      ),
      const (
        value: BackendMode.demo,
        label: '离线演示',
        icon: Icons.palette_outlined,
      ),
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('数据源模式', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSegment<BackendMode>(
          value: _selectedMode,
          items: modeItems,
          onChanged: (v) => setState(() => _selectedMode = v),
        ),
        const SizedBox(height: 16),
        if (_selectedMode == BackendMode.localFfi) ...[
          VaultLibraryPane(session: widget.liveSession),
        ] else if (_selectedMode == BackendMode.remoteHttp) ...[
          Text('远端 synap-node 地址', style: t.sectionLabelStyle),
          const SizedBox(height: 6),
          SynapTextField(
            controller: _urlCtrl,
            prefixIcon: Icons.dns_outlined,
            hintText: 'http://127.0.0.1:8790',
          ),
          const SizedBox(height: 6),
          Text(
            '通过 HTTP 读取与 WebSocket watch 订阅同步投影窗口。',
            style: t.textStyle(SynapTextRole.caption),
          ),
        ] else
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Text(
              '离线演示模式使用内置内存场景数据，可随时查看排版效果与 013 场景终端草稿审阅交互。',
              style: t.textStyle(SynapTextRole.caption).copyWith(height: 1.55),
            ),
          ),
        if (widget.state.bundledInitError != null) ...[
          const SizedBox(height: 12),
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(10),
            child: Text(
              '本地 FFI 初始化提示：${widget.state.bundledInitError}',
              style: t.textStyle(SynapTextRole.caption).copyWith(color: t.warn),
            ),
          ),
        ],
        const SizedBox(height: 20),
        if (_selectedMode != BackendMode.localFfi) SynapButton(
          label: '应用并连接',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: widget.liveSession.connecting ? null : _applyConnection,
        ),
      ],
    );
  }

  /// 分页 3：模型服务随库同步，本机 Worker 按库启用。
  Widget _buildAiPane(SynapTokens t) {
    final ai = widget.aiController;
    if (!ai.ready) {
      _loadedAi = false;
      return Text(ai.lastError ?? (widget.liveSession.isLive ? '正在加载当前库的模型配置…' : '请先连接要配置的库。'));
    }
    if (!_loadedAi) {
      _loadedAi = true;
      _aiEnabled = ai.enabled;
      _aiBaseUrlCtrl.text = ai.baseUrl;
      _aiModelCtrl.text = ai.model;
      _aiKeyCtrl.clear();
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SynapSurface(
          subtle: true,
          padding: const EdgeInsets.all(12),
          child: Row(
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('在本机为此库启用 AI Worker',
                        style: t.textStyle(SynapTextRole.subtitle)),
                    const SizedBox(height: 2),
                    Text(
                      '关闭时终端仍可 0ms 写入或使用 /new；开启后后台按场景串行消费输入并生成可预览草稿。',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 12),
              SynapSwitch(
                value: _aiEnabled,
                onChanged: ai.supported ? (v) => setState(() => _aiEnabled = v) : null,
              ),
            ],
          ),
        ),
        const SizedBox(height: 16),
        Text('OpenAI-compatible Base URL', style: t.sectionLabelStyle),
        const SizedBox(height: 6),
        SynapTextField(
          controller: _aiBaseUrlCtrl,
          prefixIcon: Icons.link_rounded,
          hintText: 'https://api.openai.com/v1',
        ),
        const SizedBox(height: 14),
        Text('Model', style: t.sectionLabelStyle),
        const SizedBox(height: 6),
        Row(
          children: [
            Expanded(
              child: SynapTextField(
                controller: _aiModelCtrl,
                prefixIcon: Icons.memory_rounded,
                hintText: 'gpt-4.1-mini / deepseek-chat / qwen-plus',
              ),
            ),
            const SizedBox(width: 8),
            SynapButton(
              label: _fetchingModels ? '获取中…' : '获取列表',
              icon: Icons.playlist_add_check_rounded,
              kind: SynapButtonKind.secondary,
              onPressed: _fetchingModels ? null : _pickModelFromServer,
            ),
          ],
        ),
        const SizedBox(height: 14),
        Text('API Key（随当前库同步和导出）',
            style: t.sectionLabelStyle),
        const SizedBox(height: 6),
        TextField(
          controller: _aiKeyCtrl,
          obscureText: true,
          style: TextStyle(fontSize: 14, color: t.textPrimary),
          decoration: InputDecoration(
            hintText: ai.hasApiKey ? '已配置密钥（留空保持不变）' : 'sk-...',
            hintStyle: TextStyle(fontSize: 14, color: t.textMuted),
            prefixIcon: Icon(Icons.key_rounded, size: 18, color: t.textMuted),
            isDense: true,
            filled: true,
            fillColor: t.surfaceSubtleBg,
            contentPadding:
                const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            enabledBorder: OutlineInputBorder(
              borderRadius: BorderRadius.circular(t.controlRadius),
              borderSide: BorderSide(color: t.border, width: t.borderWidth),
            ),
            focusedBorder: OutlineInputBorder(
              borderRadius: BorderRadius.circular(t.controlRadius),
              borderSide: BorderSide(color: t.accent, width: 1.4),
            ),
          ),
        ),
        if (_aiMessage != null) ...[
          const SizedBox(height: 10),
          Text(
            _aiMessage!,
            style: t.textStyle(SynapTextRole.caption).copyWith(color: t.accent),
          ),
        ],
        const SizedBox(height: 18),
        SynapButton(
          label: '保存并生效',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: _savingAi ? null : () async {
            setState(() => _savingAi = true);
            try {
              await ai.configure(
                enabled: _aiEnabled,
                baseUrl: _aiBaseUrlCtrl.text.trim(),
                apiKey: _aiKeyCtrl.text.trim(),
                model: _aiModelCtrl.text.trim(),
              );
              if (mounted) {
                _aiKeyCtrl.clear();
                setState(() => _aiMessage = '模型配置已保存到当前库。');
              }
            } catch (e) {
              if (mounted) setState(() => _aiMessage = '配置失败：$e');
            } finally {
              if (mounted) setState(() => _savingAi = false);
            }
          },
        ),
      ],
    );
  }

  Future<void> _pickModelFromServer() async {
    final baseUrl = _aiBaseUrlCtrl.text.trim();
    if (baseUrl.isEmpty) {
      setState(() => _aiMessage = '请先填写 OpenAI-compatible Base URL。');
      return;
    }
    setState(() {
      _fetchingModels = true;
      _aiMessage = null;
    });
    try {
      final models = await widget.aiController.fetchModels(
        baseUrl: baseUrl,
        apiKey: _aiKeyCtrl.text.trim(),
      );
      if (!mounted) return;
      setState(() => _fetchingModels = false);
      if (models.isEmpty) {
        setState(() => _aiMessage = '未从服务器获取到可用模型。');
        return;
      }
      final picked = await showDialog<String>(
        context: context,
        builder: (_) => _ModelPickerDialog(
          models: models,
          initialModel: _aiModelCtrl.text.trim(),
        ),
      );
      if (!mounted || picked == null) return;
      setState(() {
        _aiModelCtrl.text = picked;
        _aiMessage = '已选择模型：$picked（点击「保存并生效」后应用）';
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _fetchingModels = false;
        _aiMessage = '获取模型列表失败：$e';
      });
    }
  }

  /// 分页 4：库与定义（原侧栏里的 catalog 元数据统一收到设置里）
  Widget _buildCatalogPane(SynapTokens t) {
    final session = widget.liveSession;
    if (!session.isLive) {
      return SynapSurface(
        subtle: true,
        padding: const EdgeInsets.all(14),
        child: Text(
          '当前处于离线演示模式。切换到「本地内核 (FFI)」或「远端节点 (HTTP)」后，'
          '这里会展示当前库实际加载的插件、Schema、Trait 与投影定义。',
          style: t.textStyle(SynapTextRole.caption).copyWith(height: 1.55),
        ),
      );
    }

    Widget group(String title, List<String> items) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('$title (${items.length})', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          if (items.isEmpty)
            Text('暂无', style: t.textStyle(SynapTextRole.caption))
          else
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final item in items)
                  SynapBadge(label: item, tone: SynapTone.neutral),
              ],
            ),
        ],
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                '当前库：${session.serverName} · root ${session.shortRoot}',
                style: t.textStyle(SynapTextRole.subtitle),
              ),
            ),
            SynapButton(
              label: '刷新',
              icon: Icons.refresh_rounded,
              kind: SynapButtonKind.ghost,
              compact: true,
              onPressed: session.connect,
            ),
          ],
        ),
        const SizedBox(height: 16),
        group('投影 Projections', session.projections),
        const SizedBox(height: 16),
        group(
          '数据类型 Schemas',
          [for (final s in session.schemas) '${s['id'] ?? s['name'] ?? s}'],
        ),
        const SizedBox(height: 16),
        group(
          '能力 Traits',
          [for (final tr in session.traits) '${tr['id'] ?? tr['name'] ?? tr}'],
        ),
        const SizedBox(height: 16),
        group(
          '插件 Plugins',
          [for (final p in session.plugins) '${p['name'] ?? p['id'] ?? p}'],
        ),
      ],
    );
  }

  /// 分页 4：关于与调试
  Widget _buildAboutPane(SynapTokens t) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SynapSurface(
          subtle: true,
          padding: const EdgeInsets.all(16),
          child: Row(
            children: [
              const SynapLogoMark(size: 44),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('Synap', style: t.textStyle(SynapTextRole.title)),
                    const SizedBox(height: 4),
                    Text(
                      '单包多端客户端 · 零 UI 插件默认兜底宿主',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ],
                ),
              ),
              SynapBadge(
                label: widget.state.bundledBackendAvailable ? 'Native' : 'Web',
                tone: SynapTone.accent,
              ),
            ],
          ),
        ),
        const SizedBox(height: 20),
        VaultDiagnosticsPane(
          key: ValueKey('${widget.liveSession.mode}/${widget.liveSession.localVaultDir}/${widget.liveSession.nodeUrl}'),
          session: widget.liveSession,
        ),
        const SizedBox(height: 20),
        Text('开发者工具', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSurface(
          padding: const EdgeInsets.all(14),
          child: Row(
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('协议检查器 (Lab)',
                        style: t.textStyle(SynapTextRole.subtitle)),
                    const SizedBox(height: 2),
                    Text(
                      '直接调试 HTTP 查询、WebSocket 订阅帧与原始元数据目录。',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 10),
              SynapButton(
                label: '打开',
                kind: SynapButtonKind.secondary,
                compact: true,
                onPressed: () {
                  Navigator.of(context).pop();
                  Navigator.of(context).push(
                    MaterialPageRoute(
                      builder: (_) => LiveNodePage(
                        nodeUrl: _urlCtrl.text.trim(),
                        initialRemote: true,
                      ),
                    ),
                  );
                },
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _ModelPickerDialog extends StatefulWidget {
  const _ModelPickerDialog({
    required this.models,
    required this.initialModel,
  });

  final List<String> models;
  final String initialModel;

  @override
  State<_ModelPickerDialog> createState() => _ModelPickerDialogState();
}

class _ModelPickerDialogState extends State<_ModelPickerDialog> {
  final TextEditingController _searchCtrl = TextEditingController();
  String _query = '';

  @override
  void dispose() {
    _searchCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final q = _query.trim().toLowerCase();
    final filtered = q.isEmpty
        ? widget.models
        : widget.models.where((m) => m.toLowerCase().contains(q)).toList();

    return Dialog(
      backgroundColor: Colors.transparent,
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 460, maxHeight: 520),
        child: SynapSurface(
          padding: const EdgeInsets.all(18),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Icon(Icons.memory_rounded, size: 18, color: t.accent),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '选择模型 (${filtered.length}/${widget.models.length})',
                      style: t.textStyle(SynapTextRole.subtitle),
                    ),
                  ),
                  IconButton(
                    icon: Icon(Icons.close_rounded,
                        size: 18, color: t.textMuted),
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              SynapTextField(
                controller: _searchCtrl,
                prefixIcon: Icons.search_rounded,
                hintText: '搜索模型名称…',
                autofocus: true,
                onChanged: (v) => setState(() => _query = v),
              ),
              const SizedBox(height: 10),
              Expanded(
                child: filtered.isEmpty
                    ? Center(
                        child: Text(
                          '没有匹配的模型',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      )
                    : ListView.separated(
                        itemCount: filtered.length,
                        separatorBuilder: (_, __) => const SizedBox(height: 2),
                        itemBuilder: (context, index) {
                          final model = filtered[index];
                          final selected = model == widget.initialModel;
                          return SynapNavTile(
                            icon: selected
                                ? Icons.check_circle_rounded
                                : Icons.circle_outlined,
                            label: model,
                            selected: selected,
                            compact: true,
                            onTap: () => Navigator.of(context).pop(model),
                          );
                        },
                      ),
              ),
              const SizedBox(height: 10),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: [
                  SynapButton(
                    label: '取消',
                    kind: SynapButtonKind.secondary,
                    compact: true,
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}
