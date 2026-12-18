import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/live_session.dart';
import '../backend/sync_pool.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'vault_directory_field.dart';

/// 打开信任池配对窗口。
///
/// [outgoing] 为 true 时生成一次性邀请；为 false 时通过邀请加入并在完成后
/// 切换到新副本。窗口只描述当前连接，连接或资料库切换后不会作用于新库。
Future<void> showPoolPairing(
  BuildContext context, {
  required LiveSessionController session,
  required SyncPool pool,
  required bool outgoing,
}) {
  return showDialog<void>(
    context: context,
    builder: (_) =>
        _PoolPairingDialog(session: session, pool: pool, outgoing: outgoing),
  );
}

class _PoolPairingDialog extends StatefulWidget {
  const _PoolPairingDialog({
    required this.session,
    required this.pool,
    required this.outgoing,
  });

  final LiveSessionController session;
  final SyncPool pool;
  final bool outgoing;

  @override
  State<_PoolPairingDialog> createState() => _PoolPairingDialogState();
}

class _PoolPairingDialogState extends State<_PoolPairingDialog> {
  final _inviteInput = TextEditingController();
  final _deviceName = TextEditingController();
  late final TextEditingController _directory;
  final _invitationText = TextEditingController();

  late final int _startGeneration;
  late final BackendMode _startMode;
  late final String _startDir;
  late final Object? _startBackend;

  Timer? _timer;

  bool _allowInvite = false;
  bool _submitting = false;
  bool _closing = false;
  bool _copied = false;
  bool _stale = false;
  bool _inviteStarted = false;
  bool _joinStarted = false;
  bool _joinHandled = false;
  bool _switching = false;
  bool _switched = false;
  bool _acknowledged = false;
  bool _leftPool = false;
  bool _ignoreSessionChanges = false;
  bool _sawPairing = false;

  String? _invitation;
  DateTime? _localExpiry;
  String? _actionError;
  String? _switchedPath;
  String? _submittedDirectory;
  DateTime? _lastExpiry;
  bool _expiryRefreshSent = false;
  int? _lastCountdownSeconds;

  Future<void>? _pendingCommand;

  bool get _sessionStillCurrent =>
      identical(widget.session.backend, _startBackend) &&
      widget.session.generation == _startGeneration &&
      widget.session.mode == _startMode &&
      widget.session.localVaultDir == _startDir;

  bool get _poolUsable =>
      !_stale &&
      !_leftPool &&
      !_closing &&
      _sessionStillCurrent &&
      !_poolBusy();

  @override
  void initState() {
    super.initState();
    _startGeneration = widget.session.generation;
    _startMode = widget.session.mode;
    _startDir = widget.session.localVaultDir;
    _startBackend = widget.session.backend;
    _directory = TextEditingController(
      text: widget.outgoing ? '' : _suggestJoinDirectory(_startDir),
    );
    widget.pool.addListener(_onPoolChanged);
    widget.session.addListener(_onSessionChanged);
    _timer = Timer.periodic(const Duration(seconds: 1), _onTick);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      unawaited(_refresh());
      _checkSnapshot();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    widget.pool.removeListener(_onPoolChanged);
    widget.session.removeListener(_onSessionChanged);
    _inviteInput.dispose();
    _deviceName.dispose();
    _directory.dispose();
    _invitationText.dispose();
    super.dispose();
  }

  PoolSnapshot? _safeSnapshot() {
    if (_stale || _leftPool) return null;
    try {
      return widget.pool.snapshot;
    } catch (_) {
      return null;
    }
  }

  void _clearInvitationMemory() {
    _invitationText.clear();
    _invitation = null;
    _localExpiry = null;
    _copied = false;
  }

  Future<void> _refresh() async {
    if (!mounted || !_poolUsable) return;
    try {
      await widget.pool.refresh();
    } catch (_) {
      // refresh 的约定是不抛错；这里只防意外，界面错误由 snapshot 呈现。
    }
  }

  void _onSessionChanged() {
    if (!mounted || _ignoreSessionChanges || _stale) return;
    if (!_sessionStillCurrent) {
      _clearInvitationMemory();
      setState(() {
        _stale = true;
        _submitting = false;
        _actionError = null;
      });
    }
  }

  void _onPoolChanged() {
    if (!mounted) return;
    if (!_ignoreSessionChanges && !_stale && !_sessionStillCurrent) {
      _onSessionChanged();
      return;
    }
    if (_stale || _leftPool) {
      setState(() {});
      return;
    }
    final pairing = _safeSnapshot()?.pairing;
    if (_invitation != null &&
        pairing != null &&
        pairing.outgoing &&
        pairing.state != 'inviting') {
      _clearInvitationMemory();
    }
    if (pairing != null && pairing.outgoing != widget.outgoing) {
      // 另一方向的配对正在进行：不消费、不确认，只刷新显示。
      if (mounted) setState(() {});
      return;
    }
    if (pairing != null && pairing.outgoing == widget.outgoing) {
      _sawPairing = true;
    } else if (pairing == null &&
        _sawPairing &&
        !_joinHandled &&
        !_switching &&
        !_closing) {
      // 配对在别处被取消或确认完成：回到初始步骤，不保留一次性文本。
      _sawPairing = false;
      _inviteStarted = false;
      _joinStarted = false;
      _clearInvitationMemory();
      _actionError = null;
    }
    if (!widget.outgoing &&
        pairing != null &&
        !pairing.outgoing &&
        pairing.state == 'complete' &&
        !_joinHandled) {
      unawaited(_completeJoin(pairing));
    }
    if (pairing?.expiresAt != _lastExpiry) {
      _lastExpiry = pairing?.expiresAt;
      _expiryRefreshSent = false;
      _lastCountdownSeconds = null;
    }
    setState(() {});
  }

  void _checkSnapshot() {
    if (!mounted || _stale || _leftPool) return;
    final snapshot = _safeSnapshot();
    if (snapshot == null) return;
    final pairing = snapshot.pairing;
    if (pairing != null && pairing.outgoing == widget.outgoing) {
      _sawPairing = true;
    }
    if (!widget.outgoing &&
        pairing != null &&
        !pairing.outgoing &&
        pairing.state == 'complete' &&
        !_joinHandled) {
      unawaited(_completeJoin(pairing));
    }
    if (mounted) setState(() {});
  }

