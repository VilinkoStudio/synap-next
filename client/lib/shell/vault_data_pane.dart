import 'dart:async';
import 'dart:convert';
import 'package:flutter/material.dart';
import '../backend/live_session.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';
import 'vault_directory_field.dart';

class VaultDataPane extends StatefulWidget {
  const VaultDataPane({super.key, required this.session});
  final LiveSessionController session;
  @override
  State<VaultDataPane> createState() => _VaultDataPaneState();
}

class _VaultDataPaneState extends State<VaultDataPane> {
  final _source = TextEditingController();
  final _destination = TextEditingController();
  final _backup = TextEditingController();
  final _restoreSource = TextEditingController();
  final _restoreTarget = TextEditingController();
  late final _directory = widget.session.localVaultDir;
  Map<String, dynamic>? _preview;
  bool _busy = false;
  String? _message;
  String? get _draft => _preview?['draft'] as String?;

  @override
  void dispose() {
    final id = _draft;
    if (id != null) {
      unawaited(
        maintainVault(
          _directory,
          'discard',
          argument: id,
        ).catchError((Object _) => <String, dynamic>{}),
      );
    }
    for (final controller in [
      _source,
      _destination,
      _backup,
      _restoreSource,
      _restoreTarget,
    ]) {
      controller.dispose();
    }
    super.dispose();
  }

  Future<void> _run(Future<String> Function() action) async {
    setState(() {
      _busy = true;
      _message = null;
    });
    try {
      final message = await action();
      if (mounted) setState(() => _message = message);
    } catch (error) {
      if (mounted) setState(() => _message = '$error');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Widget _field(
    TextEditingController controller,
    String label, {
    bool target = false,
  }) => VaultDirectoryField(
    controller: controller,
    label: label,
    newDirectory: target,
    enabled: !_busy && _draft == null,
    onError: (error) => setState(() => _message = '$error'),
  );

  @override
  Widget build(BuildContext context) {
    final session = widget.session;
    if (session.mode != BackendMode.localFfi) {
      return const Text('请连接原生客户端的本地库，以管理库文件、导入导出和备份。远端库可在所在节点管理。');
    }
    final ready =
        !_busy &&
        !session.connecting &&
        session.error == null &&
        session.status != null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('明文导入导出'),
        const SizedBox(height: 8),
        const Text('导出包含当前记录和插件源码，其中可能包含模型服务 API Key。历史版本与设备密钥保存在完整库备份中。'),
        const SizedBox(height: 16),
        _field(_destination, '导出到新目录', target: true),
        const SizedBox(height: 8),
        SynapButton(
          label: '导出明文',
          onPressed: !ready || _draft != null
              ? null
              : () => _run(() async {
                  final report = await maintainVault(
                    _directory,
                    'export',
                    argument: _destination.text.trim(),
                  );
                  final skipped = report['skipped'] as List;
                  return '已导出 ${report['entities']} 条记录、${report['plugins']} 个插件。\n${report['path']}'
                      '${skipped.isEmpty ? '' : '\n${skipped.length} 条记录未能导出\n${const JsonEncoder.withIndent('  ').convert(skipped)}'}';
                }),
        ),
        const Divider(height: 32),
        _field(_source, '从明文目录导入'),
        const SizedBox(height: 8),
        const Text('导入先生成草稿。检查新增、更新和插件变更后再应用。'),
        const SizedBox(height: 8),
        SynapButton(
          label: '预览导入',
          onPressed: !ready || _draft != null
              ? null
              : () => _run(() async {
                  final report = await maintainVault(
                    _directory,
                    'import',
                    argument: _source.text.trim(),
                  );
                  if (!mounted) {
                    if (report['draft'] != null) {
                      await maintainVault(
                        _directory,
                        'discard',
                        argument: report['draft'] as String,
                      );
                    }
                    return '';
                  }
                  _preview = report;
                  return report['draft'] == null
                      ? '导入存在错误，请修正文件后重试。'
                      : '草稿已准备好，确认后写入当前库。';
                }),
        ),
        if (_preview != null) ...[
          const SizedBox(height: 12),
          Text(
            '新增 ${_preview!['created']} · 更新 ${_preview!['updated']} · 相同 ${_preview!['unchanged']}',
          ),
          ExpansionTile(
            title: const Text('查看变更与错误详情'),
            children: [
              SelectableText(
                const JsonEncoder.withIndent('  ').convert(_preview),
              ),
            ],
          ),
          if (_draft != null)
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                SynapButton(
                  label: '确认导入',
                  kind: SynapButtonKind.primary,
                  onPressed: !ready
                      ? null
                      : () => _run(() async {
                          final changeset = _preview?['changeset'];
                          final root = changeset is Map
                              ? changeset['root']
                              : null;
                          if (root is! String || root.isEmpty) {
                            return '预览缺少草稿根，请重新预览导入。';
                          }
                          final result = await maintainVault(
                            _directory,
                            'apply',
                            argument: _draft,
                            expectedRoot: root,
                          );
                          if (result['applied'] != true) {
                            return '库内容已变化，请丢弃草稿并重新预览。';
                          }
                          _preview = null;
                          await session.connect();
                          if (session.error != null) {
                            return '导入已完成，重新连接失败。${session.error}';
                          }
                          return '导入已完成';
                        }),
                ),
                SynapButton(
                  label: '丢弃草稿',
                  onPressed: !ready
                      ? null
                      : () => _run(() async {
                          await maintainVault(
                            _directory,
                            'discard',
                            argument: _draft,
                          );
                          _preview = null;
                          return '草稿已丢弃';
                        }),
                ),
              ],
            ),
        ],
        const Divider(height: 32),
        const Text('完整库备份'),
        const SizedBox(height: 8),
        const Text('未启用保护的库可直接备份，完整副本可直接打开。已启用保护的库请使用安全与恢复中的加密备份。'),
        const SizedBox(height: 12),
        _field(_backup, '备份到新目录', target: true),
        const SizedBox(height: 8),
        SynapButton(
          label: '创建并验证备份',
          onPressed: !ready || _draft != null
              ? null
              : () => _run(() async {
                  final result = await maintainVault(
                    _directory,
                    'backup',
                    argument: _backup.text.trim(),
                  );
                  return '备份已创建并验证\n${result['path']}';
                }),
        ),
        ExpansionTile(
          title: const Text('从未加密保护的备份恢复'),
          children: [
            _field(_restoreSource, '备份目录'),
            const SizedBox(height: 12),
            _field(_restoreTarget, '恢复到新目录', target: true),
            const SizedBox(height: 12),
            SynapButton(
              label: '恢复并打开',
              onPressed: _busy || session.connecting || _draft != null
                  ? null
                  : () => _run(() async {
                      final target = _restoreTarget.text.trim();
                      await maintainVault(
                        _restoreSource.text.trim(),
                        'restore',
                        destination: target,
                      );
                      await session.switchMode(
                        BackendMode.localFfi,
                        localVaultDir: target,
                      );
                      return '备份已恢复并打开';
                    }),
            ),
          ],
        ),
        if (_busy) const LinearProgressIndicator(),
        if (_message != null)
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: SelectableText(_message!),
          ),
      ],
    );
  }
}
