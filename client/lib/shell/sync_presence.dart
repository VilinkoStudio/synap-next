import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/sync_pool.dart';
import '../backend/sync_peers.dart';
import '../design/synap_tokens.dart';

/// 同步与设备的紧凑状态入口：点按直接打开设置的「同步」页。
///
/// - 本地库同时读取当前库的设备直连 [syncPoolOf] 与持久 WS 中继
///   [SyncPeerHost.syncPeers]；各自监听、各自刷新，不轮询、不重建外壳。
/// - 远端节点 / Web 薄客户端只说明同步由节点管理，不冒充本地设备或中继。
/// - 未配置或状态正常时保持安静；暂停、重试、出错和待确认的配对给出
///   可读的中文提示，且不遮挡或阻塞普通编辑。
class SyncPresenceEntry extends StatefulWidget {
  const SyncPresenceEntry.button({
    super.key,
    required this.session,
    required this.onOpenSync,
  }) : _style = _SyncPresenceStyle.toolbar;

  const SyncPresenceEntry.sidebar({
    super.key,
    required this.session,
    required this.onOpenSync,
  }) : _style = _SyncPresenceStyle.sidebar;

  const SyncPresenceEntry.browse({
    super.key,
    required this.session,
    required this.onOpenSync,
  }) : _style = _SyncPresenceStyle.browse;

  final LiveSessionController session;
  final VoidCallback onOpenSync;
  final _SyncPresenceStyle _style;

  @override
  State<SyncPresenceEntry> createState() => _SyncPresenceEntryState();
}

enum _SyncPresenceStyle { toolbar, sidebar, browse }

class _SyncPresenceEntryState extends State<SyncPresenceEntry> {
  SyncPool? _pool;
  SyncPeers? _peers;
  bool _relayLocked = false;
  _Presence? _presence;
  Object? _sessionKey;

  @override
  void initState() {
    super.initState();
    widget.session.addListener(_onSessionChanged);
    _rebind(notify: false);
  }

