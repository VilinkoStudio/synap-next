import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../backend/live_session.dart';
import '../../backend/vault_maintenance.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import '../vault_library_pane.dart';
import '../workspace_settings_widgets.dart';

enum _PaneFlow { none, create, open, remote }

/// 分页：本机工作区列表。本地库与远端节点共用同一列表。
class ConnectionPane extends StatefulWidget {
  const ConnectionPane({
    super.key,
    required this.session,
    required this.bundledBackendAvailable,
    this.bundledInitError,
  });

  final LiveSessionController session;
  final bool bundledBackendAvailable;
  final String? bundledInitError;

  @override
  State<ConnectionPane> createState() => _ConnectionPaneState();
}

class _ConnectionPaneState extends State<ConnectionPane> {
  final _remoteName = TextEditingController();
  final _remoteUrl = TextEditingController();
  _PaneFlow _flow = _PaneFlow.none;
  bool _busy = false;
  String? _message;

  LiveSessionController get session => widget.session;

  bool get _localAvailable =>
      widget.bundledBackendAvailable && widget.bundledInitError == null;

  bool get _locked => _busy || session.connecting;

  @override
  void dispose() {
    _remoteName.dispose();
    _remoteUrl.dispose();
    super.dispose();
  }

  List<DeviceWorkspace> get _visibleWorkspaces {
    final items = session.workspaces;
    if (_localAvailable) return items;
    return [
      for (final item in items)
        if (item.mode == BackendMode.remoteHttp) item,
    ];
  }

  DeviceWorkspace? get _current {
    if (session.workspaces.isEmpty) return null;
    return session.currentWorkspace;
  }