  void _onTick(Timer timer) {
    if (!mounted) return;
    if (_stale || _leftPool) return;
    if (!_sessionStillCurrent) {
      _onSessionChanged();
      return;
    }
    final expiry = _currentExpiry();
    if (expiry == null) return;
    final remaining = expiry.difference(DateTime.now());
    final seconds = remaining <= Duration.zero
        ? -1
        : (remaining.inMilliseconds / 1000).ceil();
    if (seconds == _lastCountdownSeconds) return;
    _lastCountdownSeconds = seconds;
    if (seconds <= 0 && !_expiryRefreshSent) {
      _expiryRefreshSent = true;
      unawaited(_refresh());
    }
    setState(() {});
  }

  bool _poolBusy() {
    if (_stale || _leftPool) return true;
    try {
      return widget.pool.busy;
    } catch (_) {
      return true;
    }
  }

  String? _safePoolError() {
    if (_stale || _leftPool) return null;
    try {
      final error = widget.pool.error;
      return error == null || error.isEmpty ? null : error;
    } catch (_) {
      return null;
    }
  }

  DateTime? _currentExpiry() {
    if (_stale || _leftPool) return null;
    final snapshot = _safeSnapshot();
    final pairing = snapshot?.pairing;
    if (pairing != null && pairing.outgoing == widget.outgoing) {
      final active =
          pairing.state == 'inviting' ||
          pairing.state == 'joining' ||
          pairing.state == 'confirm' ||
          pairing.state == 'waiting';
      if (!active) return null;
      return pairing.expiresAt ??
          (widget.outgoing && pairing.state == 'inviting'
              ? _localExpiry
              : null);
    }
    if (widget.outgoing && _invitation != null) return _localExpiry;
    return null;
  }

  bool _isExpired(DateTime? expiry) {
    if (expiry == null) return false;
    return !DateTime.now().isBefore(expiry);
  }

  String _remainingLabel(DateTime expiry) {
    final remaining = expiry.difference(DateTime.now());
    if (remaining <= Duration.zero) return '已过期';
    final seconds = (remaining.inMilliseconds / 1000).ceil();
    final minutes = seconds ~/ 60;
    final secs = seconds % 60;
    return '$minutes:${secs.toString().padLeft(2, '0')}';
  }

  void _setError(String? message) {
    if (!mounted) return;
    setState(() => _actionError = message);
  }

  Future<void> _generateInvite() async {
    if (_submitting || _closing || !_poolUsable) return;
    final snapshot = _safeSnapshot();
    if (snapshot == null) return;
    if (snapshot.paused) {
      _setError('资料库已暂停直连，请先在同步设置中恢复后再生成邀请。');
      return;
    }
    if (!snapshot.canInvite) {
      _setError('当前设备没有介绍新成员的权限，无法生成邀请。');
      return;
    }
    setState(() {
      _submitting = true;
      _actionError = null;
    });
    final future = widget.pool.invite(_allowInvite);
    _pendingCommand = future.then<void>(
      (_) {},
      onError: (Object _, StackTrace _) {},
    );
    try {
      final invitation = await future;
      if (!mounted) return;
      if (_stale ||
          _leftPool ||
          !_sessionStillCurrent ||
          _ignoreSessionChanges) {
        if (!_stale && !_leftPool) {
          _clearInvitationMemory();
          setState(() => _stale = true);
        }
        return;
      }
      _inviteStarted = true;
      final current = _safeSnapshot()?.pairing;
      _sawPairing = current != null && current.outgoing == widget.outgoing;
      _invitation = invitation;
      _invitationText.text = invitation;
      _localExpiry = DateTime.now().add(const Duration(minutes: 5));
      _lastExpiry = null;
      _expiryRefreshSent = false;
      _lastCountdownSeconds = null;
      _copied = false;
      setState(() => _actionError = null);
    } catch (error) {
      if (mounted && !_stale) setState(() => _actionError = '$error');
    } finally {
      _pendingCommand = null;
      if (mounted) setState(() => _submitting = false);
    }
  }

  Future<void> _copyInvitation() async {
    final invitation = _invitation;
    if (invitation == null || invitation.isEmpty) return;
    final expiry = _currentExpiry();
    if (_isExpired(expiry)) {
      _setError('邀请已过期，请取消后重新生成。');
      return;
    }
    try {
      await Clipboard.setData(ClipboardData(text: invitation));
      if (mounted) setState(() => _copied = true);
    } catch (error) {
      if (mounted) setState(() => _actionError = '复制失败：$error');
    }
  }

