import 'package:flutter/material.dart';

import '../pool_pairing.dart';
import '../../backend/live_session.dart';
import '../../backend/sync_pool.dart';
import '../../backend/sync_peers.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 设置页：同步。
///
/// 同步只属于当前本地库：先是资料库的设备直连（当前库、已配对设备与配对状态），
/// 其次才是可选的持久化 WS 中继。远端节点模式由节点进程的 `--relay` 启动参数
/// 管理，客户端不提供任何 HTTP 同步配置。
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
                '当前连接的是远端 synap-node：设备直连与中继配置只在本地内核模式可用。'
                '节点侧的持久中继请在启动参数中使用 --relay 指向 synap-relay 的 WebSocket 地址，'
                '例如 --relay ws://127.0.0.1:8787/v1/sync/ws。'
                'Web 薄客户端不保存同步配置。',
          );
        }
        if (session.connecting) {
          return const _SyncNotice(
            icon: Icons.hourglass_empty_rounded,
            title: '正在加载本地库',
            message: '本地内核连接完成后即可管理设备直连与持久中继。',
          );
        }
        if (host == null) {
          return const _SyncNotice(
            icon: Icons.link_off_rounded,
            title: '本地内核未连接',
            message: '请先在「连接与库」重新连接本地内核，再管理设备直连与持久中继。',
          );
        }

        SyncPool? pool;
        try {
          pool = syncPoolOf(session);
        } on StateError {
          pool = null;
        }

        SyncPeers? peers;
        var locked = false;
        var relayUnsupported = false;
        if (host case final SyncPeerHost peerHost) {
          try {
            peers = peerHost.syncPeers;
          } on StateError {
            locked = true;
          }
        } else {
          relayUnsupported = true;
        }

        if (pool == null && peers == null) {
          if (locked) {
            return const _SyncNotice(
              icon: Icons.lock_outline_rounded,
              title: '本地库尚未打开',
              message: '库打开后才能读取同步配置；请先在「安全与恢复」解除锁定或重新连接。',
            );
          }
          return const _SyncNotice(
            icon: Icons.sync_disabled_rounded,
            title: '当前本地内核未提供同步',
            message: '此构建没有暴露设备直连或 synap-relay 同步入口；请使用包含同步支持的本地内核版本。',
          );
        }

        final vaultKey = '${session.mode.name}/${session.localVaultDir}';
        final showRelay = peers != null || locked || relayUnsupported;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (pool != null)
              PoolPanel(
                key: ValueKey('pool:$vaultKey'),
                session: session,
                pool: pool,
              )
            else if (locked)
              const _SyncNotice(
                icon: Icons.lock_outline_rounded,
                title: '本地库尚未打开',
                message: '库打开后才能读取设备直连配置；请先解除锁定或重新连接。',
              )
            else
              const _SyncNotice(
                icon: Icons.sync_disabled_rounded,
                title: '当前本地内核未提供设备直连',
                message: '此构建没有暴露设备直连同步；仍可使用下方的持久中继。',
              ),
            if (pool != null && showRelay) ...[
              const SizedBox(height: 20),
              const SynapDivider(),
              const SizedBox(height: 20),
            ],
            if (peers != null)
              SyncPeerPanel(key: ObjectKey(peers), peers: peers)
            else if (locked && pool != null)
              const _SyncNotice(
                icon: Icons.lock_outline_rounded,
                title: '持久中继配置不可用',
                message: '库打开后才能读取持久中继配置；请先解除锁定或重新连接。',
              )
            else if (relayUnsupported && pool != null)
              const _SyncNotice(
                icon: Icons.sync_disabled_rounded,
                title: '持久中继不可用',
                message: '此构建没有暴露 synap-relay 同步入口；设备直连仍可使用。',
              ),
          ],
        );
      },
    );
  }
}

class _VaultRef {
  const _VaultRef({
    required this.session,
    required this.generation,
    required this.mode,
    required this.directory,
    required this.backend,
    required this.pool,
  });

  factory _VaultRef.bind(LiveSessionController session, SyncPool pool) {
    return _VaultRef(
      session: session,
      generation: session.generation,
      mode: session.mode,
      directory: session.localVaultDir,
      backend: session.backend,
      pool: pool,
    );
  }

