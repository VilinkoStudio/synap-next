import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:package_info_plus/package_info_plus.dart';

import '../../backend/live_session.dart';
import '../../backend/sync_peers.dart';
import '../../backend/sync_pool.dart';
import '../../design/synap_kit.dart';
import '../sync/device_section.dart';
import '../sync/relay_section.dart';
import '../sync/sync_report.dart';
import '../sync/sync_rows.dart';

/// 设置页：同步。
///
/// 同步属于当前打开的本地库：先是它在哪些设备上，再是可选的中继。连着远端
/// 节点时由节点自己管理，这里只说明去哪里配。
class SyncPane extends StatelessWidget {
  const SyncPane({super.key, required this.session});

  final LiveSessionController session;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        if (session.mode != BackendMode.localFfi) {
          return const _Elsewhere(
            icon: Icons.dns_outlined,
            title: '这份资料库在远端节点上',
            body: '同步由那个节点自己管理。给它加中继，请在启动参数里写 --relay。',
          );
        }
        if (session.connecting) {
          return const _Elsewhere(
            icon: Icons.hourglass_empty_rounded,
            title: '正在打开资料库',
            body: '打开以后就能看到它在哪些设备上。',
          );
        }
        final pool = syncPoolOf(session);
        final relays = _relaysOf(session.backend);
        if (pool == null && relays == null) {
          return const _Elsewhere(
            icon: Icons.lock_outline_rounded,
            title: '资料库还没有打开',
            body: '请先在「工作区」重新连接，或在「安全与恢复」里解锁。',
          );
        }
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (pool != null)
              DeviceSection(key: ObjectKey(pool), session: session, pool: pool),
            if (relays != null) ...[
              const SizedBox(height: 26),
              RelaySection(key: ObjectKey(relays), relays: relays),
            ],
            const SizedBox(height: 26),
            Align(
              alignment: Alignment.centerLeft,
              child: _CopyReport(pool: pool, relays: relays),
            ),
          ],
        );
      },
    );
  }
}

SyncPeers? _relaysOf(Object? backend) {
  if (backend is! SyncPeerHost) return null;
  try {
    return backend.syncPeers;
  } on StateError {
    return null;
  }
}

class _Elsewhere extends StatelessWidget {
  const _Elsewhere({
    required this.icon,
    required this.title,
    required this.body,
  });

  final IconData icon;
  final String title;
  final String body;

  @override
  Widget build(BuildContext context) => SynapSurface(
    padding: EdgeInsets.zero,
    child: SyncStatement(icon: icon, title: title, body: body),
  );
}

class _CopyReport extends StatefulWidget {
  const _CopyReport({required this.pool, required this.relays});

  final SyncPool? pool;
  final SyncPeers? relays;

  @override
  State<_CopyReport> createState() => _CopyReportState();
}

class _CopyReportState extends State<_CopyReport> {
  bool _copied = false;

  Future<void> _copy() async {
    var app = defaultTargetPlatform.name;
    try {
      final info = await PackageInfo.fromPlatform();
      app = '${info.version}+${info.buildNumber}/$app';
    } catch (_) {
      // 读不到版本号也照样给出其余内容。
    }
    await Clipboard.setData(
      ClipboardData(
        text: syncReport(
          pool: widget.pool?.snapshot,
          relays: widget.relays?.peers ?? const [],
          app: app,
        ),
      ),
    );
    if (mounted) setState(() => _copied = true);
  }

  @override
  Widget build(BuildContext context) => Tooltip(
    message: '只有状态和时间，不含名称、地址、密钥和资料内容',
    child: SynapButton(
      key: const ValueKey('sync-copy-report'),
      label: _copied ? '已复制诊断信息' : '复制诊断信息',
      icon: _copied ? Icons.check_rounded : Icons.content_copy_rounded,
      kind: SynapButtonKind.ghost,
      compact: true,
      onPressed: _copy,
    ),
  );
}
