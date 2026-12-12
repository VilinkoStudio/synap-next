import 'dart:async';

import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../backend/sync_peers.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 设置页：同步对端。
///
/// 同步只属于当前本地库：本地内核后端实现 [SyncPeerHost] 时读取其
/// [SyncPeers]；远端节点模式由节点进程的 `--relay` 启动参数管理，
/// 客户端不提供任何 HTTP 同步配置。
class SyncPane extends StatelessWidget {
  const SyncPane({super.key, required this.session});

  final LiveSessionController session;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        final host = session.backend;
        if (session.mode != BackendMode.localFfi) {
          return const _SyncNotice(
            icon: Icons.dns_outlined,
            title: '同步由远端节点管理',
            message:
                '当前连接的是远端 synap-node，客户端不保存同步配置，也没有 HTTP 同步入口。'
                '请在节点启动参数中使用 --relay 指向 synap-relay 的 WebSocket 地址，'
                '例如 --relay ws://127.0.0.1:8787/v1/sync/ws。'
                '切换到本地内核后，可在此管理本机同步对端。',
          );
        }
        if (session.connecting) {
          return const _SyncNotice(
            icon: Icons.hourglass_empty_rounded,
            title: '正在加载本地库',
            message: '本地内核连接完成后即可管理同步对端。',
          );
        }
        if (host == null) {
          return const _SyncNotice(
            icon: Icons.link_off_rounded,
            title: '本地内核未连接',
            message: '请先在「连接与库」重新连接本地内核，再管理同步对端。',
          );
        }
        if (host case final SyncPeerHost peerHost) {
          final SyncPeers peers;
          try {
            peers = peerHost.syncPeers;
          } on StateError {
            return const _SyncNotice(
              icon: Icons.lock_outline_rounded,
              title: '本地库尚未打开',
              message: '库打开后才能读取同步对端；请先在「安全与恢复」解除锁定或重新连接。',
            );
          }
          return SyncPeerPanel(key: ObjectKey(host), peers: peers);
        }
        return const _SyncNotice(
          icon: Icons.sync_disabled_rounded,
          title: '当前本地内核未提供同步',
          message: '此构建没有暴露 synap-relay 同步入口；请使用包含同步支持的本地内核版本。',
        );
      },
    );
  }
}

/// 可独立测试的同步对端面板。
///
/// - 打开时立即刷新，并在可见期间按 [refreshInterval] 轮询；
/// - 挂载期间上一次刷新未结束时不会叠加请求；
/// - 所有写操作都经 [SyncPeers]，失败信息直接来自用户安全错误。
class SyncPeerPanel extends StatefulWidget {
  const SyncPeerPanel({
    super.key,
    required this.peers,
    this.refreshInterval = const Duration(seconds: 3),
  });

  final SyncPeers peers;
  final Duration? refreshInterval;

  @override
  State<SyncPeerPanel> createState() => _SyncPeerPanelState();
}

class _SyncPeerPanelState extends State<SyncPeerPanel> {
  Timer? _timer;
  bool _refreshing = false;
  String? _actionError;

  SyncPeers get _peers => widget.peers;

  @override
  void initState() {
    super.initState();
    _refresh();
    _startTimer();
  }