  final LiveSessionController session;
  final int generation;
  final BackendMode mode;
  final String directory;
  final Object? backend;
  final SyncPool pool;

  bool matches(LiveSessionController currentSession, SyncPool currentPool) =>
      identical(session, currentSession) &&
      identical(pool, currentPool) &&
      currentSession.generation == generation &&
      currentSession.mode == mode &&
      currentSession.localVaultDir == directory &&
      identical(backend, currentSession.backend);
}

/// 本地资料库的设备直连面板：当前库、已配对设备、配对状态与加入入口。
///
/// 公开给测试直接构造；生产由 [SyncPane] 经 [syncPoolOf] 绑定当前打开的库。
class PoolPanel extends StatefulWidget {
  const PoolPanel({super.key, required this.session, required this.pool});

  final LiveSessionController session;
  final SyncPool pool;

  @override
  State<PoolPanel> createState() => _PoolPanelState();
}

class _PoolPanelState extends State<PoolPanel> {
  final TextEditingController _nameCtrl = TextEditingController();
  late _VaultRef _bound;
  String? _actionError;

  @override
  void initState() {
    super.initState();
    _bound = _VaultRef.bind(widget.session, widget.pool);
    _refreshSafely(widget.pool);
  }

  @override
  void didUpdateWidget(covariant PoolPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    final previous = _bound;
    _bound = _VaultRef.bind(widget.session, widget.pool);
    if (!previous.matches(widget.session, widget.pool)) {
      _actionError = null;
      _nameCtrl.clear();
      _refreshSafely(widget.pool);
    }
  }

  @override
  void dispose() {
    _nameCtrl.dispose();
    super.dispose();
  }

  bool _isCurrent(_VaultRef ref) => ref.matches(widget.session, widget.pool);

  bool _isBoundVault() => _isCurrent(_bound);

  Future<void> _refreshSafely(SyncPool pool) async {
    try {
      await pool.refresh();
    } catch (_) {
      // 刷新失败由 pool.error / snapshot.error 呈现。
    }
  }

  Future<void> _run(
    Future<void> Function(SyncPool pool) action, {
    _VaultRef? ref,
  }) async {
    final expected = ref ?? _bound;
    if (!mounted || !_isCurrent(expected)) return;
    final pool = expected.pool;
    if (pool.busy) return;
    setState(() => _actionError = null);
    try {
      await action(pool);
    } catch (error) {
      if (!mounted || !_isCurrent(expected)) return;
      setState(() => _actionError = _safeError(error));
      return;
    }
    if (!mounted || !_isCurrent(expected)) return;
    await _refreshSafely(pool);
  }

  Future<void> _enable() async {
    if (!mounted || !_isBoundVault()) return;
    final validation = _validateDeviceName(_nameCtrl.text);
    if (validation != null) {
      setState(() => _actionError = validation);
      return;
    }
    final name = _nameCtrl.text.trim();
    await _run((pool) => pool.enable(name));
  }

  Future<void> _rename() async {
    if (!mounted || widget.pool.busy || !_isBoundVault()) return;
    final ref = _bound;
    final next = await showDialog<String>(
      context: context,
      builder: (_) => _RenamePoolDialog(initial: ref.pool.snapshot.name),
    );
    if (!mounted || next == null || !_isCurrent(ref)) return;
    await _run((pool) => pool.rename(next), ref: ref);
  }

  Future<void> _openPairing({required bool outgoing}) async {
    if (!mounted || widget.pool.busy || !_isBoundVault()) return;
    final ref = _bound;
    final pool = ref.pool;
    final session = ref.session;
    setState(() => _actionError = null);
    try {
      await showPoolPairing(
        context,
        session: session,
        pool: pool,
        outgoing: outgoing,
      );
    } catch (error) {
      if (!mounted || !_isCurrent(ref)) return;
      setState(() => _actionError = _safeError(error));
      return;
    }
    if (!mounted || !_isCurrent(ref)) return;
    await _refreshSafely(pool);
  }

