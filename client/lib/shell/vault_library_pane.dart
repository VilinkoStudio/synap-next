import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import '../backend/live_session.dart';
import '../backend/sync_pool.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'pool_pairing.dart';
import 'vault_directory_field.dart';

enum VaultLibraryFlow { open, create }

/// 本地库操作：打开已有库、创建工作区、邀请加入，以及当前本地库的路径工具。
class VaultLibraryPane extends StatefulWidget {
  const VaultLibraryPane({
    super.key,
    required this.session,
    this.flow,
    this.showCurrentTools = true,
    this.showJoin = true,
    this.showLibraryForms = true,
  });

  final LiveSessionController session;
  final VaultLibraryFlow? flow;
  final bool showCurrentTools;
  final bool showJoin;
  final bool showLibraryForms;

  @override
  State<VaultLibraryPane> createState() => _VaultLibraryPaneState();
}

class _VaultLibraryPaneState extends State<VaultLibraryPane> {
  late final _path = TextEditingController(text: widget.session.localVaultDir);
  final _openName = TextEditingController();
  final _createName = TextEditingController(text: '我的资料库');
  final _newPath = TextEditingController();
  bool _busy = false;
  String? _message;

  @override
  void dispose() {
    _path.dispose();
    _openName.dispose();
    _createName.dispose();
    _newPath.dispose();
    super.dispose();
  }

  Future<void> _run(Future<void> Function() action) async {
    if (_busy || widget.session.connecting) return;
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

  Future<void> _open(String path, {String? workspaceName}) async {
    await maintainVault(path, 'inspect');
    await widget.session.switchMode(
      BackendMode.localFfi,
      localVaultDir: path,
      workspaceName: workspaceName,
    );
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

  bool get _showOpen =>
      widget.showLibraryForms &&
      (widget.flow == null || widget.flow == VaultLibraryFlow.open);

  bool get _showCreate =>
      widget.showLibraryForms &&
      (widget.flow == null || widget.flow == VaultLibraryFlow.create);

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final session = widget.session;
    final busy = _busy || session.connecting;
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (widget.showCurrentTools &&
                session.mode == BackendMode.localFfi) ...[
              Text('当前库 ${session.serverName}'),
              const SizedBox(height: 6),
              SelectableText(session.localVaultDir),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  SynapButton(
                    label: '复制路径',
                    onPressed: () => Clipboard.setData(
                      ClipboardData(text: session.localVaultDir),
                    ),
                  ),
                  if (canRevealVaultDirectory)
                    SynapButton(
                      label: '打开文件夹',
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
              const SizedBox(height: 16),
            ],
            if (_showOpen) ...[
              Text('打开已有库', style: t.sectionLabelStyle),
              const SizedBox(height: 8),
              SynapTextField(
                key: const ValueKey('workspace-open-name'),
                controller: _openName,
                hintText: '工作区名称（可选）',
                enabled: !busy,
              ),
              const SizedBox(height: 8),
              VaultDirectoryField(
                controller: _path,
                label: '已有库目录',
                enabled: !busy,
                onError: (error) => setState(() => _message = '$error'),
              ),
              const SizedBox(height: 8),
              SynapButton(
                key: const ValueKey('workspace-open-submit'),
                label: '打开此库',
                onPressed: busy
                    ? null
                    : () => _run(() {
                        final name = _openName.text.trim();
                        return _open(
                          _path.text.trim(),
                          workspaceName: name.isEmpty ? null : name,
                        );
                      }),
              ),
              const SizedBox(height: 16),
            ],
            if (_showCreate) ...[
              Text('创建工作区', style: t.sectionLabelStyle),
              const SizedBox(height: 8),
              SynapTextField(
                key: const ValueKey('workspace-create-name'),
                controller: _createName,
                hintText: '工作区名称',
                enabled: !busy,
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
              Text(
                '新库默认不启用加密保护，可在安全与恢复中开启。',
                style: t.textStyle(SynapTextRole.caption),
              ),
              const SizedBox(height: 8),
              SynapButton(
                key: const ValueKey('workspace-create-submit'),
                label: '创建并打开',
                kind: SynapButtonKind.primary,
                onPressed: busy
                    ? null
                    : () => _run(() async {
                        final name = _createName.text.trim();
                        if (name.isEmpty) {
                          throw StateError('请填写工作区名称');
                        }
                        final path = _newPath.text.trim();
                        await maintainVault(path, 'create', argument: name);
                        await _open(path, workspaceName: name);
                      }),
              ),
              const SizedBox(height: 16),
            ],
            if (widget.showJoin && session.mode == BackendMode.localFfi) ...[
              const Text('加入资料库'),
              const SizedBox(height: 6),
              Text(
                '通过另一台设备的邀请，在新的空目录中建立资料库副本；不会打开或覆盖当前资料库。',
                style: t.textStyle(SynapTextRole.caption),
              ),
              const SizedBox(height: 8),
              Builder(
                builder: (context) {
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
      },
    );
  }
}