  Future<void> _submitJoin() async {
    if (_submitting || _closing || !_poolUsable) return;
    final snapshot = _safeSnapshot();
    if (snapshot == null) return;
    if (snapshot.paused) {
      _setError('资料库已暂停直连，请先在同步设置中恢复后再加入。');
      return;
    }
    final invitation = _inviteInput.text.trim();
    final name = _deviceName.text.trim();
    final directory = _directory.text.trim();
    if (invitation.isEmpty) {
      _setError('请粘贴另一台设备生成的邀请文本。');
      return;
    }
    if (name.isEmpty) {
      _setError('请填写本机设备名称。');
      return;
    }
    if (directory.isEmpty) {
      _setError('请填写新副本的完整绝对目录路径。');
      return;
    }
    if (!_isAbsolutePath(directory)) {
      _setError('新副本目录必须是完整的绝对路径。');
      return;
    }
    if (RegExp(r'^[\\/]+$').hasMatch(directory) ||
        RegExp(r'^[A-Za-z]:[\\/]*$').hasMatch(directory)) {
      _setError('请填写尚不存在的新目录，不能直接使用根目录。');
      return;
    }
    if (_trimTrailingSeparators(directory) ==
        _trimTrailingSeparators(widget.session.localVaultDir)) {
      _setError('新副本需要使用不同于当前资料库的目录。');
      return;
    }
    setState(() {
      _submitting = true;
      _actionError = null;
    });
    try {
      // 目标必须是尚不存在的新目录；inspect 成功说明已有库/目录，不能覆盖。
      try {
        await maintainVault(directory, 'inspect');
        if (!mounted) return;
        setState(() => _actionError = '目标目录已存在，请选择尚不存在的新目录。');
        return;
      } catch (_) {
        // 目录不存在（或不是可检查的库）时继续，最终由原生加入流程拒绝非法目标。
      }
      if (!mounted ||
          _stale ||
          _leftPool ||
          _closing ||
          !_sessionStillCurrent) {
        return;
      }
      _submittedDirectory = directory;
      final future = widget.pool.join(
        invitation: invitation,
        name: name,
        directory: directory,
      );
      _pendingCommand = future.then<void>(
        (_) {},
        onError: (Object _, StackTrace _) {},
      );
      await future;
      if (!mounted) return;
      if (_stale || _leftPool || !_sessionStillCurrent) {
        _clearInvitationMemory();
        if (!_stale && !_leftPool) setState(() => _stale = true);
        return;
      }
      _joinStarted = true;
      _inviteInput.clear();
      final current = _safeSnapshot()?.pairing;
      if (current != null && current.outgoing == widget.outgoing) {
        _sawPairing = true;
      }
      setState(() => _actionError = null);
      _checkSnapshot();
    } catch (error) {
      if (mounted && !_stale) setState(() => _actionError = '$error');
    } finally {
      _pendingCommand = null;
      if (mounted) setState(() => _submitting = false);
    }
  }

  Future<void> _confirm(PoolPairing pairing) async {
    if (_submitting || _closing || !_poolUsable) return;
    if (pairing.outgoing != widget.outgoing || pairing.state != 'confirm') {
      _setError('配对状态已变化，请重新核对。');
      return;
    }
    final code = pairing.code;
    if (code == null || !RegExp(r'^\d{6}$').hasMatch(code)) {
      _setError('验证码尚未就绪，请等待对方设备显示 6 位数字。');
      return;
    }
    if (!_sessionStillCurrent) {
      _setError('当前资料库已切换，无法确认此配对。');
      return;
    }
    setState(() {
      _submitting = true;
      _actionError = null;
    });
    final future = widget.pool.confirm(code);
    _pendingCommand = future.then<void>(
      (_) {},
      onError: (Object _, StackTrace _) {},
    );
    try {
      await future;
      if (mounted && !_stale) setState(() => _actionError = null);
    } catch (error) {
      if (mounted && !_stale) setState(() => _actionError = '$error');
    } finally {
      _pendingCommand = null;
      if (mounted) setState(() => _submitting = false);
    }
  }

  Future<void> _completeJoin(PoolPairing pairing) async {
    if (_joinHandled || _stale || _leftPool || _closing || !mounted) return;
    _joinHandled = true;
    final path = (pairing.directory ?? _submittedDirectory)?.trim() ?? '';
    if (path.isEmpty) {
      setState(() {
        _switching = false;
        _actionError = '配对已完成，但没有可打开的新资料库目录。';
      });
      return;
    }
    if (!_sessionStillCurrent) {
      _clearInvitationMemory();
      setState(() {
        _stale = true;
        _actionError = null;
      });
      return;
    }
    setState(() {
      _switching = true;
      _actionError = null;
    });
    if (_stale || !_sessionStillCurrent) {
      _clearInvitationMemory();
      if (!_stale) {
        setState(() {
          _stale = true;
          _switching = false;
          _actionError = null;
        });
      } else {
        setState(() => _switching = false);
      }
      return;
    }
    if (_closing) {
      if (mounted) setState(() => _switching = false);
      return;
    }
    if (!_acknowledged) {
      try {
        await widget.pool.cancel();
        _acknowledged = true;
      } catch (_) {
        // 即使确认失败也继续打开已完成的副本；完成状态不会因关闭窗口撤销成员。
      }
    }
    if (!mounted) return;
    if (_closing) {
      setState(() => _switching = false);
      return;
    }
    if (_stale || !_sessionStillCurrent) {
      _clearInvitationMemory();
      if (!_stale) setState(() => _stale = true);
      setState(() => _switching = false);
      return;
    }
    _ignoreSessionChanges = true;
    _leftPool = true;
    if (mounted) setState(() {});
    try {
      await widget.session.switchMode(
        BackendMode.localFfi,
        localVaultDir: path,
      );
      if (!mounted) return;
      setState(() {
        _switching = false;
        _switched = true;
        _switchedPath = path;
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _switching = false;
        _switched = false;
        _actionError = '已加入资料库，但无法切换到新副本：$error。新副本位于 $path，当前仍使用原资料库。';
      });
    }
  }

  Future<void> _awaitPending() async {
    final pending = _pendingCommand;
    if (pending == null) return;
    try {
      await pending;
    } catch (_) {}
  }

  bool _canCancelPool({required bool force}) {
    if (_stale || _leftPool || _acknowledged || !_sessionStillCurrent) {
      return false;
    }
    final pairing = _safeSnapshot()?.pairing;
    if (force) return pairing != null;
    if (pairing != null) {
      if (pairing.outgoing == widget.outgoing) return true;
      return false;
    }
    return _inviteStarted || _joinStarted;
  }

  Future<void> _cancelAndClose({
    bool force = false,
    bool ignoreCancelError = false,
  }) async {
    if (_closing) return;
    setState(() {
      _closing = true;
      _actionError = null;
    });
    await _awaitPending();
    if (!mounted) return;
    if (_canCancelPool(force: force)) {
      try {
        await widget.pool.cancel();
        _acknowledged = true;
      } catch (error) {
        if (!ignoreCancelError && mounted && !_stale) {
          setState(() {
            _closing = false;
            _actionError = '$error';
          });
          return;
        }
      }
    }
    if (!mounted) return;
    _clearInvitationMemory();
    Navigator.of(context).pop();
  }

  Future<void> _finishAndClose() => _cancelAndClose(ignoreCancelError: true);