  Future<void> _openJoinedLibrary(PoolPairing pairing) async {
    if (!mounted || widget.pool.busy || !_isBoundVault()) return;
    if (pairing.state != 'complete' || pairing.outgoing) return;
    final directory = _nonEmpty(pairing.directory);
    if (directory == null) return;
    final ref = _bound;
    final pool = ref.pool;
    final session = ref.session;
    setState(() => _actionError = null);
    try {
      try {
        await pool.cancel();
      } catch (_) {
        // 确认完成状态失败不阻止打开已经准备好的新副本。
      }
      if (!mounted || !_isCurrent(ref)) return;
      await session.switchMode(BackendMode.localFfi, localVaultDir: directory);
    } catch (error) {
      if (!mounted || !_isCurrent(ref)) return;
      setState(
        () => _actionError =
            '配对已完成，但无法切换到新资料库：${_safeError(error)}。'
            '新副本位于 $directory，当前仍使用原资料库。',
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ListenableBuilder(
      listenable: widget.pool,
      builder: (context, _) {
        final pool = widget.pool;
        final snapshot = pool.snapshot;
        final busy = pool.busy;
        final error =
            _actionError ?? _nonEmpty(pool.error) ?? _nonEmpty(snapshot.error);
        final pairing = snapshot.pairing;
        final activePairing = pairing != null;
        final inviteEnabled =
            snapshot.enabled &&
            snapshot.canInvite &&
            !snapshot.paused &&
            pairing == null &&
            !busy;
        final joinEnabled = pairing == null && !busy;
        final canReconnect = snapshot.enabled && !snapshot.paused && !busy;

        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(child: Text('设备直连', style: t.sectionLabelStyle)),
                const SynapBadge(label: '实验性', tone: SynapTone.warn),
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
              '编辑先保存在本机。两台设备连上同一局域网后，会自动补齐离线时的修改。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            if (error != null) ...[
              const SizedBox(height: 10),
              _ErrorBanner(
                message: error,
                busy: busy,
                retryKey: const ValueKey('pool-retry-refresh'),
                onRetry: () {
                  setState(() => _actionError = null);
                  _refreshSafely(widget.pool);
                },
              ),
            ],
            if (pairing != null) ...[
              const SizedBox(height: 12),
              _PairingCard(
                pairing: pairing,
                busy: busy,
                onContinue: () => _openPairing(outgoing: pairing.outgoing),
                onCancel: () => _run((pool) => pool.cancel()),
                onOpenNew: () => _openJoinedLibrary(pairing),
              ),
            ],
            if (snapshot.enabled) ...[
              const SizedBox(height: 12),
              _CurrentVaultCard(
                snapshot: snapshot,
                busy: busy,
                canReconnect: canReconnect,
                onPausedChanged: (running) =>
                    _run((pool) => pool.pause(!running)),
                onRename: _rename,
                onReconnect: () => _run((pool) => pool.reconnect()),
              ),
              const SizedBox(height: 12),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  SynapButton(
                    key: const ValueKey('pool-invite'),
                    label: '邀请设备',
                    icon: Icons.person_add_alt_1_rounded,
                    kind: SynapButtonKind.primary,
                    onPressed: inviteEnabled
                        ? () => _openPairing(outgoing: true)
                        : null,
                  ),
                  SynapButton(
                    key: const ValueKey('pool-join'),
                    label: '加入资料库',
                    icon: Icons.group_add_outlined,
                    onPressed: joinEnabled
                        ? () => _openPairing(outgoing: false)
                        : null,
                  ),
                ],
              ),
              const SizedBox(height: 18),
              _DevicesSection(devices: snapshot.devices),
            ] else ...[
              if (!activePairing) ...[
                const SizedBox(height: 12),
                _PoolOptIn(
                  controller: _nameCtrl,
                  busy: busy,
                  onEnable: _enable,
                ),
              ],
              const SizedBox(height: 12),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  SynapButton(
                    key: const ValueKey('pool-invite'),
                    label: '邀请设备',
                    icon: Icons.person_add_alt_1_rounded,
                    kind: SynapButtonKind.primary,
                    onPressed: inviteEnabled
                        ? () => _openPairing(outgoing: true)
                        : null,
                  ),
                  SynapButton(
                    key: const ValueKey('pool-join'),
                    label: '加入资料库',
                    icon: Icons.group_add_outlined,
                    onPressed: joinEnabled
                        ? () => _openPairing(outgoing: false)
                        : null,
                  ),
                ],
              ),
            ],
            const SizedBox(height: 12),
            Text(
              snapshot.enabled
                  ? '「上次确认」是两端最近一次核对历史一致的时间，不代表之后的修改已送达。'
                  : '加入已有资料库无需先启用当前库；确认前不会接收资料库内容或密钥。',
              style: t.textStyle(SynapTextRole.caption),
            ),
          ],
        );
      },
    );
  }
}

