import 'dart:async';

import 'package:flutter/material.dart';

import '../../backend/sync_peers.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import '../settings_panes/settings_group.dart';
import 'sync_rows.dart';
import 'sync_words.dart';

/// 可选的中继。它不在设备列表里，因为它读不到内容，也不算这份资料库的成员。
class RelaySection extends StatefulWidget {
  const RelaySection({super.key, required this.relays});

  final SyncPeers relays;

  @override
  State<RelaySection> createState() => _RelaySectionState();
}

class _RelaySectionState extends State<RelaySection> {
  SyncTrouble? _failed;

  @override
  void initState() {
    super.initState();
    unawaited(widget.relays.refresh());
  }

  Future<void> _run(Future<void> Function() command) async {
    setState(() => _failed = null);
    try {
      await command();
    } on SyncTrouble catch (trouble) {
      if (mounted) setState(() => _failed = trouble);
    }
  }

  void _edit([SyncPeer? relay]) {
    setState(() => _failed = null);
    unawaited(
      showDialog<void>(
        context: context,
        builder: (_) => _RelayDialog(relays: widget.relays, relay: relay),
      ),
    );
  }

  Future<void> _remove(SyncPeer relay) async {
    final sure = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('移除这个中继？'),
        content: Text('${_host(relay.url)} 上已有的密文不会被删除，只是这台设备不再和它交换。'),
        actions: [
          SynapButton(
            label: '取消',
            kind: SynapButtonKind.ghost,
            onPressed: () => Navigator.of(context).pop(false),
          ),
          SynapButton(
            key: const ValueKey('relay-remove-confirm'),
            label: '移除',
            kind: SynapButtonKind.danger,
            onPressed: () => Navigator.of(context).pop(true),
          ),
        ],
      ),
    );
    if (sure == true && mounted) {
      await _run(() => widget.relays.remove(relay.id));
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.relays,
      builder: (context, _) {
        final t = SynapTokens.of(context);
        final relays = widget.relays;
        final failed = _failed ?? relays.error;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text('中继（可选）', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            Text(
              '设备总是碰不上面时，可以让一台一直开着的服务器代为转交。'
              '它只存加密后的内容，自己读不懂，也不算你的设备。',
              style: t.textStyle(SynapTextRole.caption).copyWith(height: 1.5),
            ),
            const SizedBox(height: 10),
            if (failed != null) ...[
              SettingsNoticeBanner(
                icon: Icons.error_outline_rounded,
                tone: SynapTone.warn,
                text: _sentence(failed),
              ),
              const SizedBox(height: 10),
            ],
            if (relays.peers.isNotEmpty) ...[
              SettingsGroupCard(
                children: [
                  for (final relay in relays.peers)
                    _row(relay, busy: relays.busy),
                ],
              ),
              const SizedBox(height: 10),
            ],
            Align(
              alignment: Alignment.centerLeft,
              child: SynapButton(
                key: const ValueKey('relay-add'),
                label: '添加中继',
                icon: Icons.add_rounded,
                onPressed: _edit,
              ),
            ),
          ],
        );
      },
    );
  }

  Widget _row(SyncPeer relay, {required bool busy}) {
    final t = SynapTokens.of(context);
    final caption = t
        .textStyle(SynapTextRole.caption)
        .copyWith(color: t.textSecondary, height: 1.5);
    return SyncRow(
      key: ValueKey('relay-${relay.id}'),
      icon: Icons.dns_outlined,
      title: _host(relay.url),
      words: relayWords(relay),
      trailing: SynapSwitch(
        key: ValueKey('relay-switch-${relay.id}'),
        value: relay.enabled,
        onChanged: busy
            ? null
            : (on) => _run(() => widget.relays.setEnabled(relay.id, on)),
      ),
      children: [
        Text('交给中继不等于别的设备已经收到。对方也连过它，内容才算到了。', style: caption),
        if (relay.durable == false)
          Text(
            '这个中继说它只把内容放在内存里，重启就没有了。本机内容不受影响，之后会重新上传。',
            key: ValueKey('relay-volatile-${relay.id}'),
            style: caption.copyWith(color: t.warn),
          ),
        if (relay.enabled && relay.durable == null && relay.alignedAt != null)
          Text('这个中继没有说明重启后内容还在不在。', style: caption),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            if (relay.enabled)
              SynapButton(
                key: ValueKey('relay-retry-${relay.id}'),
                label: '重新连接',
                compact: true,
                onPressed: () => _run(() => widget.relays.reconnect(relay.id)),
              ),
            SynapButton(
              key: ValueKey('relay-edit-${relay.id}'),
              label: '编辑',
              compact: true,
              onPressed: () => _edit(relay),
            ),
            SynapButton(
              key: ValueKey('relay-remove-${relay.id}'),
              label: '移除',
              compact: true,
              kind: SynapButtonKind.danger,
              onPressed: () => _remove(relay),
            ),
          ],
        ),
      ],
    );
  }
}