  /// 关闭/返回/点遮罩。
  ///
  /// 进行中的配对保留为可恢复状态（可再次打开继续）；完成或失败状态则用
  /// [SyncPool.cancel] 确认，避免遗留结束态卡片。显式取消仍由 [cancel] 完成。
  Future<void> _close() async {
    if (_closing) return;
    setState(() => _closing = true);
    await _awaitPending();
    if (!mounted) return;
    if (!_switched && !_stale && !_leftPool && !_acknowledged) {
      final pairing = _safeSnapshot()?.pairing;
      final expiry = pairing?.expiresAt;
      final expired = expiry != null && !DateTime.now().isBefore(expiry);
      final terminal =
          pairing != null &&
          pairing.outgoing == widget.outgoing &&
          (pairing.state == 'complete' || pairing.state == 'error' || expired);
      if (terminal && _sessionStillCurrent) {
        try {
          await widget.pool.cancel();
          _acknowledged = true;
        } catch (_) {
          // 关闭窗口不能卡住；失败时配对仍会保留为可恢复状态。
        }
      }
    }
    if (!mounted) return;
    _clearInvitationMemory();
    Navigator.of(context).pop();
  }

  String _titleText(PoolPairing? pairing) {
    if (_stale) return '配对已失效';
    if (_leftPool) {
      if (_switching) return '正在打开新资料库';
      return _switched ? '已加入资料库' : '加入完成';
    }
    if (pairing != null && pairing.outgoing != widget.outgoing) {
      return '另一项配对正在进行';
    }
    if (!widget.outgoing) {
      if (pairing == null) return '加入资料库';
      return switch (pairing.state) {
        'joining' => '正在加入资料库',
        'confirm' => '核对验证码',
        'waiting' => '等待对方确认',
        'complete' => '已加入资料库',
        'error' => '加入失败',
        _ => '加入资料库',
      };
    }
    if (pairing == null) return '邀请设备加入资料库';
    return switch (pairing.state) {
      'inviting' => '等待对方加入',
      'joining' => '正在连接对方设备',
      'confirm' => '核对验证码',
      'waiting' => '等待对方确认',
      'complete' => '设备已加入',
      'error' => '配对失败',
      _ => '邀请设备加入资料库',
    };
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) unawaited(_close());
      },
      child: _buildDialog(context, t),
    );
  }

  Widget _buildDialog(BuildContext context, SynapTokens t) {
    if (_stale) {
      return AlertDialog(
        scrollable: true,
        title: const Text('配对已失效'),
        content: SizedBox(
          width: 420,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _noticeBox(
                t,
                icon: Icons.info_outline_rounded,
                color: t.textMuted,
                text: '当前连接或资料库已切换，此配对窗口不会再操作新的资料库。请关闭窗口；如仍需配对，请回到当前资料库重新打开。',
              ),
            ],
          ),
        ),
        actions: [
          SynapButton(
            key: const ValueKey('pool-close'),
            label: '关闭',
            kind: SynapButtonKind.primary,
            onPressed: _closing ? null : () => _close(),
          ),
        ],
      );
    }
    if (_leftPool) return _buildPostSwitch(t);
    final snapshot = _safeSnapshot();
    if (snapshot == null) {
      return AlertDialog(
        scrollable: true,
        title: const Text('配对已失效'),
        content: const Text('无法读取当前资料库的配对状态，请关闭后重试。'),
        actions: [
          SynapButton(
            key: const ValueKey('pool-close'),
            label: '关闭',
            kind: SynapButtonKind.primary,
            onPressed: _closing ? null : () => _close(),
          ),
        ],
      );
    }
    final pairing = snapshot.pairing;
    if (pairing != null && pairing.outgoing != widget.outgoing) {
      return _buildMismatch(t, pairing);
    }
    if (widget.outgoing) {
      if (pairing != null) return _buildOutgoingState(t, snapshot, pairing);
      if (_invitation != null || _inviteStarted) {
        return _buildInvitePanel(t, snapshot, null);
      }
      return _buildInviteSetup(t, snapshot);
    }
    if (pairing != null) return _buildIncomingState(t, pairing);
    if (_joinStarted) return _buildWaiting(t, null, joining: true);
    return _buildJoinSetup(t, snapshot);
  }

  Widget _buildPostSwitch(SynapTokens t) {
    final path = _switchedPath ?? _submittedDirectory ?? '';
    final Widget body;
    if (_switching) {
      body = Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('加入已完成，正在打开新资料库…', style: t.textStyle(SynapTextRole.body)),
          if (path.isNotEmpty) ...[
            const SizedBox(height: 8),
            _pathBox(t, path),
          ],
        ],
      );
    } else if (_switched) {
      body = Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _noticeBox(
            t,
            icon: Icons.check_circle_outline_rounded,
            color: t.ok,
            text: '已加入资料库并打开新副本。配对设备已保存，关闭此窗口不会解除配对。',
          ),
          if (path.isNotEmpty) ...[
            const SizedBox(height: 10),
            Text('新副本位置', style: t.sectionLabelStyle),
            const SizedBox(height: 4),
            _pathBox(t, path),
          ],
        ],
      );
    } else {
      body = Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _noticeBox(
            t,
            icon: Icons.warning_amber_rounded,
            color: t.warn,
            text: _actionError ?? '已加入资料库，但无法自动打开新副本。',
          ),
          if (path.isNotEmpty) ...[
            const SizedBox(height: 10),
            Text('新副本位置', style: t.sectionLabelStyle),
            const SizedBox(height: 4),
            _pathBox(t, path),
          ],
        ],
      );
    }
    return AlertDialog(
      scrollable: true,
      title: Text(_switching ? '正在打开新资料库' : (_switched ? '已加入资料库' : '加入完成')),
      content: SizedBox(width: 420, child: body),
      actions: [
        SynapButton(
          key: const ValueKey('pool-done'),
          label: '完成',
          kind: SynapButtonKind.primary,
          onPressed: _closing ? null : () => _close(),
        ),
      ],
    );
  }

  Widget _buildMismatch(SynapTokens t, PoolPairing pairing) {
    final incoming = !pairing.outgoing;
    final direction = incoming ? '本机正在加入另一份资料库' : '另一台设备正在加入本资料库';
    final state = _pairingStateLabel(pairing);
    final peer = pairing.peerName.trim();
    return AlertDialog(
      scrollable: true,
      title: const Text('另一项配对正在进行'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _noticeBox(
              t,
              icon: Icons.info_outline_rounded,
              color: t.textMuted,
              text: '同一资料库一次只能进行一项配对。当前：$direction（$state）。请在对应入口继续，或先取消当前配对。',
            ),
            if (peer.isNotEmpty) ...[
              const SizedBox(height: 8),
              Text('对方设备：$peer', style: t.textStyle(SynapTextRole.body)),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 10),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-close'),
          label: '关闭',
          kind: SynapButtonKind.ghost,
          onPressed: _closing ? null : () => _close(),
        ),
        SynapButton(
          key: const ValueKey('pool-cancel'),
          label: '取消当前配对',
          kind: SynapButtonKind.danger,
          onPressed: _closing ? null : () => _cancelAndClose(force: true),
        ),
      ],
    );
  }

  Widget _buildInviteSetup(SynapTokens t, PoolSnapshot snapshot) {
    final paused = snapshot.paused;
    final hostError = _actionError == null
        ? (_safePoolError() ?? snapshot.error)
        : null;
    final canGenerate =
        _poolUsable && !_submitting && !paused && snapshot.canInvite;
    return AlertDialog(
      scrollable: true,
      title: const Text('邀请设备加入资料库'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (snapshot.name.trim().isNotEmpty)
              Text(
                '资料库：${snapshot.name.trim()}',
                style: t.textStyle(SynapTextRole.body),
              ),
            if (snapshot.name.trim().isNotEmpty) const SizedBox(height: 8),
            _scopeWarning(t),
            if (paused) ...[
              const SizedBox(height: 10),
              _noticeBox(
                t,
                icon: Icons.pause_circle_outline_rounded,
                color: t.warn,
                text: '资料库已暂停直连。请先在同步设置中恢复，再生成邀请。暂停直连不会撤销已配对设备。',
              ),
            ],
            if (!snapshot.canInvite) ...[
              const SizedBox(height: 10),
              _noticeBox(
                t,
                icon: Icons.lock_outline_rounded,
                color: t.warn,
                text: '当前设备没有介绍新成员的权限，无法生成邀请。',
              ),
            ],
            if (hostError != null && hostError.isNotEmpty) ...[
              const SizedBox(height: 10),
              _errorText(t, hostError),
            ],
            const SizedBox(height: 12),
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SynapCheckbox(
                  key: const ValueKey('pool-invite-allow'),
                  value: _allowInvite,
                  onChanged: _submitting
                      ? null
                      : (value) => setState(() => _allowInvite = value),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: GestureDetector(
                    onTap: _submitting
                        ? null
                        : () => setState(() => _allowInvite = !_allowInvite),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          '允许新设备继续邀请其他设备',
                          style: t.textStyle(SynapTextRole.body),
                        ),
                        const SizedBox(height: 3),
                        Text(
                          '勾选后，它可以独立批准其他设备加入，不再需要本机确认。',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.key_rounded,
              color: t.textMuted,
              text: '邀请仅显示一次，5 分钟内有效。请私下发给另一台设备，核对两端的确认码后再批准。',
            ),
            if (_submitting) ...[
              const SizedBox(height: 10),
              Text('正在生成邀请…', style: t.textStyle(SynapTextRole.caption)),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 10),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-close'),
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: _closing ? null : () => _cancelAndClose(),
        ),
        SynapButton(
          key: const ValueKey('pool-invite-generate'),
          label: _submitting ? '正在生成…' : '生成邀请',
          icon: Icons.add_link_rounded,
          kind: SynapButtonKind.primary,
          onPressed: canGenerate ? () => _generateInvite() : null,
        ),
      ],
    );
  }

  Widget _buildInvitePanel(
    SynapTokens t,
    PoolSnapshot snapshot,
    PoolPairing? pairing,
  ) {
    final expiry = _currentExpiry();
    final expired = _isExpired(expiry);
    final invitation = _invitation;
    final hasText = invitation != null && invitation.isNotEmpty;
    final peer = pairing?.peerName.trim() ?? '';
    return AlertDialog(
      scrollable: true,
      title: const Text('等待对方加入'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                SynapBadge(
                  label: expired ? '已过期' : '等待加入',
                  tone: expired ? SynapTone.danger : SynapTone.accent,
                ),
                if (peer.isNotEmpty) ...[
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '对方设备：$peer',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ),
                ],
              ],
            ),
            const SizedBox(height: 10),
            if (hasText) ...[
              Text('一次性邀请（仅显示一次）', style: t.sectionLabelStyle),
              const SizedBox(height: 6),
              Container(
                constraints: const BoxConstraints(maxHeight: 86),
                decoration: BoxDecoration(
                  color: t.surfaceSubtleBg,
                  borderRadius: BorderRadius.circular(t.controlRadius),
                  border: Border.all(color: t.border, width: t.borderWidth),
                ),
                child: TextField(
                  key: const ValueKey('pool-invite-text'),
                  controller: _invitationText,
                  readOnly: true,
                  autocorrect: false,
                  enableSuggestions: false,
                  minLines: 2,
                  maxLines: 3,
                  style: t
                      .textStyle(SynapTextRole.code)
                      .copyWith(fontSize: 11, height: 1.35),
                  decoration: const InputDecoration(
                    border: InputBorder.none,
                    isDense: true,
                    contentPadding: EdgeInsets.all(10),
                  ),
                ),
              ),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  SynapButton(
                    key: const ValueKey('pool-invite-copy'),
                    label: _copied ? '已复制' : '复制邀请',
                    icon: _copied ? Icons.check_rounded : Icons.copy_rounded,
                    compact: true,
                    kind: SynapButtonKind.primary,
                    onPressed: expired || _closing
                        ? null
                        : () => _copyInvitation(),
                  ),
                  Text(
                    '请勿公开分享或写入日志。',
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(color: t.warn),
                  ),
                ],
              ),
            ] else ...[
              _noticeBox(
                t,
                icon: Icons.key_off_outlined,
                color: t.textMuted,
                text: '邀请已生成。为保护一次性秘密，邀请文本仅在生成时显示一次，无法在此再次查看；如果还没有复制，请取消后重新生成。',
              ),
            ],
            if (expiry != null) ...[
              const SizedBox(height: 10),
              Text(
                expired
                    ? '邀请已过期，请取消后重新生成。'
                    : '邀请有效期剩余 ${_remainingLabel(expiry)}',
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: expired ? t.danger : t.textMuted),
              ),
            ],
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.warning_amber_rounded,
              color: t.warn,
              text:
                  '对方加入后可以读取并修改整个资料库及其历史，包括保存的 API Key、模型服务配置和聊天快照。本实验协议暂不支持撤销；若设备遗失，请更换相关凭据。',
            ),
            if (snapshot.paused) ...[
              const SizedBox(height: 8),
              _errorText(t, '资料库已暂停直连，对方暂时无法连接；请在同步设置中恢复。'),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 8),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-cancel'),
          label: '取消',
          kind: SynapButtonKind.danger,
          onPressed: _closing ? null : () => _cancelAndClose(),
        ),
      ],
    );
  }

  Widget _buildJoinSetup(SynapTokens t, PoolSnapshot snapshot) {
    final paused = snapshot.paused;
    final hostError = _actionError == null
        ? (_safePoolError() ?? snapshot.error)
        : null;
    final canSubmit = _poolUsable && !_submitting && !paused;
    return AlertDialog(
      scrollable: true,
      title: const Text('加入资料库'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _scopeWarning(t),
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.shield_outlined,
              color: t.warn,
              text:
                  '加入会在新目录中建立一份空副本并接收整个资料库历史，包括保存的 API Key、模型服务配置和聊天快照。确认前不会传输数据或密钥；双方确认相同验证码前不会开始复制。',
            ),
            if (paused) ...[
              const SizedBox(height: 10),
              _noticeBox(
                t,
                icon: Icons.pause_circle_outline_rounded,
                color: t.warn,
                text: '资料库已暂停直连。请先在同步设置中恢复，再加入。',
              ),
            ],
            if (hostError != null && hostError.isNotEmpty) ...[
              const SizedBox(height: 10),
              _errorText(t, hostError),
            ],
            const SizedBox(height: 14),
            Text('邀请文本', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            TextField(
              key: const ValueKey('pool-join-invitation'),
              controller: _inviteInput,
              enabled: !_submitting && !_closing,
              autocorrect: false,
              enableSuggestions: false,
              minLines: 3,
              maxLines: 5,
              keyboardType: TextInputType.multiline,
              style: TextStyle(fontSize: 13, color: t.textPrimary),
              decoration: InputDecoration(
                hintText: '粘贴另一台设备生成的完整邀请文本',
                hintStyle: TextStyle(fontSize: 13, color: t.textMuted),
                isDense: true,
                filled: true,
                fillColor: t.surfaceSubtleBg,
                contentPadding: const EdgeInsets.all(10),
                enabledBorder: OutlineInputBorder(
                  borderRadius: BorderRadius.circular(t.controlRadius),
                  borderSide: BorderSide(color: t.border, width: t.borderWidth),
                ),
                focusedBorder: OutlineInputBorder(
                  borderRadius: BorderRadius.circular(t.controlRadius),
                  borderSide: BorderSide(color: t.accent, width: 1.4),
                ),
              ),
            ),
            const SizedBox(height: 12),
            Text('本机设备名称', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            SynapTextField(
              key: const ValueKey('pool-join-name'),
              controller: _deviceName,
              enabled: !_submitting && !_closing,
              prefixIcon: Icons.devices_other_rounded,
              hintText: '例如：我的笔记本或手机',
            ),
            const SizedBox(height: 12),
            VaultDirectoryField(
              key: const ValueKey('pool-join-directory'),
              controller: _directory,
              label: '新副本目录（尚不存在，上级目录需已存在）',
              enabled: !_submitting && !_closing,
              newDirectory: true,
              onError: (error) => _setError('$error'),
            ),
            const SizedBox(height: 6),
            Text(
              '默认建议放在当前资料库旁边的同级目录；也可以填写其他绝对路径，但上级目录必须已经存在。不会覆盖已有目录或当前资料库。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.shield_outlined,
              color: t.textMuted,
              text: '新副本与新建库相同，默认采用内嵌保护；如需额外加密保护，可在加入后的安全与恢复中开启。',
            ),
            const SizedBox(height: 8),
            _noticeBox(
              t,
              icon: Icons.warning_amber_rounded,
              color: t.warn,
              text:
                  '本实验协议暂不支持远程撤销：加入后本机可长期离线读取已收到的内容，仅靠暂停或断开连接无法收回。请只加入你信任的邀请。',
            ),
            if (_submitting) ...[
              const SizedBox(height: 10),
              Text('正在提交加入请求…', style: t.textStyle(SynapTextRole.caption)),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 10),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-close'),
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: _closing ? null : () => _cancelAndClose(),
        ),
        SynapButton(
          key: const ValueKey('pool-join-submit'),
          label: _submitting ? '正在加入…' : '加入并核验',
          icon: Icons.login_rounded,
          kind: SynapButtonKind.primary,
          onPressed: canSubmit ? () => _submitJoin() : null,
        ),
      ],
    );
  }

  Widget _buildOutgoingState(
    SynapTokens t,
    PoolSnapshot snapshot,
    PoolPairing pairing,
  ) {
    switch (pairing.state) {
      case 'inviting':
        return _buildInvitePanel(t, snapshot, pairing);
      case 'confirm':
        return _buildConfirm(t, pairing);
      case 'complete':
        return _buildCompleteOutgoing(t, pairing);
      case 'error':
        return _buildPairingError(t, pairing);
      case 'joining':
        return _buildWaiting(t, pairing, joining: true);
      case 'waiting':
        return _buildWaiting(t, pairing, joining: false);
      default:
        return _buildWaiting(t, pairing, joining: true);
    }
  }

  Widget _buildIncomingState(SynapTokens t, PoolPairing pairing) {
    switch (pairing.state) {
      case 'complete':
        return _buildCompleteIncoming(t, pairing);
      case 'confirm':
        return _buildConfirm(t, pairing);
      case 'error':
        return _buildPairingError(t, pairing);
      case 'joining':
        return _buildWaiting(t, pairing, joining: true);
      case 'waiting':
        return _buildWaiting(t, pairing, joining: false);
      case 'inviting':
        return _buildWaiting(t, pairing, joining: false);
      default:
        return _buildWaiting(t, pairing, joining: false);
    }
  }

  Widget _buildWaiting(
    SynapTokens t,
    PoolPairing? pairing, {
    required bool joining,
  }) {
    final expiry = pairing?.expiresAt;
    final expired = _isExpired(expiry);
    final peer = pairing?.peerName.trim() ?? '';
    final note = pairing?.message.trim() ?? '';
    final message = joining
        ? '正在通过局域网连接对方设备，并等待出现 6 位验证码。'
        : '已确认验证码，正在等待对方确认并完成资料库复制。';
    return AlertDialog(
      scrollable: true,
      title: Text(_titleText(pairing)),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                SynapBadge(
                  label: pairing == null ? '正在连接' : _pairingStateLabel(pairing),
                  tone: expired ? SynapTone.danger : SynapTone.accent,
                ),
                if (peer.isNotEmpty) ...[
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '对方设备：$peer',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                  ),
                ],
              ],
            ),
            const SizedBox(height: 10),
            Text(message, style: t.textStyle(SynapTextRole.body)),
            if (note.isNotEmpty) ...[
              const SizedBox(height: 6),
              Text(
                note,
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: t.textMuted),
              ),
            ],
            if (expiry != null) ...[
              const SizedBox(height: 8),
              Text(
                expired
                    ? '本次邀请已过期，请取消后重试。'
                    : '剩余有效期 ${_remainingLabel(expiry)}',
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: expired ? t.danger : t.textMuted),
              ),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 10),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-cancel'),
          label: '取消',
          kind: SynapButtonKind.danger,
          onPressed: _closing ? null : () => _cancelAndClose(),
        ),
      ],
    );
  }

  Widget _buildConfirm(SynapTokens t, PoolPairing pairing) {
    final code = pairing.code;
    final validCode = code != null && RegExp(r'^\d{6}$').hasMatch(code);
    final shownCode = validCode ? code : '等待验证码';
    final peerName = pairing.peerName.trim();
    final peer = peerName.isEmpty ? '对方设备' : peerName;
    final canConfirm = validCode && _poolUsable && !_submitting;
    return AlertDialog(
      scrollable: true,
      title: const Text('核对验证码'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              '请确认另一台设备（$peer）上显示的验证码与下方完全一致。',
              style: t.textStyle(SynapTextRole.body),
            ),
            const SizedBox(height: 12),
            Container(
              width: double.infinity,
              padding: const EdgeInsets.symmetric(vertical: 14, horizontal: 12),
              decoration: BoxDecoration(
                color: t.surfaceSubtleBg,
                borderRadius: BorderRadius.circular(t.controlRadius),
                border: Border.all(color: t.border, width: t.borderWidth),
              ),
              child: Column(
                children: [
                  Text('6 位验证码', style: t.sectionLabelStyle),
                  const SizedBox(height: 6),
                  Text(
                    shownCode,
                    key: const ValueKey('pool-pairing-code'),
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontSize: 28,
                      fontWeight: FontWeight.w700,
                      letterSpacing: 4,
                      fontFamily: 'monospace',
                      color: validCode ? t.textPrimary : t.textMuted,
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(height: 10),
            Text('对方设备：$peer', style: t.textStyle(SynapTextRole.caption)),
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.verified_user_outlined,
              color: t.warn,
              text:
                  '双方必须各自确认同一个验证码，且该验证码绑定本次连接。确认一致前不会传输任何数据或密钥。若名称或验证码不一致，请立即取消。',
            ),
            if (!validCode) ...[
              const SizedBox(height: 8),
              Text(
                '正在等待对方设备给出 6 位验证码…',
                style: t.textStyle(SynapTextRole.caption),
              ),
            ],
            if (_actionError != null) ...[
              const SizedBox(height: 8),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-cancel'),
          label: '取消',
          kind: SynapButtonKind.ghost,
          onPressed: _closing ? null : () => _cancelAndClose(),
        ),
        SynapButton(
          key: const ValueKey('pool-confirm'),
          label: _submitting ? '正在确认…' : '确认一致',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: canConfirm ? () => _confirm(pairing) : null,
        ),
      ],
    );
  }

  Widget _buildCompleteOutgoing(SynapTokens t, PoolPairing pairing) {
    final peer = pairing.peerName.trim();
    return AlertDialog(
      scrollable: true,
      title: const Text('设备已加入'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _noticeBox(
              t,
              icon: Icons.check_circle_outline_rounded,
              color: t.ok,
              text: peer.isEmpty
                  ? '新设备已通过确认并加入资料库。之后可在同步页查看设备状态和最近同步时间。'
                  : '“$peer”已通过确认并加入资料库。之后可在同步页查看设备状态和最近同步时间。',
            ),
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.info_outline_rounded,
              color: t.textMuted,
              text: '关闭此窗口不会移除已配对设备。暂停直连只停止当前连接，不是撤销；本实验协议暂不支持远程撤销。',
            ),
            if (_actionError != null) ...[
              const SizedBox(height: 8),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-done'),
          label: '完成',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: _closing ? null : () => _finishAndClose(),
        ),
      ],
    );
  }

  Widget _buildCompleteIncoming(SynapTokens t, PoolPairing pairing) {
    final path = pairing.directory ?? _submittedDirectory ?? '';
    if (_switching || !_joinHandled) {
      return AlertDialog(
        scrollable: true,
        title: const Text('已加入资料库'),
        content: SizedBox(
          width: 420,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('配对完成，正在打开新资料库…', style: t.textStyle(SynapTextRole.body)),
              if (path.isNotEmpty) ...[
                const SizedBox(height: 8),
                _pathBox(t, path),
              ],
            ],
          ),
        ),
        actions: [
          SynapButton(
            key: const ValueKey('pool-close'),
            label: '关闭',
            kind: SynapButtonKind.ghost,
            onPressed: _closing ? null : () => _close(),
          ),
        ],
      );
    }
    return AlertDialog(
      scrollable: true,
      title: const Text('加入完成'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _noticeBox(
              t,
              icon: Icons.warning_amber_rounded,
              color: t.warn,
              text: _actionError ?? '加入已完成，但无法自动打开新副本。',
            ),
            if (path.isNotEmpty) ...[
              const SizedBox(height: 10),
              _pathBox(t, path),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-done'),
          label: '关闭',
          kind: SynapButtonKind.primary,
          onPressed: _closing ? null : () => _finishAndClose(),
        ),
      ],
    );
  }

  Widget _buildPairingError(SynapTokens t, PoolPairing pairing) {
    final details = pairing.message.trim();
    return AlertDialog(
      scrollable: true,
      title: Text(widget.outgoing ? '配对失败' : '加入失败'),
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _noticeBox(
              t,
              icon: Icons.error_outline_rounded,
              color: t.danger,
              text: details.isEmpty ? '本次配对没有完成，请关闭后重新生成邀请或重新加入。' : details,
            ),
            const SizedBox(height: 10),
            _noticeBox(
              t,
              icon: Icons.info_outline_rounded,
              color: t.textMuted,
              text: widget.outgoing
                  ? '失败或过期的邀请不能再次使用。已配对的其他设备不会因此被移除。'
                  : '失败或过期的邀请不能再次使用；本次没有打开新资料库，当前资料库保持不变。',
            ),
            if (_actionError != null) ...[
              const SizedBox(height: 8),
              _errorText(t, _actionError!),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          key: const ValueKey('pool-done'),
          label: '关闭',
          kind: SynapButtonKind.primary,
          onPressed: _closing ? null : () => _finishAndClose(),
        ),
      ],
    );
  }

  String _pairingStateLabel(PoolPairing pairing) => switch (pairing.state) {
    'inviting' => '等待加入',
    'joining' => '正在连接',
    'confirm' => '核对验证码',
    'waiting' => '等待完成',
    'complete' => '已完成',
    'error' => '失败',
    _ => pairing.state,
  };

  Widget _scopeWarning(SynapTokens t) {
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(Icons.warning_amber_rounded, size: 16, color: t.warn),
              const SizedBox(width: 6),
              Text('配对范围与风险', style: t.textStyle(SynapTextRole.subtitle)),
            ],
          ),
          const SizedBox(height: 6),
          Text(
            '两台设备都能读写整个资料库，查看全部历史，包括保存的 API Key 和聊天快照。\n'
            '目前不能撤销授权。暂停直连也不会删除对方的副本。',
            style: t.textStyle(SynapTextRole.caption),
          ),
        ],
      ),
    );
  }

  Widget _noticeBox(
    SynapTokens t, {
    required IconData icon,
    required Color color,
    required String text,
  }) {
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(10),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 1),
            child: Icon(icon, size: 16, color: color),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              text,
              style: t.textStyle(SynapTextRole.caption).copyWith(color: color),
            ),
          ),
        ],
      ),
    );
  }

  Widget _errorText(SynapTokens t, String message) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 1),
          child: Icon(Icons.error_outline_rounded, size: 16, color: t.danger),
        ),
        const SizedBox(width: 6),
        Expanded(
          child: Text(
            message,
            style: t.textStyle(SynapTextRole.caption).copyWith(color: t.danger),
          ),
        ),
      ],
    );
  }

  Widget _pathBox(SynapTokens t, String path) {
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: SelectableText(
        path,
        style: t.textStyle(SynapTextRole.code).copyWith(fontSize: 12),
      ),
    );
  }
}