  @override
  void didUpdateWidget(covariant SyncPeerPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.peers, widget.peers)) {
      _refresh();
    }
    if (oldWidget.refreshInterval != widget.refreshInterval) {
      _timer?.cancel();
      _startTimer();
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  void _startTimer() {
    final interval = widget.refreshInterval;
    if (interval == null || interval <= Duration.zero) return;
    _timer = Timer.periodic(interval, (_) {
      if (_peers.busy) return;
      _refresh();
    });
  }

  Future<void> _refresh() async {
    if (_refreshing) return;
    _refreshing = true;
    try {
      await _peers.refresh();
    } catch (_) {
      // 刷新失败由 `peers.error` / 对端 message 呈现，轮询继续。
    } finally {
      _refreshing = false;
    }
  }

  Future<void> _mutate(Future<void> Function() action) async {
    if (_peers.busy) return;
    setState(() => _actionError = null);
    try {
      await action();
      if (mounted) await _refresh();
    } catch (error) {
      if (!mounted) return;
      setState(() => _actionError = '$error');
    }
  }

  Future<void> _openEditor([SyncPeer? peer]) async {
    if (_peers.busy) return;
    final peers = _peers;
    final saved = await showDialog<bool>(
      context: context,
      builder: (_) => _PeerEditorDialog(
        peers: peers,
        peer: peer,
        alive: () => mounted && identical(_peers, peers),
      ),
    );
    if (saved == true && mounted) {
      setState(() => _actionError = null);
      await _refresh();
    }
  }

  Future<void> _confirmRemove(SyncPeer peer) async {
    if (_peers.busy) return;
    final remove = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        scrollable: true,
        title: const Text('移除同步对端'),
        content: Text(
          '将从本机移除该同步对端配置：\n${peer.url}\n\n'
          '不会删除库内数据，也不会影响 relay 或其他设备。',
        ),
        actions: [
          SynapButton(
            key: const ValueKey('sync-cancel-remove'),
            label: '取消',
            kind: SynapButtonKind.ghost,
            onPressed: () => Navigator.pop(context, false),
          ),
          SynapButton(
            key: const ValueKey('sync-confirm-remove'),
            label: '移除',
            icon: Icons.delete_outline_rounded,
            kind: SynapButtonKind.danger,
            onPressed: () => Navigator.pop(context, true),
          ),
        ],
      ),
    );
    if (remove != true || !mounted) return;
    await _mutate(() => _peers.remove(peer.id));
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ListenableBuilder(
      listenable: _peers,
      builder: (context, _) {
        final peers = _peers.peers;
        final busy = _peers.busy;
        final error = _actionError ?? _peers.error;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(child: Text('同步对端', style: t.sectionLabelStyle)),
                if (busy)
                  Padding(
                    padding: const EdgeInsets.only(left: 8),
                    child: Text(
                      '处理中…',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              '打开本地库时自动连接已启用的对端，关库时断开。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            if (error != null) ...[
              const SizedBox(height: 10),
              _ErrorBanner(
                message: error,
                busy: busy,
                onRetry: () {
                  setState(() => _actionError = null);
                  _refresh();
                },
              ),
            ],
            const SizedBox(height: 12),
            if (peers.isEmpty)
              SynapSurface(
                subtle: true,
                padding: const EdgeInsets.all(12),
                child: Text(
                  '尚未配置同步对端。添加中继后，其他设备可以在本机离线时同步已上传的数据。',
                  style: t.textStyle(SynapTextRole.caption),
                ),
              )
            else
              for (final peer in peers)
                Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: _PeerCard(
                    peer: peer,
                    busy: busy,
                    onEnabled: (value) =>
                        _mutate(() => _peers.setEnabled(peer.id, value)),
                    onReconnect: () => _mutate(() => _peers.reconnect(peer.id)),
                    onEdit: () => _openEditor(peer),
                    onRemove: () => _confirmRemove(peer),
                  ),
                ),
            const SizedBox(height: 4),
            SynapButton(
              key: const ValueKey('sync-add'),
              label: '添加同步对端',
              icon: Icons.add_link_rounded,
              kind: SynapButtonKind.primary,
              onPressed: busy ? null : () => _openEditor(),
            ),
            const SizedBox(height: 20),
            const _SyncGuidance(),
          ],
        );
      },
    );
  }
}

class _PeerCard extends StatelessWidget {
  const _PeerCard({
    required this.peer,
    required this.busy,
    required this.onEnabled,
    required this.onReconnect,
    required this.onEdit,
    required this.onRemove,
  });