String _host(String url) {
  final uri = Uri.tryParse(url);
  if (uri == null || uri.host.isEmpty) return url;
  return uri.hasPort ? '${uri.host}:${uri.port}' : uri.host;
}

String _sentence(SyncTrouble trouble) {
  final words = relayTroubleWords(trouble.code);
  return ['${words.what}。', ?words.next].join(' ');
}

class _RelayDialog extends StatefulWidget {
  const _RelayDialog({required this.relays, this.relay});

  final SyncPeers relays;
  final SyncPeer? relay;

  @override
  State<_RelayDialog> createState() => _RelayDialogState();
}

class _RelayDialogState extends State<_RelayDialog> {
  late final _url = TextEditingController(text: widget.relay?.url);
  final _key = TextEditingController();
  bool _clearKey = false;
  bool _saving = false;
  SyncTrouble? _failed;

  bool get _hadKey => widget.relay?.hasKey ?? false;

  /// 旧密钥只属于旧地址，换了地址就不会再用。
  bool get _moved {
    try {
      return widget.relay != null &&
          normalizeSyncUrl(_url.text) != widget.relay!.url;
    } on SyncTrouble {
      return false;
    }
  }

  @override
  void dispose() {
    _url.dispose();
    _key.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_saving) return;
    setState(() {
      _saving = true;
      _failed = null;
    });
    try {
      final typed = _key.text.trim();
      await widget.relays.save(
        id: widget.relay?.id,
        url: normalizeSyncUrl(_url.text),
        apiKey: typed.isNotEmpty ? typed : (_clearKey ? '' : null),
      );
      if (mounted) Navigator.of(context).pop();
    } on SyncTrouble catch (trouble) {
      if (mounted) setState(() => _failed = trouble);
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final caption = t.textStyle(SynapTextRole.caption).copyWith(height: 1.5);
    final plain = _url.text.trim().toLowerCase().startsWith('ws://');
    return AlertDialog(
      title: Text(widget.relay == null ? '添加中继' : '编辑中继'),
      content: SizedBox(
        width: 420,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('地址', style: caption),
              const SizedBox(height: 6),
              SynapTextField(
                key: const ValueKey('relay-url'),
                controller: _url,
                hintText: 'wss://relay.example.com',
                autofocus: widget.relay == null,
                autocorrect: false,
                enableSuggestions: false,
                enabled: !_saving,
                onChanged: (_) => setState(() {}),
              ),
              if (plain) ...[
                const SizedBox(height: 6),
                Text(
                  'ws:// 不加密连接本身：内容仍是密文，但密钥会以明文经过网络。只在自己的网络里用。',
                  style: caption.copyWith(color: t.warn),
                ),
              ],
              const SizedBox(height: 14),
              Text('密钥（中继要求时才填）', style: caption),
              const SizedBox(height: 6),
              SynapTextField(
                key: const ValueKey('relay-key'),
                controller: _key,
                hintText: _hadKey && !_moved ? '已保存，留空就沿用' : '',
                obscureText: true,
                autocorrect: false,
                enableSuggestions: false,
                enabled: !_saving,
                onChanged: (_) => setState(() {}),
              ),
              if (_hadKey && _moved) ...[
                const SizedBox(height: 6),
                Text('换了地址，原来的密钥不会发过去。需要的话请重新填写。', style: caption),
              ] else if (_hadKey && _key.text.isEmpty) ...[
                const SizedBox(height: 10),
                Row(
                  children: [
                    SynapCheckbox(
                      key: const ValueKey('relay-clear-key'),
                      value: _clearKey,
                      onChanged: _saving
                          ? null
                          : (value) => setState(() => _clearKey = value),
                    ),
                    const SizedBox(width: 8),
                    Text('删除已保存的密钥', style: caption),
                  ],
                ),
              ],
              if (_failed != null) ...[
                const SizedBox(height: 12),
                SettingsNoticeBanner(
                  icon: Icons.error_outline_rounded,
                  tone: SynapTone.warn,
                  text: _sentence(_failed!),
                ),
              ],
            ],
          ),
        ),
      ),
      actions: [
        SynapButton(
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: _saving ? null : () => Navigator.of(context).pop(),
        ),
        SynapButton(
          key: const ValueKey('relay-save'),
          label: '保存',
          kind: SynapButtonKind.primary,
          onPressed: _saving ? null : _save,
        ),
      ],
    );
  }
}
