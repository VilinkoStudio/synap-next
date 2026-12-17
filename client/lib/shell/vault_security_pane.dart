import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/vault_security.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';

/// Local protection remains accessible even when opening the vault failed.
class VaultSecurityPane extends StatefulWidget {
  const VaultSecurityPane({super.key, required this.session});
  final LiveSessionController session;

  @override
  State<VaultSecurityPane> createState() => _VaultSecurityPaneState();
}

class _VaultSecurityPaneState extends State<VaultSecurityPane> {
  final _code = TextEditingController();
  final _destination = TextEditingController();
  final _source = TextEditingController();
  final _restoreDestination = TextEditingController();
  Map<String, dynamic>? _protection;
  Map<String, dynamic>? _prepared;
  bool _savedCode = false;
  bool _busy = false;
  String? _message;
  bool _failed = false;

  String get _directory => widget.session.localVaultDir;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _prepared?.clear();
    _code.dispose();
    _destination.dispose();
    _source.dispose();
    _restoreDestination.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    if (widget.session.mode != BackendMode.localFfi) return;
    try {
      final result = await vaultProtection(_directory);
      if (mounted) setState(() => _protection = result);
    } catch (e) {
      if (mounted) {
        setState(() {
          _protection ??= {'custody': 'unknown'};
          _message = '$e';
          _failed = true;
        });
      }
    }
  }

  Future<void> _run(Future<String> Function() action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _message = null;
    });
    try {
      final message = await action();
      if (mounted) {
        setState(() {
          _message = message;
          _failed = false;
        });
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _message = '$e';
          _failed = true;
        });
      }
    } finally {
      await _load();
      if (mounted) setState(() => _busy = false);
    }
  }

  String _normalized(String code) =>
      code.replaceAll(RegExp(r'[\s-]'), '').toUpperCase();

  Future<String> _activate() async {
    final prepared = _prepared!;
    if (_normalized(_code.text) !=
        _normalized(prepared['recovery_code'] as String)) {
      throw StateError('请重新输入刚刚保存的恢复码');
    }
    await activateVaultProtection(
      _directory,
      _code.text.trim(),
      prepared['device_id'] as String,
      prepared['master_key'] as String,
    );
    prepared.clear();
    _prepared = null;
    _code.clear();
    await widget.session.connect();
    if (widget.session.error != null) throw StateError(widget.session.error!);
    return '已启用库保护，并通过系统密钥库重新打开。请创建一份加密备份。';
  }

  Future<String> _recover() async {
    await recoverVault(_directory, _code.text.trim());
    _code.clear();
    await widget.session.connect();
    if (widget.session.error != null) throw StateError(widget.session.error!);
    return '恢复成功，已将本机解锁密钥保存到系统密钥库。';
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final session = widget.session;
    if (session.mode != BackendMode.localFfi) {
      final custody = session.status?['custody'];
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('当前库保护', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          Text(
            custody == 'embedded'
                ? '节点的密钥随库保存。'
                : custody == 'external'
                ? '节点的密钥由库文件外部保管。'
                : '节点尚未报告密钥保管方式。',
          ),
          const SizedBox(height: 12),
          if (session.mode == BackendMode.remoteHttp) ...[
            Text(
              Uri.tryParse(session.nodeUrl)?.scheme == 'https'
                  ? '通过 HTTPS 连接，节点可以读取记录。'
                  : '通过 HTTP 明文连接，节点可以读取记录。',
            ),
            const SizedBox(height: 8),
            const Text('请在节点所在设备管理密钥与备份。'),
          ],
        ],
      );
    }
    if (_protection == null) {
      return _message == null
          ? const LinearProgressIndicator()
          : Text(_message!, style: t.textStyle(SynapTextRole.caption));
    }
    final external = _protection?['custody'] == 'external';
    final connected = session.status != null && session.error == null;
    final verified = _protection?['verified_at_ms'] as int?;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('本地库加密', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        Text(
          external
              ? '密钥由库文件外部保管'
              : _protection?['custody'] == 'embedded'
              ? '未启用加密保护（默认）'
              : '当前库尚未打开',
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        const SizedBox(height: 6),
        Text(
          external
              ? '使用系统密钥库打开。重装系统或密钥丢失后，可以用恢复码重新解锁。'
              : '默认无需密码或恢复码即可打开。开启加密保护后，解锁密钥交由系统密钥库保管。',
          style: t.textStyle(SynapTextRole.caption),
        ),
        if (_protection?['recovery_error'] != null) ...[
          const SizedBox(height: 8),
          Text(
            _protection!['recovery_error'] as String,
            style: TextStyle(color: t.warn),
          ),
        ],
        if (verified != null) ...[
          const SizedBox(height: 8),
          Text(
            '恢复码验证时间 ${DateTime.fromMillisecondsSinceEpoch(verified).toLocal()}',
            style: t.textStyle(SynapTextRole.caption),
          ),
        ],
        const SizedBox(height: 16),
        if (connected && _prepared == null)
          SynapButton(
            label: external ? '更换恢复码' : '开启加密保护',
            icon: Icons.lock_outline,
            onPressed: _busy
                ? null
                : () => _run(() async {
                    _prepared = await prepareVaultProtection(_directory);
                    _savedCode = false;
                    return '请将恢复码保存到密码管理器或离线记录中。';
                  }),
          ),
        if (_prepared != null && !_savedCode) ...[
          const Text('恢复码可以解锁此库和它的加密备份。请保存在其他安全位置。'),
          const SizedBox(height: 8),
          SelectableText(_prepared!['recovery_code'] as String),
          const SizedBox(height: 12),
          SynapButton(
            label: '已保存，继续验证',
            onPressed: _busy
                ? null
                : () {
                    setState(() {
                      _savedCode = true;
                      _code.clear();
                    });
                  },
          ),
        ],
        if ((_prepared == null && external) ||
            (_prepared != null && _savedCode)) ...[
          Text('恢复码', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          TextField(
            controller: _code,
            obscureText: true,
            autocorrect: false,
            enableSuggestions: false,
            decoration: const InputDecoration(
              hintText: 'SR1-…',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 12),
          if (_prepared != null) ...[
            Text(external ? '旧备份仍需使用旧恢复码。更换后请创建新备份。' : '启用保护前保存的旧库副本仍带有解锁密钥。'),
            const SizedBox(height: 8),
            SynapButton(
              label: external ? '验证并更换恢复码' : '验证并启用保护',
              onPressed: _busy ? null : () => _run(_activate),
            ),
          ] else
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                if (connected)
                  SynapButton(
                    label: '验证恢复码',
                    onPressed: _busy
                        ? null
                        : () => _run(() async {
                            await verifyVaultRecovery(
                              _directory,
                              _code.text.trim(),
                            );
                            _code.clear();
                            return '恢复码验证成功。';
                          }),
                  ),
                SynapButton(
                  label: '用恢复码重新解锁',
                  onPressed: _busy ? null : () => _run(_recover),
                ),
              ],
            ),
        ],
        if (external && connected) ...[
          const SizedBox(height: 24),
          Text('加密备份', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          const Text('备份包含卷文件和加密恢复记录。请将备份与恢复码分别妥善保存。'),
          const SizedBox(height: 8),
          SynapTextField(controller: _destination, hintText: '新备份目录的完整路径'),
          const SizedBox(height: 8),
          SynapButton(
            label: '验证恢复码并创建备份',
            onPressed: _busy
                ? null
                : () => _run(() async {
                    if (_destination.text.trim().isEmpty) {
                      throw StateError('请填写新的备份目录');
                    }
                    await backupVault(
                      _directory,
                      _code.text.trim(),
                      _destination.text.trim(),
                    );
                    _code.clear();
                    return '加密备份已创建，并通过重新打开验证。';
                  }),
          ),
        ],
        const SizedBox(height: 24),
        ExpansionTile(
          title: const Text('从加密备份恢复'),
          tilePadding: EdgeInsets.zero,
          children: [
            const Text('恢复到一个新目录，然后使用恢复码打开。请保留完整的备份目录。'),
            const SizedBox(height: 8),
            SynapTextField(controller: _source, hintText: '备份目录的完整路径'),
            const SizedBox(height: 8),
            SynapTextField(
              controller: _restoreDestination,
              hintText: '新的恢复目录完整路径',
            ),
            if (!external && _prepared == null) ...[
              const SizedBox(height: 8),
              TextField(
                controller: _code,
                obscureText: true,
                autocorrect: false,
                enableSuggestions: false,
                decoration: const InputDecoration(labelText: '恢复码'),
              ),
            ],
            const SizedBox(height: 8),
            SynapButton(
              label: '恢复并打开',
              onPressed: _busy || _prepared != null
                  ? null
                  : () => _run(() async {
                      final source = _source.text.trim();
                      final destination = _restoreDestination.text.trim();
                      if (source.isEmpty || destination.isEmpty) {
                        throw StateError('请填写备份目录和新目录');
                      }
                      await restoreVault(
                        source,
                        destination,
                        _code.text.trim(),
                      );
                      _code.clear();
                      await session.switchMode(
                        BackendMode.localFfi,
                        localVaultDir: destination,
                      );
                      if (session.error != null) {
                        throw StateError(session.error!);
                      }
                      return '已恢复并打开，解锁密钥已保存到系统密钥库。';
                    }),
            ),
          ],
        ),
        if (_busy)
          const Padding(
            padding: EdgeInsets.only(top: 12),
            child: LinearProgressIndicator(),
          ),
        if (_message != null)
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: Text(
              _message!,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: _failed ? t.warn : t.textSecondary),
            ),
          ),
      ],
    );
  }
}
