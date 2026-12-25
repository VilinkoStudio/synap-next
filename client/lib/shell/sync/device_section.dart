import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../backend/sync_pool.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import '../settings_panes/settings_group.dart';
import 'pairing_dialog.dart';
import 'sync_rows.dart';
import 'sync_words.dart';

/// 这份资料库在哪些设备上、各自确认到哪、需不需要人做什么。
class DeviceSection extends StatefulWidget {
  const DeviceSection({super.key, required this.session, required this.pool});

  final LiveSessionController session;
  final SyncPool pool;

  @override
  State<DeviceSection> createState() => _DeviceSectionState();
}

class _DeviceSectionState extends State<DeviceSection> {
  /// 上一个操作为什么没有做成。做下一件事时清掉。
  SyncTrouble? _failed;

  @override
  void initState() {
    super.initState();
    unawaited(widget.pool.refresh());
  }

  Future<void> _run(Future<void> Function() command) async {
    setState(() => _failed = null);
    try {
      await command();
    } on SyncTrouble catch (trouble) {
      if (mounted) setState(() => _failed = trouble);
    }
  }

  void _pair({required bool outgoing}) {
    setState(() => _failed = null);
    unawaited(
      showPairing(
        context,
        session: widget.session,
        pool: widget.pool,
        outgoing: outgoing,
      ),
    );
  }

  Future<void> _rename(String current) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => _RenameDialog(initial: current),
    );
    if (name != null && name != current && mounted) {
      await _run(() => widget.pool.rename(name));
    }
  }

  Widget? _remedy(SyncRemedy remedy) => switch (remedy) {
    SyncRemedy.none => null,
    SyncRemedy.retry => SynapButton(
      key: const ValueKey('sync-retry'),
      label: '重试',
      icon: Icons.refresh_rounded,
      onPressed: () => _run(widget.pool.reconnect),
    ),
    SyncRemedy.resume => SynapButton(
      key: const ValueKey('sync-resume'),
      label: '继续同步',
      icon: Icons.play_arrow_rounded,
      kind: SynapButtonKind.primary,
      onPressed: () => _run(() => widget.pool.pause(false)),
    ),
  };

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.pool,
      builder: (context, _) {
        final t = SynapTokens.of(context);
        final pool = widget.pool;
        if (!pool.loaded && pool.trouble == null) {
          return const Padding(
            padding: EdgeInsets.symmetric(vertical: 24),
            child: Center(child: CircularProgressIndicator(strokeWidth: 2)),
          );
        }
        final snapshot = pool.snapshot;
        final alone = snapshot.devices.isEmpty;
        final pairing = snapshot.pairing;
        final trouble = _failed ?? pool.trouble;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text('这份资料库在哪些设备上', style: t.sectionLabelStyle),
            const SizedBox(height: 8),
            if (trouble != null) ...[
              _FailureBanner(trouble: trouble),
              const SizedBox(height: 10),
            ],
            if (pairing != null) ...[
              PairingCard(
                pairing: pairing,
                onOpen: () => _pair(outgoing: pairing.outgoing),
              ),
              const SizedBox(height: 10),
            ],
            SynapSurface(padding: EdgeInsets.zero, child: _overview(snapshot)),
            if (snapshot.enabled) ...[
              const SizedBox(height: 10),
              SettingsGroupCard(
                children: [
                  _thisDevice(snapshot),
                  for (final device in snapshot.devices) _peer(device),
                ],
              ),
            ],
            if (!alone) ...[
              const SizedBox(height: 10),
              SettingsGroupCard(children: [_switch(snapshot, busy: pool.busy)]),
              // 正在添加时先把那一次做完；暂停时网络是关的，邀请没人接得上。
              if (pairing == null && !snapshot.paused) ...[
                const SizedBox(height: 10),
                _entries(snapshot),
              ],
            ],
          ],
        );
      },
    );
  }

  Widget _overview(PoolSnapshot snapshot) {
    final words = overviewWords(snapshot);
    return CalmWords(
      words: (
        line: words.title,
        detail: words.body,
        tone: words.tone,
        passing: words.tone == SynapTone.accent,
      ),
      builder: (context, shown) => SyncStatement(
        icon: switch (shown.tone) {
          SynapTone.ok => Icons.done_all_rounded,
          SynapTone.warn => Icons.error_outline_rounded,
          SynapTone.accent => Icons.sync_rounded,
          _ when snapshot.paused => Icons.pause_rounded,
          _ => Icons.devices_rounded,
        },
        title: shown.line,
        body: shown.detail ?? '',
        tone: shown.tone,
        actions: [
          ?_remedy(words.remedy),
          if (snapshot.devices.isEmpty && snapshot.pairing == null)
            ..._starters(),
        ],
      ),
    );
  }

  List<Widget> _starters() => [
    SynapButton(
      key: const ValueKey('sync-add-device'),
      label: '添加设备',
      icon: Icons.add_rounded,
      kind: SynapButtonKind.primary,
      onPressed: () => _pair(outgoing: true),
    ),
    SynapButton(
      key: const ValueKey('sync-join'),
      label: '加入别处的资料库',
      onPressed: () => _pair(outgoing: false),
    ),
  ];

  Widget _entries(PoolSnapshot snapshot) {
    if (snapshot.canInvite) {
      return Wrap(spacing: 8, runSpacing: 8, children: _starters());
    }
    final t = SynapTokens.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          '这台设备不能再介绍新设备。要再加一台，请到最初的那台，'
          '或加入时被允许介绍别人的设备上操作。',
          style: t.textStyle(SynapTextRole.caption),
        ),
        const SizedBox(height: 8),
        SynapButton(
          key: const ValueKey('sync-join'),
          label: '加入别处的资料库',
          onPressed: () => _pair(outgoing: false),
        ),
      ],
    );
  }

  Widget _thisDevice(PoolSnapshot snapshot) => SyncRow(
    key: const ValueKey('sync-this-device'),
    icon: switch (defaultTargetPlatform) {
      TargetPlatform.android || TargetPlatform.iOS => Icons.smartphone_rounded,
      _ => Icons.computer_rounded,
    },
    title: snapshot.name,
    badge: '这台设备',
    words: (
      line: '内容完整地存在本机，不联网也能写',
      detail: null,
      tone: SynapTone.neutral,
      passing: false,
    ),
    trailing: SynapIconButton(
      icon: Icons.edit_outlined,
      size: 16,
      tooltip: '改名',
      onPressed: () => _rename(snapshot.name),
    ),
  );

  Widget _peer(PoolDevice device) {
    final t = SynapTokens.of(context);
    final trouble = device.trouble;
    return SyncRow(
      key: ValueKey('sync-device-${device.id}'),
      icon: Icons.devices_other_rounded,
      title: device.name.isEmpty ? '未命名设备' : device.name,
      words: deviceWords(device),
      children: [
        if (trouble != null) ?_remedy(troubleWords(trouble).remedy),
        if (device.contact == PoolContact.granted)
          SynapButton(
            key: ValueKey('sync-dismiss-${device.id}'),
            label: '从列表里拿掉',
            compact: true,
            onPressed: () => _run(() => widget.pool.dismiss(device.id)),
          )
        else
          Text(
            [
              if (device.lastSeen case final seen?)
                '上次碰面：${momentWords(seen)}。',
              if (device.canInvite) '它可以再介绍新的设备。' else '它不能再介绍新的设备。',
            ].join(),
            style: t
                .textStyle(SynapTextRole.caption)
                .copyWith(color: t.textSecondary),
          ),
      ],
    );
  }

  Widget _switch(PoolSnapshot snapshot, {required bool busy}) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 11, 14, 11),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '和其他设备直接同步',
                  style: TextStyle(
                    fontSize: 13.5,
                    fontWeight: FontWeight.w600,
                    color: t.textPrimary,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  '关掉只是先不碰面：设备仍然属于这份资料库，中继也不受影响。',
                  style: t.textStyle(SynapTextRole.caption),
                ),
              ],
            ),
          ),
          const SizedBox(width: 12),
          SynapSwitch(
            key: const ValueKey('sync-direct-switch'),
            value: !snapshot.paused,
            onChanged: busy ? null : (on) => _run(() => widget.pool.pause(!on)),
          ),
        ],
      ),
    );
  }
}