  Future<void> _run(Future<void> Function() action) async {
    if (_locked) return;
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

  Future<void> _switchTo(DeviceWorkspace entry) async {
    final current = _current;
    if (current != null && current.id == entry.id) return;
    await _run(() => session.switchWorkspace(entry));
  }

  Future<void> _rename(DeviceWorkspace entry) async {
    if (_locked) return;
    final name = await showRenameWorkspaceDialog(
      context,
      currentName: entry.name,
    );
    if (name == null || !mounted) return;
    await _run(() => session.renameWorkspace(entry, name));
  }

  Future<void> _remove(DeviceWorkspace entry) async {
    final current = _current;
    if (_locked || (current != null && current.id == entry.id)) return;
    final confirmed = await showRemoveWorkspaceDialog(context, entry: entry);
    if (!confirmed || !mounted) return;
    await _run(() => session.removeWorkspace(entry));
  }

  Future<void> _reconnect() async {
    await _run(() async {
      await session.connect();
      if (session.error != null) {
        throw StateError(session.error!);
      }
      _message = '连接成功';
    });
  }

  Future<void> _addRemote() async {
    await _run(() async {
      final name = _remoteName.text.trim();
      if (name.isEmpty) throw StateError('请填写工作区名称');
      final urlError = validateRemoteNodeUrl(_remoteUrl.text);
      if (urlError != null) throw StateError(urlError);
      await session.switchMode(
        BackendMode.remoteHttp,
        nodeUrl: _remoteUrl.text.trim(),
        workspaceName: name,
      );
      _remoteName.clear();
      _remoteUrl.clear();
      _flow = _PaneFlow.none;
      _message = '已添加并连接到 $name';
    });
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        final t = SynapTokens.of(context);
        final current = _current;
        final workspaces = _visibleWorkspaces;
        final localCurrent =
            current != null && current.mode == BackendMode.localFfi;
        return Column(
          key: const ValueKey('workspace-settings'),
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('工作区', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            Text(
              _localAvailable
                  ? '本机保存的工作区。点一项即可切换；列表只存在这台设备上，不会写入资料库。'
                  : '此环境只连接远端节点。点一项即可切换；列表只存在这台设备上。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            const SizedBox(height: 12),
            if (workspaces.isEmpty)
              SynapSurface(
                subtle: true,
                padding: const EdgeInsets.all(12),
                child: Text(
                  _localAvailable
                      ? '还没有工作区。可以创建本地库、打开已有库，或添加远端节点。'
                      : '还没有远端工作区。添加一个节点地址即可开始。',
                  style: t.textStyle(SynapTextRole.caption),
                ),
              )
            else
              for (final entry in workspaces)
                WorkspaceTile(
                  entry: entry,
                  selected: current != null && current.id == entry.id,
                  enabled: !_locked,
                  onSwitch: () => _switchTo(entry),
                  onRename: () => _rename(entry),
                  onRemove: current != null && current.id == entry.id
                      ? null
                      : () => _remove(entry),
                  onReconnect: current != null && current.id == entry.id
                      ? _reconnect
                      : null,
                ),
            if (current != null) ...[
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  SynapButton(
                    key: const ValueKey('workspace-copy-location'),
                    label: localCurrent ? '复制路径' : '复制地址',
                    onPressed: () => Clipboard.setData(
                      ClipboardData(text: current.location),
                    ),
                  ),
                  if (localCurrent && canRevealVaultDirectory)
                    SynapButton(
                      key: const ValueKey('workspace-reveal'),
                      label: '打开文件夹',
                      onPressed: _locked
                          ? null
                          : () => _run(
                              () => revealVaultDirectory(current.location),
                            ),
                    ),
                ],
              ),
            ],
            const SizedBox(height: 16),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                if (_localAvailable)
                  SynapButton(
                    key: const ValueKey('workspace-create'),
                    label: '创建工作区',
                    icon: Icons.create_new_folder_outlined,
                    kind: _flow == _PaneFlow.create
                        ? SynapButtonKind.primary
                        : SynapButtonKind.secondary,
                    onPressed: _locked
                        ? null
                        : () => setState(() {
                            _flow = _flow == _PaneFlow.create
                                ? _PaneFlow.none
                                : _PaneFlow.create;
                            _message = null;
                          }),
                  ),
                if (_localAvailable)
                  SynapButton(
                    key: const ValueKey('workspace-open'),
                    label: '打开已有库',
                    icon: Icons.folder_open,
                    kind: _flow == _PaneFlow.open
                        ? SynapButtonKind.primary
                        : SynapButtonKind.secondary,
                    onPressed: _locked
                        ? null
                        : () => setState(() {
                            _flow = _flow == _PaneFlow.open
                                ? _PaneFlow.none
                                : _PaneFlow.open;
                            _message = null;
                          }),
                  ),
                SynapButton(
                  key: const ValueKey('workspace-add-remote'),
                  label: '添加远端节点',
                  icon: Icons.dns_outlined,
                  kind: _flow == _PaneFlow.remote
                      ? SynapButtonKind.primary
                      : SynapButtonKind.secondary,
                  onPressed: _locked
                      ? null
                      : () => setState(() {
                          _flow = _flow == _PaneFlow.remote
                              ? _PaneFlow.none
                              : _PaneFlow.remote;
                          _message = null;
                        }),
                ),
              ],
            ),
            if (_localAvailable && _flow == _PaneFlow.create) ...[
              const SizedBox(height: 12),
              VaultLibraryPane(
                session: session,
                flow: VaultLibraryFlow.create,
                showCurrentTools: false,
                showJoin: false,
              ),
            ],
            if (_localAvailable && _flow == _PaneFlow.open) ...[
              const SizedBox(height: 12),
              VaultLibraryPane(
                session: session,
                flow: VaultLibraryFlow.open,
                showCurrentTools: false,
                showJoin: false,
              ),
            ],
            if (_flow == _PaneFlow.remote) ...[
              const SizedBox(height: 12),
              Text('添加远端节点', style: t.sectionLabelStyle),
              const SizedBox(height: 8),
              SynapTextField(
                key: const ValueKey('workspace-remote-name'),
                controller: _remoteName,
                hintText: '工作区名称',
                enabled: !_locked,
              ),
              const SizedBox(height: 8),
              SynapTextField(
                key: const ValueKey('workspace-remote-url'),
                controller: _remoteUrl,
                prefixIcon: Icons.dns_outlined,
                hintText: 'http://127.0.0.1:8790',
                enabled: !_locked,
              ),
              const SizedBox(height: 6),
              Text(
                '通过 HTTP 读取与 WebSocket watch 订阅同步投影窗口。地址里不要写用户名或密码。',
                style: t.textStyle(SynapTextRole.caption),
              ),
              const SizedBox(height: 8),
              SynapButton(
                key: const ValueKey('workspace-remote-submit'),
                label: '添加并连接',
                icon: Icons.check_rounded,
                kind: SynapButtonKind.primary,
                onPressed: _locked ? null : _addRemote,
              ),
            ],
            if (_localAvailable && localCurrent) ...[
              const SizedBox(height: 16),
              VaultLibraryPane(
                session: session,
                showCurrentTools: false,
                showLibraryForms: false,
                showJoin: true,
              ),
            ],
            if (widget.bundledInitError != null) ...[
              const SizedBox(height: 12),
              SynapSurface(
                subtle: true,
                padding: const EdgeInsets.all(10),
                child: Text(
                  '本地 FFI 初始化提示：${widget.bundledInitError}',
                  style: t
                      .textStyle(SynapTextRole.caption)
                      .copyWith(color: t.warn),
                ),
              ),
            ],
            if (_locked) ...[
              const SizedBox(height: 12),
              const LinearProgressIndicator(),
            ],
            if (_message != null)
              Padding(
                padding: const EdgeInsets.only(top: 12),
                child: SelectableText(_message!),
              ),
            if (session.error != null && _message == null)
              Padding(
                padding: const EdgeInsets.only(top: 12),
                child: SelectableText(session.error!),
              ),
          ],
        );
      },
    );
  }
}