  final SyncPeer peer;
  final bool busy;
  final ValueChanged<bool> onEnabled;
  final VoidCallback onReconnect;
  final VoidCallback onEdit;
  final VoidCallback onRemove;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (label, tone) = _stateVisual(peer.state);
    final message = peer.message;
    final retry = peer.retrySecs;
    final errorLike = peer.state == SyncPeer.error;
    final hint = peer.state == SyncPeer.error || peer.state == SyncPeer.retrying
        ? _failureHint(message)
        : null;
    return SynapSurface(
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: Text(peer.url, style: t.textStyle(SynapTextRole.code)),
              ),
              const SizedBox(width: 8),
              SynapBadge(label: label, tone: tone),
            ],
          ),
          if (message != null && message.isNotEmpty) ...[
            const SizedBox(height: 6),
            Text(
              message,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: errorLike ? t.danger : t.textMuted),
            ),
          ],
          if (hint != null) ...[
            const SizedBox(height: 4),
            Text(
              '提示：$hint',
              style: t.textStyle(SynapTextRole.caption).copyWith(color: t.warn),
            ),
          ],
          if (peer.state == SyncPeer.retrying && retry != null) ...[
            const SizedBox(height: 4),
            Text(
              '自动重试间隔：$retry 秒',
              style: t.textStyle(SynapTextRole.caption).copyWith(color: t.warn),
            ),
          ],
          const SizedBox(height: 8),
          Wrap(
            spacing: 10,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  SynapSwitch(
                    value: peer.enabled,
                    onChanged: busy ? null : onEnabled,
                  ),
                  const SizedBox(width: 6),
                  Text(
                    peer.enabled ? '已启用' : '已暂停',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ],
              ),
              SynapButton(
                key: ValueKey('sync-edit-${peer.id}'),
                label: '编辑',
                icon: Icons.edit_outlined,
                compact: true,
                onPressed: busy ? null : onEdit,
              ),
              if (peer.enabled)
                SynapButton(
                  key: ValueKey('sync-reconnect-${peer.id}'),
                  label: '重连',
                  icon: Icons.refresh_rounded,
                  compact: true,
                  onPressed: busy ? null : onReconnect,
                ),
              SynapButton(
                key: ValueKey('sync-remove-${peer.id}'),
                label: '移除',
                icon: Icons.delete_outline_rounded,
                kind: SynapButtonKind.danger,
                compact: true,
                onPressed: busy ? null : onRemove,
              ),
            ],
          ),
        ],
      ),
    );
  }
}

/// 传输层报错多为英文原文；在不覆盖原文的前提下补一条中文排查提示。
String? _failureHint(String? message) {
  if (message == null || message.isEmpty) return null;
  final text = message.toLowerCase();
  if (text.contains('401') ||
      text.contains('403') ||
      text.contains('unauthorized') ||
      text.contains('forbidden')) {
    return '密钥校验失败：请检查 relay API Key 是否正确。';
  }
  if (text.contains('404') || text.contains('not found')) {
    return '地址可能不对：relay 同步端点通常为 /v1/sync/ws。';
  }
  if (text.contains('reject') ||
      text.contains('did not accept') ||
      text.contains('content key') ||
      text.contains('same vault')) {
    return '同步帧校验失败，请确认两端使用同一份库的内容密钥。';
  }
  return null;
}

(String, SynapTone) _stateVisual(String state) => switch (state) {
  SyncPeer.connecting => ('连接中', SynapTone.accent),
  SyncPeer.syncing => ('同步中', SynapTone.accent),
  SyncPeer.live => ('已连接', SynapTone.ok),
  SyncPeer.retrying => ('等待重试', SynapTone.warn),
  SyncPeer.paused => ('已暂停', SynapTone.neutral),
  SyncPeer.error => ('错误', SynapTone.danger),
  _ => (state, SynapTone.neutral),
};

class _ErrorBanner extends StatelessWidget {
  const _ErrorBanner({
    required this.message,
    required this.busy,
    required this.onRetry,
  });

  final String message;
  final bool busy;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(10),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(Icons.error_outline_rounded, size: 17, color: t.danger),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              message,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: t.danger),
            ),
          ),
          const SizedBox(width: 8),
          SynapButton(
            key: const ValueKey('sync-retry-refresh'),
            label: '刷新',
            compact: true,
            onPressed: busy ? null : onRetry,
          ),
        ],
      ),
    );
  }
}