class _PoolOptIn extends StatelessWidget {
  const _PoolOptIn({
    required this.controller,
    required this.busy,
    required this.onEnable,
  });

  final TextEditingController controller;
  final bool busy;
  final VoidCallback onEnable;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('启用前请了解', style: t.textStyle(SynapTextRole.subtitle)),
          const SizedBox(height: 8),
          const _Guideline(
            icon: Icons.lan_outlined,
            text: '实验性局域网直连协议。请只邀请自己控制的设备。',
          ),
          const _Guideline(
            icon: Icons.key_outlined,
            text: '加入或邀请的设备可读取并修改整个资料库及其历史，包括模型服务 API Key、已保存的聊天快照与其他共享凭据。',
          ),
          const _Guideline(
            icon: Icons.gpp_maybe_outlined,
            text: '目前不能撤销授权。暂停只停止本机直连，不是移除授权。设备丢失时请更换相关 API Key。',
          ),
          const SizedBox(height: 4),
          Text('本机设备名称', style: t.sectionLabelStyle),
          const SizedBox(height: 4),
          Text(
            '这个名称会显示在其他设备上，最多 48 个字符。',
            style: t.textStyle(SynapTextRole.caption),
          ),
          const SizedBox(height: 6),
          SynapTextField(
            key: const ValueKey('pool-name-field'),
            controller: controller,
            enabled: !busy,
            prefixIcon: Icons.edit_note_rounded,
            hintText: '例如：我的电脑',
            textInputAction: TextInputAction.done,
            onSubmitted: busy ? null : (_) => onEnable(),
          ),
          const SizedBox(height: 10),
          SynapButton(
            key: const ValueKey('pool-enable'),
            label: '启用设备直连',
            icon: Icons.link_rounded,
            kind: SynapButtonKind.primary,
            onPressed: busy ? null : onEnable,
          ),
        ],
      ),
    );
  }
}

class _CurrentVaultCard extends StatelessWidget {
  const _CurrentVaultCard({
    required this.snapshot,
    required this.busy,
    required this.canReconnect,
    required this.onPausedChanged,
    required this.onRename,
    required this.onReconnect,
  });

  final PoolSnapshot snapshot;
  final bool busy;
  final bool canReconnect;
  final ValueChanged<bool> onPausedChanged;
  final VoidCallback onRename;
  final VoidCallback onReconnect;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final name = _nonEmpty(snapshot.name) ?? '未命名设备';
    return SynapSurface(
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('本机设备', style: t.sectionLabelStyle),
                    const SizedBox(height: 2),
                    Text(
                      name,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: t.textStyle(SynapTextRole.title),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      '资料库指纹 ${_shortFingerprint(snapshot.id)}',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '设备指纹 ${_shortFingerprint(snapshot.deviceId)}',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              SynapBadge(
                label: snapshot.paused ? '已暂停' : '运行中',
                tone: snapshot.paused ? SynapTone.warn : SynapTone.ok,
              ),
            ],
          ),
          const SizedBox(height: 10),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  SynapSwitch(
                    key: const ValueKey('pool-pause'),
                    value: !snapshot.paused,
                    onChanged: busy ? null : onPausedChanged,
                  ),
                  const SizedBox(width: 6),
                  Text(
                    snapshot.paused ? '直连已暂停' : '直连运行中',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ],
              ),
              SynapButton(
                key: const ValueKey('pool-rename'),
                label: '改设备名',
                icon: Icons.edit_outlined,
                compact: true,
                onPressed: busy ? null : onRename,
              ),
              SynapButton(
                key: const ValueKey('pool-reconnect'),
                label: '重连',
                icon: Icons.refresh_rounded,
                compact: true,
                onPressed: canReconnect ? onReconnect : null,
              ),
            ],
          ),
          if (snapshot.paused) ...[
            const SizedBox(height: 8),
            Text(
              '已暂停设备直连。现有独立配置的 WS 中继仍会运行；已配对设备保持授权，这不是撤销。',
              style: t.textStyle(SynapTextRole.caption).copyWith(color: t.warn),
            ),
          ],
        ],
      ),
    );
  }
}

