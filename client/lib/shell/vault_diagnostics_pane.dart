import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:package_info_plus/package_info_plus.dart';

import '../backend/diagnostic_report.dart';
import '../backend/live_session.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'settings_panes/settings_group.dart';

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
  bool _showIssues = false;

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
    final t = SynapTokens.of(context);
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
    final connected = report['connected'] == true;
    final (statusLabel, statusTone) = session.connecting
        ? ('连接中', SynapTone.accent)
        : connected
        ? ('已连接', SynapTone.ok)
        : ('未连接', SynapTone.warn);
    final errText = _error ?? session.error;

    return SettingsGroupCard(
      header: SettingsCardHeader(
        icon: Icons.monitor_heart_outlined,
        iconTone: statusTone,
        title: '环境与诊断',
        badge: SynapBadge(label: statusLabel, tone: statusTone),
        trailing: SynapIconButton(
          icon: Icons.refresh_rounded,
          tooltip: '刷新诊断',
          onPressed: _busy || session.connecting ? null : _load,
        ),
      ),
      showProgress: _busy,
      footer: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final note = Text(
              '脱敏报告仅含版本、连接状态与数量统计',
              style: t.textStyle(SynapTextRole.caption).copyWith(fontSize: 11.5),
            );
            final buttons = Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                SynapButton(
                  label: '重新连接',
                  icon: Icons.sync_rounded,
                  compact: true,
                  onPressed: _busy || session.connecting
                      ? null
                      : () async {
                          await session.connect();
                          if (mounted) await _load();
                        },
                ),
                SynapButton(
                  label: '复制脱敏报告',
                  icon: Icons.copy_rounded,
                  compact: true,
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
            );
            if (constraints.maxWidth < 380) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  note,
                  const SizedBox(height: 8),
                  buttons,
                ],
              );
            }
            return Row(
              children: [
                Expanded(child: note),
                const SizedBox(width: 10),
                buttons,
              ],
            );
          },
        ),
      ),
      children: [
        SettingsKvRow(label: '应用版本', value: _version, monospace: true),
        SettingsKvRow(
          label: '连接模式',
          value: session.mode == BackendMode.localFfi ? '本地内核 (FFI)' : '远端节点',
        ),
        if (_local.isNotEmpty) ...[
          SettingsKvRow(
            label: '内核版本',
            value: '${_local['engine_version']}',
            monospace: true,
            trailing: SynapBadge(
              label: 'format ${_local['format']}',
              tone: SynapTone.neutral,
            ),
          ),
          SettingsKvRow(
            label: '卷文件',
            value: '${_local['volume_bytes']} 字节',
            monospace: true,
          ),
        ],
        SettingsKvRow(
          label: '加载问题',
          value: '${issues.length} 项',
          valueColor: issues.isEmpty ? t.ok : t.warn,
          trailing: issues.isEmpty
              ? null
              : InkWell(
                  onTap: () => setState(() => _showIssues = !_showIssues),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        _showIssues ? '收起' : '查看',
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(color: t.accent),
                      ),
                      Icon(
                        _showIssues
                            ? Icons.keyboard_arrow_up_rounded
                            : Icons.keyboard_arrow_down_rounded,
                        size: 16,
                        color: t.accent,
                      ),
                    ],
                  ),
                ),
        ),
        if (issues.isNotEmpty && _showIssues)
          Container(
            color: settingsFieldFill(t),
            padding: const EdgeInsets.all(12),
            child: SelectableText(
              const JsonEncoder.withIndent('  ').convert(issues),
              style: t.textStyle(SynapTextRole.code).copyWith(fontSize: 11.5),
            ),
          ),
        if (errText != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
            child: SettingsNoticeBanner(
              icon: Icons.error_outline_rounded,
              text: errText,
              tone: SynapTone.danger,
              selectable: true,
            ),
          ),
      ],
    );
  }
}