class _SyncGuidance extends StatelessWidget {
  const _SyncGuidance();

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('连接说明', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        const _Guideline(
          icon: Icons.cable_rounded,
          text: '填写 synap-relay 的 WebSocket 地址，不是 synap-node 的 HTTP 地址。',
        ),
        const _Guideline(
          icon: Icons.shield_outlined,
          text: '建议使用 wss://。ws:// 会明文传输 API Key，密钥只在本机系统密钥库中保存。',
        ),
        const _Guideline(
          icon: Icons.lan_outlined,
          text: '一个 relay 实例只服务一个库。新设备请先恢复完整备份，保持内容密钥一致。',
        ),
        const _Guideline(
          icon: Icons.inventory_2_outlined,
          text: '同步主库的全部加密历史，包括插件和模型服务配置，不含未应用的草稿。',
        ),
      ],
    );
  }
}

class _Guideline extends StatelessWidget {
  const _Guideline({required this.icon, required this.text});

  final IconData icon;
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 1),
            child: Icon(icon, size: 15, color: t.textMuted),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(text, style: t.textStyle(SynapTextRole.caption)),
          ),
        ],
      ),
    );
  }
}

class _SyncNotice extends StatelessWidget {
  const _SyncNotice({
    required this.icon,
    required this.title,
    required this.message,
  });

  final IconData icon;
  final String title;
  final String message;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(14),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(icon, size: 20, color: t.textMuted),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(title, style: t.textStyle(SynapTextRole.subtitle)),
                const SizedBox(height: 4),
                Text(message, style: t.textStyle(SynapTextRole.caption)),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _PeerEditorDialog extends StatefulWidget {
  const _PeerEditorDialog({
    required this.peers,
    required this.alive,
    this.peer,
  });

  final SyncPeers peers;
  final bool Function() alive;
  final SyncPeer? peer;

  @override
  State<_PeerEditorDialog> createState() => _PeerEditorDialogState();
}

class _PeerEditorDialogState extends State<_PeerEditorDialog> {
  late final TextEditingController _urlCtrl;
  late final TextEditingController _keyCtrl;
  bool _clearKey = false;
  bool _saving = false;
  bool _addressChanged = false;
  String? _message;

  bool get _editing => widget.peer != null;

  @override
  void initState() {
    super.initState();
    _urlCtrl = TextEditingController(text: widget.peer?.url ?? '');
    _keyCtrl = TextEditingController();
  }

  @override
  void dispose() {
    _urlCtrl.dispose();
    _keyCtrl.dispose();
    super.dispose();
  }

  /// 地址一旦变化就丢掉输入中的密钥：旧密钥绝不随新地址提交。
  void _handleUrlText(String value) {
    final peer = widget.peer;
    if (peer == null) return;
    final changed = value.trim() != peer.url;
    if (changed == _addressChanged) return;
    setState(() {
      _addressChanged = changed;
      if (changed) {
        _keyCtrl.clear();
        _clearKey = false;
      }
    });
  }