class _DevicesSection extends StatelessWidget {
  const _DevicesSection({required this.devices});

  final List<PoolDevice> devices;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(child: Text('已配对设备', style: t.sectionLabelStyle)),
            if (devices.isNotEmpty)
              Text(
                '${devices.length} 台',
                style: t.textStyle(SynapTextRole.caption),
              ),
          ],
        ),
        const SizedBox(height: 8),
        if (devices.isEmpty)
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Text(
              '还没有其他设备。点击「邀请设备」生成一次性邀请，让对方在另一台设备上加入。',
              style: t.textStyle(SynapTextRole.caption),
            ),
          )
        else
          for (final device in devices)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: _DeviceCard(device: device),
            ),
      ],
    );
  }
}

class _DeviceCard extends StatelessWidget {
  const _DeviceCard({required this.device});

  final PoolDevice device;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (stateLabel, tone) = _deviceStateVisual(device.state);
    final (icon, iconColor) = switch (device.state) {
      'live' => (Icons.check_circle_outline_rounded, t.ok),
      'syncing' => (Icons.sync_rounded, t.accent),
      'connecting' => (Icons.hourglass_empty_rounded, t.accent),
      'error' => (Icons.error_outline_rounded, t.danger),
      'offline' => (Icons.cloud_off_outlined, t.textMuted),
      _ => (Icons.devices_outlined, t.textMuted),
    };
    final name = _nonEmpty(device.name) ?? '未命名设备';
    final lastSync = device.lastSync;
    return SynapSurface(
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Padding(
                padding: const EdgeInsets.only(top: 1),
                child: Icon(icon, size: 18, color: iconColor),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      name,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: t.textStyle(SynapTextRole.subtitle),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '设备指纹 ${_shortFingerprint(device.id)}',
                      style: t
                          .textStyle(SynapTextRole.code)
                          .copyWith(fontSize: 11.5, color: t.textMuted),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              SynapBadge(label: stateLabel, tone: tone),
            ],
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 10,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                lastSync == null
                    ? '上次确认：暂无'
                    : '上次确认：${_formatDateTime(lastSync)}',
                style: t.textStyle(SynapTextRole.caption),
              ),
              if (device.canInvite)
                const SynapBadge(
                  label: '可邀请',
                  tone: SynapTone.accent,
                  icon: Icons.person_add_alt_rounded,
                ),
            ],
          ),
        ],
      ),
    );
  }
}

class _PairingCard extends StatelessWidget {
  const _PairingCard({
    required this.pairing,
    required this.busy,
    required this.onContinue,
    required this.onCancel,
    required this.onOpenNew,
  });