class _FailureBanner extends StatelessWidget {
  const _FailureBanner({required this.trouble});

  final SyncTrouble trouble;

  @override
  Widget build(BuildContext context) {
    final words = troubleWords(trouble.code);
    return SettingsNoticeBanner(
      icon: Icons.error_outline_rounded,
      tone: SynapTone.warn,
      text: ['${words.what}。', ?words.next].join(' '),
    );
  }
}

class _RenameDialog extends StatefulWidget {
  const _RenameDialog({required this.initial});

  final String initial;

  @override
  State<_RenameDialog> createState() => _RenameDialogState();
}

class _RenameDialogState extends State<_RenameDialog> {
  late final _name = TextEditingController(text: widget.initial)
    ..selection = TextSelection(
      baseOffset: 0,
      extentOffset: widget.initial.length,
    );

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  void _save() {
    final name = _name.text.trim();
    if (name.isNotEmpty) Navigator.of(context).pop(name);
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: const Text('这台设备叫什么'),
    content: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SynapTextField(
          key: const ValueKey('sync-rename-field'),
          controller: _name,
          autofocus: true,
          onSubmitted: (_) => _save(),
        ),
        const SizedBox(height: 8),
        Text(
          '其他设备会在下次碰面后看到新名字。',
          style: SynapTokens.of(context).textStyle(SynapTextRole.caption),
        ),
      ],
    ),
    actions: [
      SynapButton(
        label: '取消',
        kind: SynapButtonKind.ghost,
        onPressed: () => Navigator.of(context).pop(),
      ),
      SynapButton(
        key: const ValueKey('sync-rename-save'),
        label: '保存',
        kind: SynapButtonKind.primary,
        onPressed: _save,
      ),
    ],
  );
}