String _suggestJoinDirectory(String current) {
  var path = current.trim();
  if (path.isEmpty) return '';
  final usesBackslash = path.contains(r'\') && !path.contains('/');
  final sep = usesBackslash ? r'\' : '/';
  while (path.length > 1 && (path.endsWith('/') || path.endsWith(r'\'))) {
    if (RegExp(r'^[A-Za-z]:[\\/]$').hasMatch(path)) break;
    path = path.substring(0, path.length - 1);
  }
  final lastSlash = path.lastIndexOf('/');
  final lastBackslash = path.lastIndexOf(r'\');
  final split = lastSlash > lastBackslash ? lastSlash : lastBackslash;
  String parent;
  String base;
  if (split < 0) {
    parent = '';
    base = path;
  } else if (split == 0) {
    parent = '/';
    base = path.substring(1);
  } else if (split == 2 && RegExp(r'^[A-Za-z]:').hasMatch(path)) {
    parent = path.substring(0, 2);
    base = path.substring(3);
  } else {
    parent = path.substring(0, split);
    base = path.substring(split + 1);
  }
  if (base.isEmpty) base = 'synap';
  final name = '$base-joined';
  if (parent.isEmpty) return name;
  if (parent == '/') return '/$name';
  if (RegExp(r'^[A-Za-z]:$').hasMatch(parent)) return '$parent$sep$name';
  return '$parent$sep$name';
}

bool _isAbsolutePath(String value) {
  if (value.startsWith('/')) return true;
  if (RegExp(r'^[A-Za-z]:[\\/]').hasMatch(value)) return true;
  if (value.startsWith(r'\\')) return true;
  return false;
}

String _trimTrailingSeparators(String value) {
  var path = value.trim();
  while (path.length > 1 && (path.endsWith('/') || path.endsWith(r'\'))) {
    if (RegExp(r'^[A-Za-z]:[\\/]$').hasMatch(path)) break;
    path = path.substring(0, path.length - 1);
  }
  return path;
}
