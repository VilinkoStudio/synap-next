import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_logo.dart';
import '../../design/synap_tokens.dart';
import '../live_node_page.dart';
import '../vault_diagnostics_pane.dart';

/// 分页 4：关于与调试
class AboutPane extends StatelessWidget {
  const AboutPane({
    super.key,
    required this.session,
    required this.bundledBackendAvailable,
    required this.urlController,
  });

  final LiveSessionController session;
  final bool bundledBackendAvailable;
  final TextEditingController urlController;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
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
                label: bundledBackendAvailable ? 'Native' : 'Web',
                tone: SynapTone.accent,
              ),
            ],
          ),
        ),
        const SizedBox(height: 20),
        VaultDiagnosticsPane(
          key: ValueKey(
            '${session.mode}/${session.localVaultDir}/${session.nodeUrl}',
          ),
          session: session,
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
                    Text(
                      '协议检查器 (Lab)',
                      style: t.textStyle(SynapTextRole.subtitle),
                    ),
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
                        nodeUrl: urlController.text.trim(),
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
