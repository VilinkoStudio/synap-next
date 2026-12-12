import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import '../vault_library_pane.dart';

/// 分页 2：连接与库（本地 FFI / 远端 HTTP）
class ConnectionPane extends StatelessWidget {
  const ConnectionPane({
    super.key,
    required this.session,
    required this.bundledBackendAvailable,
    this.bundledInitError,
    required this.selectedMode,
    required this.onModeChanged,
    required this.urlController,
    required this.onApply,
  });

  final LiveSessionController session;
  final bool bundledBackendAvailable;
  final String? bundledInitError;
  final BackendMode selectedMode;
  final ValueChanged<BackendMode> onModeChanged;
  final TextEditingController urlController;
  final VoidCallback onApply;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final modeItems = <({BackendMode value, String label, IconData? icon})>[
      if (bundledBackendAvailable)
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
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('数据源模式', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSegment<BackendMode>(
          value: selectedMode,
          items: modeItems,
          onChanged: onModeChanged,
        ),
        const SizedBox(height: 16),
        if (selectedMode == BackendMode.localFfi) ...[
          VaultLibraryPane(session: session),
        ] else ...[
          Text('远端 synap-node 地址', style: t.sectionLabelStyle),
          const SizedBox(height: 6),
          SynapTextField(
            controller: urlController,
            prefixIcon: Icons.dns_outlined,
            hintText: 'http://127.0.0.1:8790',
          ),
          const SizedBox(height: 6),
          Text(
            '通过 HTTP 读取与 WebSocket watch 订阅同步投影窗口。',
            style: t.textStyle(SynapTextRole.caption),
          ),
        ],
        if (bundledInitError != null) ...[
          const SizedBox(height: 12),
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(10),
            child: Text(
              '本地 FFI 初始化提示：$bundledInitError',
              style: t.textStyle(SynapTextRole.caption).copyWith(color: t.warn),
            ),
          ),
        ],
        const SizedBox(height: 20),
        if (selectedMode != BackendMode.localFfi)
          SynapButton(
            label: '应用并连接',
            icon: Icons.check_rounded,
            kind: SynapButtonKind.primary,
            onPressed: session.connecting ? null : onApply,
          ),
      ],
    );
  }
}