  Future<void> _submit() async {
    if (_saving) return;
    if (!widget.alive()) {
      setState(() => _message = '连接已变更，请关闭后重新打开设置。');
      return;
    }
    if (widget.peers.busy) {
      setState(() => _message = '正在处理其他同步操作，请稍后重试。');
      return;
    }
    final String url;
    try {
      url = normalizeSyncUrl(_urlCtrl.text);
    } on SyncPeerError catch (error) {
      setState(() => _message = error.message);
      return;
    }
    final peer = widget.peer;
    if (peer != null &&
        peer.hasKey &&
        url != peer.url &&
        !_clearKey &&
        _keyCtrl.text.trim().isEmpty) {
      setState(() => _message = '地址已变更：请重新输入 API Key，或勾选「清除已保存的密钥」后再保存。');
      return;
    }
    if (peer != null && !widget.peers.peers.any((p) => p.id == peer.id)) {
      setState(() => _message = '该同步对端已被移除，请关闭后刷新列表。');
      return;
    }
    setState(() {
      _saving = true;
      _message = null;
    });
    try {
      final keyText = _keyCtrl.text.trim();
      String? apiKey;
      if (_clearKey) {
        apiKey = '';
      } else if (keyText.isNotEmpty) {
        apiKey = keyText;
      }
      await widget.peers.save(id: peer?.id, url: url, apiKey: apiKey);
      if (!mounted) return;
      if (!widget.alive()) {
        Navigator.of(context).pop(false);
        return;
      }
      Navigator.of(context).pop(true);
    } catch (error) {
      if (!mounted) return;
      if (!widget.alive()) {
        Navigator.of(context).pop(false);
        return;
      }
      setState(() {
        _saving = false;
        _message = '$error';
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final peer = widget.peer;
    final hasKey = peer?.hasKey ?? false;
    return AlertDialog(
      scrollable: true,
      title: Text(_editing ? '编辑同步对端' : '添加同步对端'),
      content: SizedBox(
        width: 420,
        child: ListenableBuilder(
          listenable: widget.peers,
          builder: (context, _) {
            final busy = widget.peers.busy;
            return Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('synap-relay WebSocket 地址', style: t.sectionLabelStyle),
                const SizedBox(height: 6),
                SynapTextField(
                  controller: _urlCtrl,
                  autofocus: !_editing,
                  enabled: !_saving,
                  prefixIcon: Icons.link_rounded,
                  hintText: 'ws://127.0.0.1:8787/v1/sync/ws',
                  onChanged: _editing ? _handleUrlText : null,
                ),
                const SizedBox(height: 4),
                Text(
                  '只填主机和端口将使用 ws://，API Key 会明文传输。建议使用 wss://。',
                  style: t.textStyle(SynapTextRole.caption),
                ),
                if (_addressChanged && hasKey) ...[
                  const SizedBox(height: 4),
                  Text(
                    '地址已变更：请重新输入 API Key，或勾选清除旧密钥；旧密钥不会转发。',
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(color: t.warn),
                  ),
                ],
                const SizedBox(height: 14),
                Text(
                  _editing && hasKey
                      ? 'API Key（留空保持已保存密钥）'
                      : 'API Key（relay 未设置时可留空）',
                  style: t.sectionLabelStyle,
                ),
                const SizedBox(height: 6),
                TextField(
                  key: const ValueKey('sync-key'),
                  controller: _keyCtrl,
                  obscureText: true,
                  autocorrect: false,
                  enableSuggestions: false,
                  enabled: !_clearKey && !_saving,
                  style: TextStyle(fontSize: 14, color: t.textPrimary),
                  decoration: InputDecoration(
                    hintText: _editing && hasKey
                        ? '已保存密钥（留空保持不变）'
                        : 'relay 访问密钥',
                    hintStyle: TextStyle(fontSize: 14, color: t.textMuted),
                    prefixIcon: Icon(
                      Icons.key_rounded,
                      size: 18,
                      color: t.textMuted,
                    ),
                    isDense: true,
                    filled: true,
                    fillColor: t.surfaceSubtleBg,
                    contentPadding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 10,
                    ),
                    enabledBorder: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(t.controlRadius),
                      borderSide: BorderSide(
                        color: t.border,
                        width: t.borderWidth,
                      ),
                    ),
                    focusedBorder: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(t.controlRadius),
                      borderSide: BorderSide(color: t.accent, width: 1.4),
                    ),
                  ),
                ),
                if (_editing && hasKey) ...[
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      SynapCheckbox(
                        value: _clearKey,
                        onChanged: _saving
                            ? null
                            : (value) => setState(() => _clearKey = value),
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          '清除已保存的密钥（保存后生效）',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 4),
                  Text(
                    '修改地址后需重新输入密钥，或勾选上方清除；旧密钥不会转发到新地址。',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ],
                if (_message != null) ...[
                  const SizedBox(height: 10),
                  Text(
                    _message!,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(color: t.danger),
                  ),
                ],
                if (busy && !_saving) ...[
                  const SizedBox(height: 10),
                  Text(
                    '正在处理其他同步操作…',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ],
              ],
            );
          },
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('sync-cancel'),
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: _saving ? null : () => Navigator.of(context).pop(false),
        ),
        SynapButton(
          key: const ValueKey('sync-save'),
          label: _editing ? '保存' : '添加',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: _saving ? null : _submit,
        ),
      ],
    );
  }
}
