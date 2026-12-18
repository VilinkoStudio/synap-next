import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import '../backend/live_session.dart';
import '../backend/sync_pool.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'pool_pairing.dart';
import 'vault_directory_field.dart';

class VaultLibraryPane extends StatefulWidget {
  const VaultLibraryPane({super.key, required this.session});
  final LiveSessionController session;
  @override
  State<VaultLibraryPane> createState() => _VaultLibraryPaneState();
}

class _VaultLibraryPaneState extends State<VaultLibraryPane> {
  late final _path = TextEditingController(text: widget.session.localVaultDir);
  final _name = TextEditingController(text: '我的资料库');
  final _newPath = TextEditingController();
  bool _busy = false;
  String? _message;

  @override
  void dispose() {
    _path.dispose();
    _name.dispose();
    _newPath.dispose();
    super.dispose();
  }

  Future<void> _run(Future<void> Function() action) async {
    setState(() {
      _busy = true;
      _message = null;
    });
    try {
      await action();
    } catch (error) {
      if (mounted) setState(() => _message = '$error');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _open(String path) async {
    await maintainVault(path, 'inspect');
    await widget.session.switchMode(BackendMode.localFfi, localVaultDir: path);
    if (mounted) {
      setState(() {
        _path.text = path;
        _message = '已打开 ${widget.session.serverName}';
      });
    }
  }

  Future<void> _joinPool(SyncPool pool) async {
    if (_busy || widget.session.connecting) return;
    try {
      await showPoolPairing(
        context,
        session: widget.session,
        pool: pool,
        outgoing: false,
      );
    } catch (error) {
      if (mounted) setState(() => _message = '$error');
      return;
    }
    if (!mounted) return;
    final currentDir = widget.session.localVaultDir;
    if (_path.text != currentDir) {
      setState(() => _path.text = currentDir);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final session = widget.session;
    final busy = _busy || session.connecting;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (session.mode == BackendMode.localFfi) ...[
          Text('当前库 ${session.serverName}'),
          const SizedBox(height: 6),
          SelectableText(session.localVaultDir),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              SynapButton(
                label: '复制位置',
                onPressed: () => Clipboard.setData(
                  ClipboardData(text: session.localVaultDir),
                ),
              ),
              if (canRevealVaultDirectory)
                SynapButton(
                  label: '打开所在文件夹',
                  onPressed: busy
                      ? null
                      : () => _run(
                          () => revealVaultDirectory(session.localVaultDir),
                        ),
                ),
              SynapButton(
                label: '重新连接',
                onPressed: busy
                    ? null
                    : () => _run(() async {
                        await session.connect();
                        if (session.error != null) {
                          throw StateError(session.error!);
                        }
                        _message = '连接成功';
                      }),
              ),
            ],
          ),
        ],
        const SizedBox(height: 16),
        VaultDirectoryField(
          controller: _path,
          label: '打开已有库',
          enabled: !busy,
          onError: (error) => setState(() => _message = '$error'),
        ),
        const SizedBox(height: 8),
        SynapButton(
          label: '打开此库',
          onPressed: busy ? null : () => _run(() => _open(_path.text.trim())),
        ),
        const SizedBox(height: 12),
        if (session.settings?.recentVaults.isNotEmpty ?? false)
          const Text('最近使用'),
        for (final path in session.settings?.recentVaults ?? <String>[])
          ListTile(
            dense: true,
            leading: const Icon(Icons.history),
            title: Text(path, maxLines: 2, overflow: TextOverflow.ellipsis),
            onTap: busy ? null : () => _run(() => _open(path)),
          ),
        ExpansionTile(
          title: const Text('新建库'),
          childrenPadding: const EdgeInsets.symmetric(vertical: 8),
          children: [
            TextField(
              controller: _name,
              enabled: !busy,
              decoration: const InputDecoration(labelText: '库名称'),
            ),
            const SizedBox(height: 12),
            VaultDirectoryField(
              controller: _newPath,
              label: '新库目录（尚不存在）',
              enabled: !busy,
              newDirectory: true,
              onError: (error) => setState(() => _message = '$error'),
            ),
            const SizedBox(height: 12),
            const Text('新库默认不启用加密保护，可在安全与恢复中开启。'),
            const SizedBox(height: 8),
            SynapButton(
              label: '创建并打开',
              onPressed: busy
                  ? null
                  : () => _run(() async {
                      final path = _newPath.text.trim();
                      await maintainVault(
                        path,
                        'create',
                        argument: _name.text.trim(),
                      );
                      await _open(path);
                    }),
            ),
          ],
        ),
        if (session.mode == BackendMode.localFfi) ...[
          const SizedBox(height: 16),
          const Text('加入资料库'),
          const SizedBox(height: 6),
          Text(
            '通过另一台设备的邀请，在新的空目录中建立资料库副本；不会打开或覆盖当前资料库。',
            style: t.textStyle(SynapTextRole.caption),
          ),
          const SizedBox(height: 8),
          ListenableBuilder(
            listenable: session,
            builder: (context, _) {
              final pool = syncPoolOf(session);
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SynapButton(
                    key: const ValueKey('vault-join-pool'),
                    label: '加入资料库…',
                    icon: Icons.group_add_outlined,
                    onPressed: busy || pool == null
                        ? null
                        : () => _joinPool(pool),
                  ),
                  if (pool == null) ...[
                    const SizedBox(height: 4),
                    Text(
                      session.connecting
                          ? '正在准备本地库，连接完成后即可加入。'
                          : '当前本地库尚未就绪或此构建不支持通过邀请加入。',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ],
                ],
              );
            },
          ),
        ],
        if (busy) const LinearProgressIndicator(),
        if (_message != null)
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: SelectableText(_message!),
          ),
      ],
    );
  }
}
