import 'dart:convert';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:package_info_plus/package_info_plus.dart';
import '../backend/diagnostic_report.dart';
import '../backend/live_session.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';

class VaultDiagnosticsPane extends StatefulWidget {
  const VaultDiagnosticsPane({super.key, required this.session});
  final LiveSessionController session;
  @override
  State<VaultDiagnosticsPane> createState() => _VaultDiagnosticsPaneState();
}

class _VaultDiagnosticsPaneState extends State<VaultDiagnosticsPane> {
  String _version = '读取中';
  Map<String, dynamic> _local = {};
  Map<String, dynamic> _status = {};
  Map<String, dynamic> _catalog = {};
  String? _error;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final info = await PackageInfo.fromPlatform();
      if (!mounted) return;
      _version = '${info.version}+${info.buildNumber}';
    } catch (_) {
      _version = '暂不可用';
    }
    try {
      final session = widget.session;
      final backend = session.backend;
      final status = await backend?.status() ?? <String, dynamic>{};
      final catalog = await backend?.catalog() ?? <String, dynamic>{};
      final local =
          session.mode == BackendMode.localFfi && session.error == null
          ? await maintainVault(session.localVaultDir, 'diagnostics')
          : <String, dynamic>{};
      if (!mounted || !identical(backend, session.backend)) return;
      _status = status;
      _catalog = catalog;
      _local = local;
    } catch (error) {
      if (mounted) _error = '$error';
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final session = widget.session;
    final issues = _catalog['issues'] as List? ?? const [];
    final report = diagnosticReport(
      appVersion: _version,
      platform: kIsWeb ? 'web' : defaultTargetPlatform.name,
      mode: session.mode.name,
      connected:
          session.status != null && session.error == null && _error == null,
      status: _status,
      catalog: _catalog,
      local: _local,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('应用版本 $_version'),
        const SizedBox(height: 8),
        Text(
          '连接状态 ${session.connecting
              ? '连接中'
              : report['connected'] == true
              ? '已连接'
              : '未连接'}',
        ),
        if (_local.isNotEmpty) ...[
          const SizedBox(height: 8),
          Text('内核版本 ${_local['engine_version']} · 库配置格式 ${_local['format']}'),
          const SizedBox(height: 8),
          Text('卷文件 ${_local['volume_bytes']} 字节'),
        ],
        const SizedBox(height: 8),
        Text('加载问题 ${issues.length} 项'),
        if (issues.isNotEmpty)
          ExpansionTile(
            title: const Text('查看加载问题'),
            children: [
              SelectableText(
                const JsonEncoder.withIndent('  ').convert(issues),
              ),
            ],
          ),
        if (_error != null || session.error != null)
          SelectableText(_error ?? session.error!),
        const SizedBox(height: 12),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            SynapButton(
              label: '刷新诊断',
              onPressed: _busy || session.connecting ? null : _load,
            ),
            SynapButton(
              label: '重新连接',
              onPressed:
                  _busy ||
                      session.connecting ||
                      session.mode == BackendMode.demo
                  ? null
                  : () async {
                      await session.connect();
                      if (mounted) await _load();
                    },
            ),
            SynapButton(
              label: '复制脱敏报告',
              onPressed: _busy
                  ? null
                  : () async {
                      await Clipboard.setData(
                        ClipboardData(
                          text: const JsonEncoder.withIndent(
                            '  ',
                          ).convert(report),
                        ),
                      );
                      if (context.mounted) {
                        ScaffoldMessenger.of(context).showSnackBar(
                          const SnackBar(content: Text('诊断报告已复制')),
                        );
                      }
                    },
            ),
          ],
        ),
        const SizedBox(height: 8),
        const Text('报告包含版本、连接状态和数量统计。'),
        if (_busy) const LinearProgressIndicator(),
      ],
    );
  }
}