  @override
  void didUpdateWidget(covariant SyncPresenceEntry oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.session, widget.session)) {
      oldWidget.session.removeListener(_onSessionChanged);
      widget.session.addListener(_onSessionChanged);
      _rebind(notify: false);
    }
  }

  @override
  void dispose() {
    widget.session.removeListener(_onSessionChanged);
    _pool?.removeListener(_onSourceChanged);
    _peers?.removeListener(_onSourceChanged);
    super.dispose();
  }

  Object _keyOf(LiveSessionController session) => (
    session.mode,
    session.backend,
    session.localVaultDir,
    session.nodeUrl,
    session.connecting,
    session.error != null,
  );

  void _onSessionChanged() {
    if (_keyOf(widget.session) == _sessionKey) return;
    _rebind(notify: true);
  }

  void _onSourceChanged() {
    _refreshPresence(notify: true);
  }

  void _rebind({required bool notify}) {
    final session = widget.session;
    _sessionKey = _keyOf(session);

    SyncPool? pool;
    SyncPeers? peers;
    var relayLocked = false;
    if (session.mode == BackendMode.localFfi &&
        !session.connecting &&
        session.backend != null) {
      try {
        pool = syncPoolOf(session);
      } on StateError {
        pool = null;
      }
      final backend = session.backend;
      if (backend case final SyncPeerHost host) {
        try {
          peers = host.syncPeers;
        } on StateError {
          relayLocked = true;
        }
      }
    }

    if (!identical(pool, _pool)) {
      _pool?.removeListener(_onSourceChanged);
      _pool = pool;
      _pool?.addListener(_onSourceChanged);
    }
    if (!identical(peers, _peers)) {
      _peers?.removeListener(_onSourceChanged);
      _peers = peers;
      _peers?.addListener(_onSourceChanged);
    }
    _relayLocked = relayLocked;
    _refreshPresence(notify: notify);
  }

  void _refreshPresence({required bool notify}) {
    final next = _resolvePresence(widget.session, _pool, _peers, _relayLocked);
    if (next.sameAs(_presence)) return;
    _presence = next;
    if (notify && mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final presence =
        _presence ??
        _resolvePresence(widget.session, _pool, _peers, _relayLocked);
    return switch (widget._style) {
      _SyncPresenceStyle.toolbar => _buildToolbar(context, presence),
      _SyncPresenceStyle.sidebar => _buildTile(
        context,
        presence,
        mobile: false,
      ),
      _SyncPresenceStyle.browse => _buildTile(context, presence, mobile: true),
    };
  }

  Widget _buildToolbar(BuildContext context, _Presence presence) {
    final t = SynapTokens.of(context);
    final (fg, bg) = t.tone(presence.tone);
    final label = presence.emphasize ? presence.shortLabel : null;
    final Widget visual;
    if (label != null) {
      visual = Container(
        height: 30,
        padding: const EdgeInsets.symmetric(horizontal: 9),
        decoration: BoxDecoration(
          color: bg,
          borderRadius: BorderRadius.circular(t.controlRadius),
          border: Border.all(color: fg.withValues(alpha: 0.22), width: 0.75),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(presence.icon, size: 15, color: fg),
            const SizedBox(width: 5),
            Text(
              label,
              style: TextStyle(
                fontSize: 12,
                fontWeight: FontWeight.w500,
                color: fg,
              ),
            ),
          ],
        ),
      );
    } else {
      final iconColor = presence.tone == SynapTone.neutral
          ? t.textSecondary
          : fg;
      visual = SizedBox(
        width: 32,
        height: 32,
        child: Stack(
          alignment: Alignment.center,
          children: [
            Icon(presence.icon, size: 18, color: iconColor),
            if (presence.dot)
              Positioned(
                right: 4,
                top: 5,
                child: Container(
                  width: 7,
                  height: 7,
                  decoration: BoxDecoration(
                    color: fg,
                    shape: BoxShape.circle,
                    border: Border.all(color: t.chromeBg, width: 1.2),
                  ),
                ),
              ),
          ],
        ),
      );
    }
    return Semantics(
      button: true,
      label: '同步与设备：${presence.summary}',
      hint: '打开同步与设备设置',
      onTap: widget.onOpenSync,
      excludeSemantics: true,
      child: Tooltip(
        message: '同步与设备\n${presence.tooltip}',
        child: Material(
          type: MaterialType.transparency,
          child: InkWell(
            onTap: widget.onOpenSync,
            borderRadius: BorderRadius.circular(t.controlRadius),
            hoverColor: t.hoverBg,
            splashFactory: t.useSplash
                ? InkRipple.splashFactory
                : NoSplash.splashFactory,
            child: ConstrainedBox(
              constraints: const BoxConstraints(minWidth: 44, minHeight: 44),
              child: Center(widthFactor: 1, heightFactor: 1, child: visual),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildTile(
    BuildContext context,
    _Presence presence, {
    required bool mobile,
  }) {
    final t = SynapTokens.of(context);
    final (fg, _) = t.tone(presence.tone);
    final strong = presence.emphasize;
    final iconColor = presence.tone == SynapTone.neutral ? t.textSecondary : fg;
    final detailColor = strong
        ? (presence.tone == SynapTone.neutral ? t.textSecondary : fg)
        : t.textMuted;
    final showDetail = mobile || presence.showSummary;
    final radius = BorderRadius.circular(
      mobile ? t.controlRadius : t.navRadius,
    );
    return Semantics(
      button: true,
      label: '同步与设备：${presence.summary}',
      hint: '打开同步与设备设置',
      onTap: widget.onOpenSync,
      excludeSemantics: true,
      child: Tooltip(
        message: '同步与设备\n${presence.tooltip}',
        child: Material(
          color: mobile ? t.surfaceSubtleBg : Colors.transparent,
          shape: RoundedRectangleBorder(
            borderRadius: radius,
            side: mobile
                ? BorderSide(color: t.border, width: t.borderWidth)
                : BorderSide.none,
          ),
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            onTap: widget.onOpenSync,
            borderRadius: radius,
            hoverColor: t.hoverBg,
            splashFactory: t.useSplash
                ? InkRipple.splashFactory
                : NoSplash.splashFactory,
            child: ConstrainedBox(
              constraints: BoxConstraints(minHeight: mobile ? 52 : 44),
              child: Padding(
                padding: EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: mobile ? 8 : 6,
                ),
                child: Row(
                  children: [
                    SizedBox(
                      width: 26,
                      height: 26,
                      child: Stack(
                        alignment: Alignment.center,
                        children: [
                          Icon(presence.icon, size: 18, color: iconColor),
                          if (presence.dot)
                            Positioned(
                              right: 0,
                              top: 1,
                              child: Container(
                                width: 7,
                                height: 7,
                                decoration: BoxDecoration(
                                  color: fg,
                                  shape: BoxShape.circle,
                                ),
                              ),
                            ),
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            '同步与设备',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontSize: 13.5,
                              fontWeight: FontWeight.w500,
                              color: t.textPrimary,
                            ),
                          ),
                          if (showDetail) ...[
                            const SizedBox(height: 1),
                            Text(
                              presence.summary,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: t
                                  .textStyle(SynapTextRole.caption)
                                  .copyWith(
                                    color: detailColor,
                                    fontWeight: strong
                                        ? FontWeight.w500
                                        : FontWeight.w400,
                                  ),
                            ),
                          ],
                        ],
                      ),
                    ),
                    const SizedBox(width: 6),
                    Icon(
                      Icons.chevron_right_rounded,
                      size: 18,
                      color: t.textMuted,
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

@immutable
class _Presence {
  const _Presence({
    required this.icon,
    required this.tone,
    required this.summary,
    required this.tooltip,
    required this.shortLabel,
    required this.emphasize,
    required this.dot,
    required this.showSummary,
  });

  final IconData icon;
  final SynapTone tone;
  final String summary;
  final String tooltip;
  final String? shortLabel;
  final bool emphasize;
  final bool dot;
  final bool showSummary;

  bool sameAs(_Presence? other) =>
      other != null &&
      icon == other.icon &&
      tone == other.tone &&
      summary == other.summary &&
      tooltip == other.tooltip &&
      shortLabel == other.shortLabel &&
      emphasize == other.emphasize &&
      dot == other.dot &&
      showSummary == other.showSummary;
}

_Presence _resolvePresence(
  LiveSessionController session,
  SyncPool? pool,
  SyncPeers? peers,
  bool relayLocked,
) {
  if (session.mode == BackendMode.remoteHttp) {
    return _remotePresence(session);
  }
  if (session.connecting) {
    return const _Presence(
      icon: Icons.sync_rounded,
      tone: SynapTone.neutral,
      summary: '正在加载本地库',
      tooltip: '本地库加载完成后会显示设备直连与中继状态；当前仍可正常编辑。',
      shortLabel: null,
      emphasize: false,
      dot: false,
      showSummary: false,
    );
  }
  if (session.backend == null) {
    final failed = session.error != null;
    return _Presence(
      icon: Icons.sync_disabled_rounded,
      tone: SynapTone.neutral,
      summary: failed ? '本地库未连接' : '本地库尚未打开',
      tooltip: failed
          ? '本地内核未连接，暂时无法读取设备直连与中继状态。点按在设置中查看连接。'
          : '本地库尚未打开，打开后即可显示设备直连与中继状态。',
      shortLabel: null,
      emphasize: false,
      dot: false,
      showSummary: false,
    );
  }
  if (pool == null && peers == null) {
    if (relayLocked) {
      return const _Presence(
        icon: Icons.lock_outline_rounded,
        tone: SynapTone.neutral,
        summary: '本地库尚未打开',
        tooltip: '本地库打开后才能读取同步状态；请先解除锁定或重新连接。',
        shortLabel: null,
        emphasize: false,
        dot: false,
        showSummary: false,
      );
    }
    return const _Presence(
      icon: Icons.sync_disabled_rounded,
      tone: SynapTone.neutral,
      summary: '当前本地内核未提供同步',
      tooltip: '此构建没有暴露设备直连或 synap-relay 同步入口；普通编辑不受影响。点按查看同步设置。',
      shortLabel: null,
      emphasize: false,
      dot: false,
      showSummary: false,
    );
  }

  final snapshot = pool?.snapshot;
  final relayPeers = peers?.peers ?? const <SyncPeer>[];
  final pairing = snapshot?.pairing;
  if (pairing != null) return _pairingPresence(pairing);

  final poolError = _nonEmpty(pool?.error) ?? _nonEmpty(snapshot?.error);
  if (poolError != null) {
    return _Presence(
      icon: Icons.sync_problem_rounded,
      tone: SynapTone.danger,
      summary: poolError,
      tooltip: '设备直连：$poolError\n点按在同步设置中查看并重试。',
      shortLabel: '直连出错',
      emphasize: true,
      dot: true,
      showSummary: true,
    );
  }
  final relayError = _nonEmpty(peers?.error);
  if (relayError != null) {
    return _Presence(
      icon: Icons.sync_problem_rounded,
      tone: SynapTone.danger,
      summary: relayError,
      tooltip: '持久中继配置：$relayError\n点按在同步设置中查看。',
      shortLabel: '中继出错',
      emphasize: true,
      dot: true,
      showSummary: true,
    );
  }

  final poolEnabled = snapshot?.enabled ?? false;
  final poolPaused = poolEnabled && (snapshot?.paused ?? false);
  final deviceName = _nonEmpty(snapshot?.name) ?? '本机';
  final devices = poolEnabled
      ? (snapshot?.devices ?? const <PoolDevice>[])
      : const <PoolDevice>[];

  final deviceErrors = [
    for (final device in devices)
      if (device.state == 'error') device,
  ];
  if (deviceErrors.isNotEmpty) {
    final names = [
      for (final device in deviceErrors) _nonEmpty(device.name) ?? '未命名设备',
    ];
    return _Presence(
      icon: Icons.sync_problem_rounded,
      tone: SynapTone.danger,
      summary: deviceErrors.length == 1
          ? '${names.first} 连接出错'
          : '${deviceErrors.length} 台设备连接出错',
      tooltip:
          '设备直连出错：${names.join('、')}。\n'
          '离线时仍可正常编辑本机记录；点按在同步设置中查看设备状态。',
      shortLabel: '设备出错',
      emphasize: true,
      dot: true,
      showSummary: true,
    );
  }

  final relayErrors = [
    for (final peer in relayPeers)
      if (peer.state == SyncPeer.error) peer,
  ];
  if (relayErrors.isNotEmpty) {
    if (relayErrors.length == 1) {
      final error = _relayErrorMessage(relayErrors.first);
      return _Presence(
        icon: Icons.sync_problem_rounded,
        tone: SynapTone.danger,
        summary: error,
        tooltip: '$error\n离线时仍可正常编辑本机记录；点按在同步设置中检查中继地址与密钥。',
        shortLabel: '中继出错',
        emphasize: true,
        dot: true,
        showSummary: true,
      );
    }
    return _Presence(
      icon: Icons.sync_problem_rounded,
      tone: SynapTone.danger,
      summary: '${relayErrors.length} 个中继连接出错',
      tooltip: [
        '${relayErrors.length} 个中继连接出错：',
        for (final peer in relayErrors) '· ${_relayErrorMessage(peer)}',
        '离线时仍可正常编辑本机记录；点按在同步设置中检查中继地址与密钥。',
      ].join('\n'),
      shortLabel: '中继出错',
      emphasize: true,
      dot: true,
      showSummary: true,
    );
  }

  final retrying = [
    for (final peer in relayPeers)
      if (peer.state == SyncPeer.retrying) peer,
  ];
  if (retrying.isNotEmpty) {
    final retrySecs = retrying.first.retrySecs;
    final hasSecs = retrySecs != null && retrySecs > 0;
    final summary = retrying.length == 1
        ? (hasSecs ? '中继连接中断，$retrySecs 秒后重试' : '中继连接中断，等待重试')
        : (hasSecs
              ? '${retrying.length} 个中继重试中（$retrySecs 秒后重试）'
              : '${retrying.length} 个中继重试中');
    final message = _nonEmpty(retrying.first.message);
    return _Presence(
      icon: Icons.sync_rounded,
      tone: SynapTone.warn,
      summary: summary,
      tooltip: [
        summary,
        if (message != null) '最近错误：$message',
        '本机记录仍可正常编辑；点按在同步设置中检查中继地址与密钥。',
      ].join('\n'),
      shortLabel: '重试中',
      emphasize: true,
      dot: true,
      showSummary: true,
    );
  }

  final enabledRelays = [
    for (final peer in relayPeers)
      if (peer.enabled && peer.state != SyncPeer.paused) peer,
  ];
  final pausedRelays = [
    for (final peer in relayPeers)
      if (!peer.enabled || peer.state == SyncPeer.paused) peer,
  ];
  int relayCount(String state) =>
      enabledRelays.where((peer) => peer.state == state).length;
  final relayLive = relayCount(SyncPeer.live);
  final relaySyncing = relayCount(SyncPeer.syncing);
  final relayConnecting = relayCount(SyncPeer.connecting);

  final deviceLive = devices.where((device) => device.state == 'live').length;
  final deviceSyncing = devices
      .where((device) => device.state == 'syncing')
      .length;
  final deviceConnecting = devices
      .where((device) => device.state == 'connecting')
      .length;
  final deviceOffline = devices
      .where((device) => device.state == 'offline')
      .length;

  final summaryParts = <String>[];
  final tooltipParts = <String>[];
  var tone = SynapTone.neutral;
  var hasActive = false;
  var hasPaused = false;

  if (poolEnabled) {
    if (poolPaused) {
      hasPaused = true;
      summaryParts.add('设备直连已暂停');
      tooltipParts.add('「$deviceName」已暂停直连。设备授权和持久中继不受影响。点按恢复设置。');
    } else if (deviceLive + deviceSyncing + deviceConnecting > 0) {
      hasActive = true;
      summaryParts.add(
        [
          if (deviceLive > 0) '$deviceLive 台在线',
          if (deviceSyncing > 0) '$deviceSyncing 台同步中',
          if (deviceConnecting > 0) '$deviceConnecting 台连接中',
        ].join(' · '),
      );
      tooltipParts.add(
        '「$deviceName」设备直连：${_deviceDetail(devices)}。'
        '在线表示连接可用，不代表最新修改已送达。',
      );
      tone = deviceSyncing > 0 || deviceConnecting > 0
          ? SynapTone.accent
          : SynapTone.ok;
    } else if (devices.isNotEmpty) {
      final offline = deviceOffline > 0 ? deviceOffline : devices.length;
      summaryParts.add(
        deviceOffline > 0 ? '$offline 台离线' : '${devices.length} 台设备',
      );
      tooltipParts.add(
        '「$deviceName」：${_deviceDetail(devices)}。'
        '设备离线时仍可正常编辑本机记录；设备同时在线后会自动对齐。',
      );
    } else {
      summaryParts.add('暂无其他设备');
      tooltipParts.add('「$deviceName」已启用设备直连，尚无其他已配对设备。点按可邀请或加入。');
    }
  }

  if (enabledRelays.isNotEmpty) {
    hasActive = true;
    final relayParts = <String>[
      if (relayLive > 0) '中继已连接',
      if (relaySyncing > 0)
        relaySyncing == 1 ? '中继同步中' : '$relaySyncing 个中继同步中',
      if (relayConnecting > 0 && relayLive == 0 && relaySyncing == 0) '中继连接中',
    ];
    if (relayParts.isEmpty) relayParts.add('中继连接中');
    summaryParts.add(relayParts.join(' · '));
    final relayStateText = [
      if (relayLive > 0) '$relayLive 个已连接',
      if (relaySyncing > 0) '$relaySyncing 个同步中',
      if (relayConnecting > 0) '$relayConnecting 个连接中',
      if (pausedRelays.isNotEmpty) '${pausedRelays.length} 个已暂停',
    ].join('，');
    tooltipParts.add(
      '持久中继（WS）：$relayStateText。'
      '中继已连接只表示传输在线，不代表所有修改都已在本机应用；页面会在收到后原位更新。',
    );
    if (!poolPaused) {
      tone = relaySyncing > 0 || (relayConnecting > 0 && relayLive == 0)
          ? SynapTone.accent
          : SynapTone.ok;
    }
  } else if (pausedRelays.isNotEmpty) {
    hasPaused = true;
    summaryParts.add('中继已暂停');
    tooltipParts.add(
      '${pausedRelays.length} 个持久中继已暂停；本机记录不受影响，'
      '点按可在同步设置中重新启用。',
    );
  }

  if (hasPaused) tone = SynapTone.warn;

  if (summaryParts.isEmpty) {
    return const _Presence(
      icon: Icons.sync_rounded,
      tone: SynapTone.neutral,
      summary: '尚未配置设备直连或中继',
      tooltip: '尚未配置设备直连或持久中继。点按打开同步设置：可启用资料库设备直连，或添加 WS 中继。',
      shortLabel: null,
      emphasize: false,
      dot: false,
      showSummary: false,
    );
  }

  String? shortLabel;
  if (hasPaused) {
    if (poolPaused && enabledRelays.isNotEmpty) {
      shortLabel = '直连暂停';
    } else if (poolPaused && pausedRelays.isEmpty) {
      shortLabel = '直连暂停';
    } else if (!poolPaused &&
        pausedRelays.isNotEmpty &&
        enabledRelays.isEmpty) {
      shortLabel = '中继暂停';
    } else {
      shortLabel = '已暂停';
    }
  }

  final summary = summaryParts.join(' · ');
  final detail = tooltipParts.join('\n');
  return _Presence(
    icon: hasPaused && !hasActive
        ? Icons.pause_circle_outline_rounded
        : Icons.sync_rounded,
    tone: tone,
    summary: summary,
    tooltip: detail.isEmpty
        ? '$summary\n点按打开同步设置'
        : '$summary\n$detail\n点按打开同步设置',
    shortLabel: shortLabel,
    emphasize: hasPaused,
    dot: hasActive || hasPaused,
    showSummary: true,
  );
}

_Presence _remotePresence(LiveSessionController session) {
  final modeLabel = kIsWeb ? 'Web 薄客户端' : '远端节点模式';
  if (session.connecting) {
    return _Presence(
      icon: Icons.dns_outlined,
      tone: SynapTone.neutral,
      summary: '正在连接远端节点',
      tooltip: '$modeLabel：同步由节点管理，本机不保存设备直连或中继配置。',
      shortLabel: null,
      emphasize: false,
      dot: false,
      showSummary: true,
    );
  }
  if (session.error != null) {
    return _Presence(
      icon: Icons.dns_outlined,
      tone: SynapTone.neutral,
      summary: '远端节点未连接 · 同步由节点管理',
      tooltip:
          '$modeLabel：节点连接异常；恢复后同步仍由节点侧启动参数管理。'
          '本机当前仍可正常编辑已有内容。',
      shortLabel: null,
      emphasize: false,
      dot: false,
      showSummary: true,
    );
  }
  return _Presence(
    icon: Icons.dns_outlined,
    tone: SynapTone.neutral,
    summary: kIsWeb ? 'Web 薄客户端 · 由节点同步' : '远端节点 · 由节点同步',
    tooltip:
        '$modeLabel：本机不保存设备直连或中继配置，'
        '同步由节点启动参数（--relay）管理。点按查看说明。',
    shortLabel: null,
    emphasize: false,
    dot: false,
    showSummary: true,
  );
}

_Presence _pairingPresence(PoolPairing pairing) {
  final state = pairing.state;
  final outgoing = pairing.outgoing;
  final peerName = _nonEmpty(pairing.peerName);
  final message = _nonEmpty(pairing.message);
  final expiresAt = pairing.expiresAt;

  final (shortLabel, summary, detail, icon, tone) = switch (state) {
    'inviting' => (
      outgoing ? '等待加入' : '邀请中',
      outgoing ? '邀请等待设备加入' : '正在处理邀请',
      outgoing
          ? '一次性邀请 5 分钟内有效且只能使用一次；对方确认 6 位确认码前不会发送资料库内容或密钥。'
          : '正在验证一次性邀请；确认前不会发送资料库内容或密钥。',
      Icons.link_rounded,
      SynapTone.accent,
    ),
    'joining' => (
      '加入中',
      '正在加入资料库',
      '正在建立加密连接并核对身份；完成前不会写入当前资料库。',
      Icons.link_rounded,
      SynapTone.accent,
    ),
    'confirm' => (
      '待确认',
      peerName == null ? '等待核对 6 位确认码' : '与 $peerName 核对 6 位确认码',
      '两台设备必须确认相同的 6 位确认码；确认前不会发送资料库内容或密钥。',
      Icons.dialpad_rounded,
      SynapTone.warn,
    ),
    'waiting' => (
      '等待确认',
      peerName == null ? '等待对方确认' : '等待 $peerName 确认',
      '请让对方确认相同的 6 位确认码；确认前不会发送资料库内容或密钥。',
      Icons.hourglass_empty_rounded,
      SynapTone.accent,
    ),
    'complete' => (
      outgoing ? '已加入' : '待打开',
      outgoing
          ? (peerName == null ? '新设备已加入资料库' : '$peerName 已加入资料库')
          : '已加入资料库，待打开新库',
      outgoing
          ? '关闭同步设置不会移除已配对设备；设备离线时仍可继续编辑。'
          : '已创建独立的新资料库目录；请在同步设置中打开新库后再开始编辑。',
      Icons.check_circle_outline_rounded,
      SynapTone.ok,
    ),
    'error' => (
      '配对失败',
      message ?? '配对未完成',
      '本次配对未完成，可在同步设置中重新发起邀请或加入；关闭提示不会改变现有设备授权。',
      Icons.error_outline_rounded,
      SynapTone.danger,
    ),
    _ => (
      '配对中',
      '正在配对',
      '点按在同步设置中查看配对进度。',
      Icons.link_rounded,
      SynapTone.accent,
    ),
  };

  final active =
      state == 'inviting' ||
      state == 'joining' ||
      state == 'confirm' ||
      state == 'waiting';
  final peerInSummary =
      peerName != null &&
      (state == 'confirm' ||
          state == 'waiting' ||
          (state == 'complete' && outgoing));
  final tooltip = <String>[
    summary,
    if (message != null && state != 'error') message,
    detail,
    if (peerName != null && !peerInSummary) '对方设备：$peerName',
    if (expiresAt != null && active) '有效期至 ${_formatTime(expiresAt)}',
    '点按在同步设置中查看或取消',
  ].join('\n');

  return _Presence(
    icon: icon,
    tone: tone,
    summary: summary,
    tooltip: tooltip,
    shortLabel: shortLabel,
    emphasize: true,
    dot: true,
    showSummary: true,
  );
}

String? _nonEmpty(String? value) {
  final text = value?.trim() ?? '';
  return text.isEmpty ? null : text;
}

String _deviceDetail(List<PoolDevice> devices) {
  if (devices.isEmpty) return '暂无其他设备';
  return devices
      .map((device) {
        final name = _nonEmpty(device.name) ?? '未命名设备';
        final state = switch (device.state) {
          'connecting' => '连接中',
          'syncing' => '同步中',
          'live' => '在线',
          'offline' => '离线',
          'error' => '出错',
          _ => '状态未知',
        };
        final lastSync = device.lastSync;
        final aligned = lastSync == null
            ? ''
            : '，上次对齐 ${_formatTime(lastSync)}';
        return '$name：$state$aligned';
      })
      .join('；');
}

String _relayErrorMessage(SyncPeer peer) {
  final message = _nonEmpty(peer.message);
  if (message == null) {
    return '中继连接出错，请在同步设置中检查地址与密钥。';
  }
  final text = message.toLowerCase();
  if (text.contains('401') ||
      text.contains('403') ||
      text.contains('unauthorized') ||
      text.contains('forbidden')) {
    return '中继密钥校验失败，请在同步设置中检查 API Key。';
  }
  if (text.contains('404') || text.contains('not found')) {
    return '中继地址可能不正确（通常以 /v1/sync/ws 结尾）。';
  }
  if (text.contains('timeout') || text.contains('timed out')) {
    return '连接中继超时，请检查网络后重试。';
  }
  if (text.contains('reject') ||
      text.contains('did not accept') ||
      text.contains('content key') ||
      text.contains('same vault')) {
    return '中继同步帧校验失败，请确认两端使用同一份库的内容密钥。';
  }
  return '中继连接出错：$message';
}

String _formatTime(DateTime value) {
  final local = value.toLocal();
  String two(int number) => number.toString().padLeft(2, '0');
  final now = DateTime.now();
  final sameDay =
      local.year == now.year &&
      local.month == now.month &&
      local.day == now.day;
  return sameDay
      ? '${two(local.hour)}:${two(local.minute)}'
      : '${local.month}-${local.day} ${two(local.hour)}:${two(local.minute)}';
}
