import 'package:flutter/material.dart';

import '../design/platform_style.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/scene_model.dart';
import 'live_node_page.dart';

/// 设置弹窗：集中管理「平台设计规范切换」「明暗外观」以及「后端连接模式（内置 FFI / 远端 HTTP）」。
Future<void> showWorkspaceSettingsDialog(
  BuildContext context, {
  required StyleController styleController,
  required WorkspaceState state,
}) {
  return showDialog<void>(
    context: context,
    barrierColor: Colors.black.withValues(alpha: 0.32),
    builder: (_) => _WorkspaceSettingsDialog(
      styleController: styleController,
      state: state,
    ),
  );
}

class _WorkspaceSettingsDialog extends StatefulWidget {
  const _WorkspaceSettingsDialog({
    required this.styleController,
    required this.state,
  });

  final StyleController styleController;
  final WorkspaceState state;

  @override
  State<_WorkspaceSettingsDialog> createState() =>
      _WorkspaceSettingsDialogState();
}

class _WorkspaceSettingsDialogState extends State<_WorkspaceSettingsDialog> {
  late TextEditingController _urlCtrl;

  @override
  void initState() {
    super.initState();
    _urlCtrl = TextEditingController(text: widget.state.nodeUrl);
  }

  @override
  void dispose() {
    _urlCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final styleCtrl = widget.styleController;
    final state = widget.state;

    return ListenableBuilder(
      listenable: Listenable.merge([styleCtrl, state]),
      builder: (context, _) {
        return Dialog(
          insetPadding: const EdgeInsets.symmetric(horizontal: 20, vertical: 28),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 620, maxHeight: 680),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(18, 14, 12, 12),
                  child: Row(
                    children: [
                      Text('外观与连接', style: t.textStyle(SynapTextRole.title)),
                      const Spacer(),
                      SynapIconButton(
                        icon: Icons.close_rounded,
                        onPressed: () => Navigator.of(context).pop(),
                      ),
                    ],
                  ),
                ),
                const SynapDivider(),
                Flexible(
                  child: SingleChildScrollView(
                    padding: const EdgeInsets.all(18),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        // 1. 平台设计规范切换
                        Row(
                          children: [
                            Text('平台设计规范', style: t.sectionLabelStyle),
                            const Spacer(),
                            SynapBadge(
                              label: '本机：${styleCtrl.nativeStyle.shortLabel}',
                              tone: SynapTone.neutral,
                            ),
                          ],
                        ),
                        const SizedBox(height: 6),
                        Text(
                          '所有内部场景与插件共享同一份布局代码；这里只切换外壳与原子控件的平台规范。',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                        const SizedBox(height: 12),
                        Wrap(
                          spacing: 8,
                          runSpacing: 8,
                          children: [
                            for (final style in PlatformStyle.values)
                              SizedBox(
                                width: 184,
                                child: SynapSurface(
                                  selected: styleCtrl.style == style,
                                  padding: const EdgeInsets.all(10),
                                  onTap: () => styleCtrl.setStyle(style),
                                  child: Row(
                                    children: [
                                      Icon(
                                        style.icon,
                                        size: 18,
                                        color: styleCtrl.style == style
                                            ? t.accent
                                            : t.textSecondary,
                                      ),
                                      const SizedBox(width: 8),
                                      Expanded(
                                        child: Text(
                                          style.label,
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: TextStyle(
                                            fontSize: 13,
                                            fontWeight: styleCtrl.style == style
                                                ? FontWeight.w600
                                                : FontWeight.w400,
                                            color: t.textPrimary,
                                          ),
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                          ],
                        ),
                        const SizedBox(height: 20),

                        // 2. 明暗外观
                        Text('明暗外观', style: t.sectionLabelStyle),
                        const SizedBox(height: 8),
                        SynapSegment<ThemeAppearance>(
                          value: styleCtrl.appearance,
                          items: [
                            for (final a in ThemeAppearance.values)
                              (value: a, label: a.label, icon: a.icon),
                          ],
                          onChanged: styleCtrl.setAppearance,
                        ),
                        const SizedBox(height: 22),
                        const SynapDivider(),
                        const SizedBox(height: 18),

                        // 3. 数据源与部署形态说明（Web HTTP vs 原生内置 FFI）
                        Text('后端装配（单包多端 · 007 §一）', style: t.sectionLabelStyle),
                        const SizedBox(height: 6),
                        SynapSurface(
                          subtle: true,
                          padding: const EdgeInsets.all(12),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Row(
                                children: [
                                  SynapBadge(
                                    label: state.bundledBackendAvailable
                                        ? '原生端 · 内置本地内核 (FFI)'
                                        : 'Web 端 · 纯 Dart HTTP 薄客户端',
                                    tone: SynapTone.accent,
                                  ),
                                ],
                              ),
                              const SizedBox(height: 8),
                              Text(
                                state.bundledBackendAvailable
                                    ? '当前构建包含本地 synap-bridge（FFI），也可按需切到远端 synap-node（省空间模式）。'
                                      '当前场景模子使用内存演示数据，不受 bridge 进度阻塞。'
                                    : 'Web 端不编译 Rust/wasm，常驻通过 HTTP + WebSocket 连接远端 synap-node。'
                                      '当前场景模子使用内存演示数据，下方可随时直连真实节点验证。',
                                style: t.textStyle(SynapTextRole.caption)
                                    .copyWith(height: 1.55),
                              ),
                              if (state.bundledInitError != null) ...[
                                const SizedBox(height: 6),
                                Text(
                                  '本地 bridge 初始化提示（已自动降级到 UI 演示态）：${state.bundledInitError}',
                                  style: t.textStyle(SynapTextRole.caption)
                                      .copyWith(color: t.warn),
                                ),
                              ],
                            ],
                          ),
                        ),
                        const SizedBox(height: 12),
                        Row(
                          children: [
                            Expanded(
                              child: SynapTextField(
                                controller: _urlCtrl,
                                hintText: 'http://127.0.0.1:8790',
                                prefixIcon: Icons.dns_outlined,
                              ),
                            ),
                            const SizedBox(width: 8),
                            SynapButton(
                              label: '打开实时节点工作台',
                              kind: SynapButtonKind.secondary,
                              onPressed: () {
                                state.setDataMode(
                                  DataMode.remoteHttp,
                                  nodeUrl: _urlCtrl.text.trim(),
                                );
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
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}
