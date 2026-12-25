import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_logo.dart';
import '../../design/synap_tokens.dart';
import '../live_node_page.dart';
import '../vault_diagnostics_pane.dart';
import 'settings_group.dart';

/// 分页：关于与调试
class AboutPane extends StatelessWidget {
  const AboutPane({
    super.key,
    required this.session,
    required this.bundledBackendAvailable,
  });

  final LiveSessionController session;
  final bool bundledBackendAvailable;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // 品牌卡片
        SynapSurface(
          padding: const EdgeInsets.all(16),
          child: Row(
            children: [
              Container(
                width: 52,
                height: 52,
                decoration: BoxDecoration(
                  color: settingsFieldFill(t),
                  borderRadius: BorderRadius.circular(t.cardRadius),
                  border: Border.all(color: t.border, width: t.borderWidth),
                ),
                alignment: Alignment.center,
                child: const SynapLogoMark(size: 36),
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Text(
                          'Synap',
                          style: t
                              .textStyle(SynapTextRole.title)
                              .copyWith(fontSize: 16),
                        ),
                        const SizedBox(width: 8),
                        SynapBadge(
                          label: bundledBackendAvailable ? 'Native' : 'Web',
                          tone: SynapTone.accent,
                        ),
                      ],
                    ),
                    const SizedBox(height: 3),
                    Text(
                      '单包多端客户端 · 零 UI 插件默认兜底宿主',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),
        // 环境与诊断卡片
        VaultDiagnosticsPane(
          key: ValueKey(
            '${session.mode}/${session.localVaultDir}/${session.nodeUrl}',
          ),
          session: session,
        ),
        const SizedBox(height: 14),
        // 开发者工具卡片
        SettingsGroupCard(
          header: SettingsCardHeader(
            icon: Icons.terminal_rounded,
            title: '协议检查器 (Lab)',
            subtitle: '直接调试 HTTP 查询、WebSocket 订阅帧与原始元数据目录。',
            trailing: SynapButton(
              label: '打开',
              icon: Icons.open_in_new_rounded,
              kind: SynapButtonKind.secondary,
              compact: true,
              onPressed: () {
                Navigator.of(context).pop();
                Navigator.of(context).push(
                  MaterialPageRoute(
                    builder: (_) => LiveNodePage(
                      nodeUrl: session.nodeUrl,
                      initialRemote: true,
                    ),
                  ),
                );
              },
            ),
          ),
          children: const [],
        ),
      ],
    );
  }
}