  final PoolPairing pairing;
  final bool busy;
  final VoidCallback onContinue;
  final VoidCallback onCancel;
  final VoidCallback onOpenNew;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final state = pairing.state;
    final outgoing = pairing.outgoing;
    final active =
        state == 'inviting' ||
        state == 'joining' ||
        state == 'confirm' ||
        state == 'waiting';
    final complete = state == 'complete';
    final failed = state == 'error';
    final (title, label, tone, detail) = switch (state) {
      'inviting' =>
        outgoing
            ? ('等待设备加入', '邀请中', SynapTone.accent, '邀请 5 分钟内有效且只能使用一次。')
            : ('处理邀请', '邀请中', SynapTone.accent, '正在验证一次性邀请。'),
      'joining' => (
        '正在加入资料库',
        '加入中',
        SynapTone.accent,
        '正在建立加密连接并核对身份，完成前不会写入当前资料库。',
      ),
      'confirm' => (
        '核对 6 位确认码',
        '待确认',
        SynapTone.warn,
        '两台设备必须确认相同的确认码；确认前不会发送资料库内容或密钥。',
      ),
      'waiting' => ('等待对方确认', '等待中', SynapTone.accent, '请让对方确认相同的 6 位确认码。'),
      'complete' =>
        outgoing
            ? ('设备已加入', '已完成', SynapTone.ok, '新设备已加入；关闭面板不会移除已配对设备。')
            : ('已加入资料库', '已完成', SynapTone.ok, '新副本已准备好；打开后会切换到该资料库。'),
      'error' => ('配对未完成', '失败', SynapTone.danger, '本次配对未完成。关闭后可重新发起邀请或加入。'),
      _ => (state, state, SynapTone.neutral, ''),
    };
    final message = _nonEmpty(pairing.message);
    final peerName = _nonEmpty(pairing.peerName);
    final directory = _nonEmpty(pairing.directory);
    final code = _nonEmpty(pairing.code);
    final expiresAt = pairing.expiresAt;
    final canOpenNew = complete && !outgoing && directory != null;
    return SynapSurface(
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: Text(title, style: t.textStyle(SynapTextRole.title)),
              ),
              const SizedBox(width: 8),
              SynapBadge(label: label, tone: tone),
            ],
          ),
          if (peerName != null) ...[
            const SizedBox(height: 4),
            Text('对方设备：$peerName', style: t.textStyle(SynapTextRole.caption)),
          ],
          if (state == 'confirm' && code != null) ...[
            const SizedBox(height: 8),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
              decoration: BoxDecoration(
                color: t.surfaceSubtleBg,
                borderRadius: BorderRadius.circular(t.controlRadius),
                border: Border.all(color: t.border, width: t.borderWidth),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('确认码', style: t.sectionLabelStyle),
                  const SizedBox(height: 4),
                  Text(
                    code,
                    style: TextStyle(
                      fontFamily: 'monospace',
                      fontSize: 22,
                      fontWeight: FontWeight.w600,
                      letterSpacing: 2.5,
                      color: t.textPrimary,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ],
              ),
            ),
          ],
          if (detail.isNotEmpty) ...[
            const SizedBox(height: 6),
            Text(detail, style: t.textStyle(SynapTextRole.caption)),
          ],
          if (message != null) ...[
            const SizedBox(height: 4),
            Text(
              message,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: failed ? t.danger : t.textSecondary),
            ),
          ],
          if (directory != null) ...[
            const SizedBox(height: 6),
            Text('目标目录', style: t.sectionLabelStyle),
            const SizedBox(height: 2),
            Text(directory, style: t.textStyle(SynapTextRole.code)),
          ],
          if (expiresAt != null && !complete && !failed) ...[
            const SizedBox(height: 6),
            Text(
              '有效期至 ${_formatDateTime(expiresAt)}',
              style: t.textStyle(SynapTextRole.caption),
            ),
          ],
          const SizedBox(height: 10),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              if (active)
                SynapButton(
                  key: const ValueKey('pool-pairing-continue'),
                  label: '继续配对',
                  icon: Icons.open_in_new_rounded,
                  kind: SynapButtonKind.primary,
                  onPressed: busy ? null : onContinue,
                ),
              if (canOpenNew)
                SynapButton(
                  key: const ValueKey('pool-pairing-switch'),
                  label: '打开资料库',
                  icon: Icons.folder_open_rounded,
                  kind: SynapButtonKind.primary,
                  onPressed: busy ? null : onOpenNew,
                ),
              SynapButton(
                key: const ValueKey('pool-pairing-cancel'),
                label: complete
                    ? (outgoing ? '完成' : '知道了')
                    : failed
                    ? '知道了'
                    : '取消配对',
                icon: active ? Icons.close_rounded : null,
                kind: active
                    ? SynapButtonKind.danger
                    : SynapButtonKind.secondary,
                compact: active,
                onPressed: busy ? null : onCancel,
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _RenamePoolDialog extends StatefulWidget {
  const _RenamePoolDialog({required this.initial});

  final String initial;

  @override
  State<_RenamePoolDialog> createState() => _RenamePoolDialogState();
}

class _RenamePoolDialogState extends State<_RenamePoolDialog> {
  late final TextEditingController _ctrl = TextEditingController(
    text: widget.initial,
  );
  String? _message;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  void _submit() {
    final validation = _validateDeviceName(_ctrl.text);
    if (validation != null) {
      setState(() => _message = validation);
      return;
    }
    Navigator.of(context).pop(_ctrl.text.trim());
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return AlertDialog(
      scrollable: true,
      title: const Text('修改设备名称'),
      content: SizedBox(
        width: 340,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('本机设备名称', style: t.sectionLabelStyle),
            const SizedBox(height: 4),
            Text(
              '这个名称会显示在其他设备上，最多 48 个字符。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            const SizedBox(height: 6),
            SynapTextField(
              key: const ValueKey('pool-rename-field'),
              controller: _ctrl,
              autofocus: true,
              prefixIcon: Icons.edit_note_rounded,
              hintText: '输入新的设备名称',
              textInputAction: TextInputAction.done,
              onSubmitted: (_) => _submit(),
            ),
            if (_message != null) ...[
              const SizedBox(height: 8),
              Text(
                _message!,
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: t.danger),
              ),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-rename-cancel'),
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: () => Navigator.of(context).pop(),
        ),
        SynapButton(
          key: const ValueKey('pool-rename-save'),
          label: '保存',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: _submit,
        ),
      ],
    );
  }
}

String? _nonEmpty(String? value) {
  final text = value?.trim() ?? '';
  return text.isEmpty ? null : text;
}

String? _validateDeviceName(String raw) {
  if (RegExp(r'[\u0000-\u001F\u007F-\u009F]').hasMatch(raw)) {
    return '设备名称不能包含控制字符';
  }
  final name = raw.trim();
  if (name.isEmpty) return '请输入设备名称';
  if (name.runes.length > 48) return '设备名称不能超过 48 个字符';
  return null;
}

String _safeError(Object error) {
  var message = error.toString();
  if (message.startsWith('Bad state: ')) {
    message = message.substring('Bad state: '.length);
  } else if (message.startsWith('Exception: ')) {
    message = message.substring('Exception: '.length);
  }
  return message;
}

String _shortFingerprint(String? value) {
  final text = value?.trim() ?? '';
  if (text.isEmpty) return '—';
  if (text.length <= 12) return text;
  return '${text.substring(0, 12)}…';
}

String _formatDateTime(DateTime value) {
  final local = value.toLocal();
  String two(int number) => number.toString().padLeft(2, '0');
  return '${local.year}-${two(local.month)}-${two(local.day)} '
      '${two(local.hour)}:${two(local.minute)}';
}

(String, SynapTone) _deviceStateVisual(String state) => switch (state) {
  'connecting' => ('连接中', SynapTone.accent),
  'syncing' => ('同步中', SynapTone.accent),
  'live' => ('已连接', SynapTone.ok),
  'offline' => ('离线', SynapTone.neutral),
  'error' => ('错误', SynapTone.danger),
  _ => (state, SynapTone.neutral),
};

/// 连接状态由本地会话推送，不依赖设置页是否打开。
class SyncPeerPanel extends StatefulWidget {
  const SyncPeerPanel({super.key, required this.peers});
  final SyncPeers peers;

  @override
  State<SyncPeerPanel> createState() => _SyncPeerPanelState();
}

class _SyncPeerPanelState extends State<SyncPeerPanel> {
  bool _refreshing = false;
  String? _actionError;

  SyncPeers get _peers => widget.peers;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void didUpdateWidget(covariant SyncPeerPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.peers, widget.peers)) _refresh();
  }

  Future<void> _refresh() async {
    if (_refreshing) return;
    _refreshing = true;
    try {
      await _peers.refresh();
    } catch (_) {
      // 刷新失败由 `peers.error` / 对端 message 呈现。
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
                Expanded(child: Text('持久中继（可选）', style: t.sectionLabelStyle)),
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
              '如果两台设备很少同时在线，可以分别连接同一个中继。中继会保存密文，等另一台设备上线后补传。',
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
                  '尚未配置同步对端。只用局域网直连时可跳过。',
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
    this.retryKey = const ValueKey('sync-retry-refresh'),
  });

  final String message;
  final bool busy;
  final VoidCallback onRetry;
  final Key retryKey;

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
            key: retryKey,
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
          text: '一个 relay 实例只服务一个库。中继只保存密文，不持有内容密钥，也不是资料库成员。',
        ),
        const _Guideline(
          icon: Icons.inventory_2_outlined,
          text: '同步共享 main 的全部历史，包括模型服务配置和 API Key、已保存的聊天快照；不含未应用的草稿。',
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
