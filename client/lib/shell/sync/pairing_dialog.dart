import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../backend/live_session.dart';
import '../../backend/sync_pool.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'sync_words.dart';

/// 打开添加设备的窗口。[outgoing] 为真时由这台设备邀请别人，否则用别人的
/// 邀请在这台设备上新建一份副本。
Future<void> showPairing(
  BuildContext context, {
  required LiveSessionController session,
  required SyncPool pool,
  required bool outgoing,
}) => showDialog<void>(
  context: context,
  barrierDismissible: false,
  builder: (_) =>
      _PairingDialog(session: session, pool: pool, outgoing: outgoing),
);

/// 窗口关着的时候，设置页上也看得到这次添加走到哪了。
class PairingCard extends StatelessWidget {
  const PairingCard({super.key, required this.pairing, required this.onOpen});

  final PoolPairing pairing;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final words = pairingWords(pairing);
    final (icon, tone) = switch (pairing.step) {
      PairingStep.complete => (Icons.check_rounded, SynapTone.ok),
      PairingStep.error => (Icons.error_outline_rounded, SynapTone.warn),
      _ => (Icons.add_link_rounded, SynapTone.accent),
    };
    return SynapSurface(
      padding: const EdgeInsets.fromLTRB(14, 11, 10, 11),
      child: Row(
        children: [
          Icon(icon, size: 20, color: t.tone(tone).$1),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(words.title, style: t.textStyle(SynapTextRole.subtitle)),
                if (pairing.progress != null) ...[
                  const SizedBox(height: 6),
                  _CopyProgress(progress: pairing.progress!),
                ],
              ],
            ),
          ),
          const SizedBox(width: 10),
          SynapButton(
            key: const ValueKey('sync-pairing-open'),
            label: '查看',
            compact: true,
            onPressed: onOpen,
          ),
        ],
      ),
    );
  }
}

class _PairingDialog extends StatefulWidget {
  const _PairingDialog({
    required this.session,
    required this.pool,
    required this.outgoing,
  });

  final LiveSessionController session;
  final SyncPool pool;
  final bool outgoing;

  @override
  State<_PairingDialog> createState() => _PairingDialogState();
}

class _PairingDialogState extends State<_PairingDialog> {
  /// 打开窗口时是哪一份资料库。
  late final int _generation;
  late final _name = TextEditingController(text: widget.pool.suggestedName);
  late final _place = TextEditingController(
    text: widget.outgoing ? '' : widget.pool.suggestCopyPath(),
  );
  final _ticket = TextEditingController();

  bool _allowInvite = false;
  bool _choosePlace = false;
  bool _working = false;
  bool _opening = false;

  /// 只在这个窗口里。关掉就没有了，内核也不会再给第二次。
  String? _invitation;
  SyncTrouble? _failed;
  String? _openFailure;

  @override
  void initState() {
    super.initState();
    _generation = widget.session.generation;
    widget.session.addListener(_leaveOldLibrary);
    widget.pool.addListener(_forgetUsedInvitation);
  }

  @override
  void dispose() {
    widget.session.removeListener(_leaveOldLibrary);
    widget.pool.removeListener(_forgetUsedInvitation);
    _name.dispose();
    _place.dispose();
    _ticket.dispose();
    super.dispose();
  }

  /// 资料库换了，这个窗口说的就不再是当前这份。
  void _leaveOldLibrary() {
    if (_opening || widget.session.generation == _generation) return;
    if (mounted) Navigator.of(context).pop();
  }

  void _forgetUsedInvitation() {
    final step = widget.pool.snapshot.pairing?.step;
    if (_invitation != null && step != null && step != PairingStep.inviting) {
      _invitation = null;
    }
  }

  Future<void> _run(Future<void> Function() command) async {
    if (_working) return;
    setState(() {
      _working = true;
      _failed = null;
    });
    try {
      await command();
    } on SyncTrouble catch (trouble) {
      _failed = trouble;
      if (trouble.code == 'place') _choosePlace = true;
    } finally {
      if (mounted) setState(() => _working = false);
    }
  }

  Future<void> _invite() => _run(() async {
    final enabled = widget.pool.snapshot.enabled;
    _invitation = await widget.pool.invite(
      allowInvite: _allowInvite,
      name: enabled ? null : _name.text.trim(),
    );
  });

  Future<void> _join() => _run(() async {
    await widget.pool.join(
      invitation: _ticket.text.trim(),
      name: _name.text.trim(),
      directory: _place.text.trim(),
    );
    _ticket.clear();
  });

  Future<void> _paste() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    if (data?.text case final text? when mounted) {
      setState(() => _ticket.text = text.trim());
    }
  }

  /// 回到第一步。用过或作废的邀请不留。
  Future<void> _again() => _run(() async {
    await widget.pool.cancel();
    _invitation = null;
    if (!_choosePlace && !widget.outgoing) {
      _place.text = widget.pool.suggestCopyPath();
    }
  });

  Future<void> _putAway() async {
    await _run(widget.pool.cancel);
    if (mounted && _failed == null) Navigator.of(context).pop();
  }

  Future<void> _close(PoolPairing? pairing) async {
    // 没人用过的邀请跟着窗口一起作废：文字已经看不到了，留着只是多一个口子。
    if (pairing?.step == PairingStep.inviting) return _putAway();
    Navigator.of(context).pop();
  }

  Future<void> _open(PoolPairing pairing) async {
    final directory = pairing.directory;
    if (directory == null || _opening) return;
    setState(() {
      _opening = true;
      _openFailure = null;
    });
    final navigator = Navigator.of(context);
    try {
      await widget.session.switchMode(
        BackendMode.localFfi,
        localVaultDir: directory,
      );
      if (mounted) navigator.pop();
    } catch (error) {
      if (mounted) setState(() => _openFailure = '$error');
    } finally {
      if (mounted) setState(() => _opening = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final narrow = MediaQuery.sizeOf(context).width < 560;
    return ListenableBuilder(
      listenable: widget.pool,
      builder: (context, _) {
        final current = widget.pool.snapshot.pairing;
        // 反方向的添加是另一回事，内核会说正忙。
        final pairing = current?.outgoing == widget.outgoing ? current : null;
        final body = _Frame(
          title: widget.outgoing ? '添加设备' : '加入别处的资料库',
          onClose: _working || _opening ? null : () => _close(pairing),
          child: AnimatedSize(
            duration: const Duration(milliseconds: 160),
            alignment: Alignment.topCenter,
            child: _step(pairing),
          ),
        );
        return narrow
            ? Dialog.fullscreen(child: SafeArea(child: body))
            : Dialog(
                clipBehavior: Clip.antiAlias,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 480),
                  child: body,
                ),
              );
      },
    );
  }

  Widget _step(PoolPairing? pairing) {
    if (pairing == null) return widget.outgoing ? _offer() : _accept();
    return switch (pairing.step) {
      PairingStep.inviting => _handOut(pairing),
      PairingStep.confirm => _compare(pairing),
      PairingStep.complete => _done(pairing),
      PairingStep.error => _stopped(pairing),
      _ => _underway(pairing),
    };
  }

  List<Widget> _failure() => [
    if (_failed case final trouble?) ...[
      const SizedBox(height: 12),
      _Trouble(trouble: trouble),
    ],
  ];

  Widget _offer() {
    final enabled = widget.pool.snapshot.enabled;
    return _Step(
      title: '再加一台设备',
      body: '它会得到这份资料库完整的一份。之后两边各自写，碰面时自动补齐。',
      actions: [
        SynapButton(
          key: const ValueKey('pairing-invite'),
          label: '生成邀请',
          kind: SynapButtonKind.primary,
          onPressed: _working ? null : _invite,
        ),
      ],
      children: [
        if (!enabled) ...[
          const _Label('这台设备叫什么'),
          SynapTextField(
            key: const ValueKey('pairing-name'),
            controller: _name,
            enabled: !_working,
          ),
          const SizedBox(height: 14),
        ],
        _Choice(
          key: const ValueKey('pairing-allow-invite'),
          value: _allowInvite,
          title: '允许它再介绍别的设备',
          body: '打开后，它也能把第三台设备带进这份资料库。',
          onChanged: _working
              ? null
              : (value) => setState(() => _allowInvite = value),
        ),
        const SizedBox(height: 14),
        const _Note(
          icon: Icons.info_outline_rounded,
          text:
              '请只加你自己掌握的设备。整份资料库都会过去，包括存在里面的模型密钥和'
              '聊天记录；加进来以后，目前还不能把它移出。',
        ),
        ..._failure(),
      ],
    );
  }

  Widget _accept() {
    return _Step(
      title: '粘贴邀请',
      body: '在已有资料库的那台设备上，打开 设置 → 同步 → 添加设备，把邀请发过来。',
      actions: [
        SynapButton(
          key: const ValueKey('pairing-join'),
          label: '加入',
          kind: SynapButtonKind.primary,
          onPressed: _working || _ticket.text.trim().isEmpty ? null : _join,
        ),
      ],
      children: [
        SynapTextField(
          key: const ValueKey('pairing-ticket'),
          controller: _ticket,
          hintText: '邀请文字',
          obscureText: true,
          autocorrect: false,
          enableSuggestions: false,
          enabled: !_working,
          onChanged: (_) => setState(() {}),
        ),
        const SizedBox(height: 8),
        _Start(
          SynapButton(
            key: const ValueKey('pairing-paste'),
            label: '从剪贴板粘贴',
            icon: Icons.content_paste_rounded,
            compact: true,
            onPressed: _paste,
          ),
        ),
        const SizedBox(height: 14),
        const _Label('这台设备叫什么'),
        SynapTextField(
          key: const ValueKey('pairing-name'),
          controller: _name,
          enabled: !_working,
        ),
        const SizedBox(height: 14),
        const _Note(
          icon: Icons.shield_outlined,
          text: '会在这台设备上新建一份副本。现在打开的资料库不会被改动或覆盖。',
        ),
        const SizedBox(height: 8),
        if (_choosePlace) ...[
          const _Label('副本放在哪里'),
          SynapTextField(
            key: const ValueKey('pairing-place'),
            controller: _place,
            enabled: !_working,
          ),
        ] else
          _Start(
            SynapButton(
              key: const ValueKey('pairing-choose-place'),
              label: '更改存放位置',
              kind: SynapButtonKind.ghost,
              compact: true,
              onPressed: () => setState(() => _choosePlace = true),
            ),
          ),
        ..._failure(),
      ],
    );
  }

  Widget _handOut(PoolPairing pairing) {
    final invitation = _invitation;
    if (invitation == null) {
      return _Step(
        title: '邀请已经发出',
        body: '邀请文字只在生成时显示一次。还没有人用过它，可以作废后重新生成。',
        actions: [
          SynapButton(
            key: const ValueKey('pairing-again'),
            label: '重新生成',
            kind: SynapButtonKind.primary,
            onPressed: _working ? null : _again,
          ),
        ],
        children: _failure(),
      );
    }
    return _Step(
      title: '在另一台设备上使用这份邀请',
      body: null,
      actions: const [],
      children: [
        const _Numbered(1, '打开 Synap，进入 设置 → 同步'),
        const _Numbered(2, '选「加入别处的资料库」，粘贴复制到的邀请'),
        const _Numbered(3, '两边出现同一组数字时，各点一次确认'),
        const SizedBox(height: 12),
        _InvitationText(text: invitation),
        const SizedBox(height: 10),
        _Expiry(at: pairing.expiresAt, onExpired: widget.pool.refresh),
        ..._failure(),
      ],
    );
  }

  Widget _compare(PoolPairing pairing) {
    final words = pairingWords(pairing);
    final code = pairing.code ?? '';
    return _Step(
      title: words.title,
      body: words.body,
      actions: [
        SynapButton(
          key: const ValueKey('pairing-refuse'),
          label: '不一样',
          onPressed: _putAway,
        ),
        SynapButton(
          key: const ValueKey('pairing-confirm'),
          label: widget.outgoing ? '一样，让它加入' : '一样，加入',
          kind: SynapButtonKind.primary,
          onPressed: _working || code.isEmpty
              ? null
              : () => _run(() => widget.pool.confirm(code)),
        ),
      ],
      children: [
        _Digits(code: code),
        const SizedBox(height: 10),
        _Expiry(at: pairing.expiresAt, onExpired: widget.pool.refresh),
        ..._failure(),
      ],
    );
  }

  Widget _underway(PoolPairing pairing) {
    final words = pairingWords(pairing);
    final admitted =
        pairing.step == PairingStep.copying ||
        pairing.step == PairingStep.installing;
    return _Step(
      title: words.title,
      body: words.body,
      actions: [
        SynapButton(
          key: const ValueKey('pairing-cancel'),
          label: admitted && widget.outgoing ? '停止复制' : '取消',
          onPressed: _putAway,
        ),
      ],
      children: [
        _CopyProgress(progress: pairing.progress),
        ..._failure(),
      ],
    );
  }

  Widget _done(PoolPairing pairing) {
    final words = pairingWords(pairing);
    final directory = pairing.directory;
    final mine = !pairing.outgoing && directory != null;
    return _Step(
      icon: Icons.check_circle_outline_rounded,
      tone: SynapTone.ok,
      title: words.title,
      body: words.body,
      actions: [
        if (mine) ...[
          if (!_opening)
            SynapButton(
              key: const ValueKey('pairing-later'),
              label: '以后再打开',
              onPressed: _putAway,
            ),
          SynapButton(
            key: const ValueKey('pairing-open'),
            label: _opening ? '正在打开…' : '现在打开',
            kind: SynapButtonKind.primary,
            onPressed: _opening ? null : () => _open(pairing),
          ),
        ] else
          SynapButton(
            key: const ValueKey('pairing-done'),
            label: '完成',
            kind: SynapButtonKind.primary,
            onPressed: _working ? null : _putAway,
          ),
      ],
      children: [
        if (mine) ...[
          const _Label('副本在这里'),
          SelectableText(
            directory,
            style: SynapTokens.of(context).textStyle(SynapTextRole.code),
          ),
        ],
        if (_openFailure case final failure?) ...[
          const SizedBox(height: 12),
          _Note(
            icon: Icons.error_outline_rounded,
            text: '没能打开新的资料库，现在用的还是原来那份。$failure',
          ),
        ],
      ],
    );
  }

  Widget _stopped(PoolPairing pairing) {
    final words = pairingWords(pairing);
    return _Step(
      icon: Icons.error_outline_rounded,
      tone: SynapTone.warn,
      title: words.title,
      body: words.body,
      actions: [
        SynapButton(
          key: const ValueKey('pairing-dismiss'),
          label: '关闭',
          onPressed: _putAway,
        ),
        SynapButton(
          key: const ValueKey('pairing-again'),
          label: widget.outgoing ? '重新生成邀请' : '换一份邀请',
          kind: SynapButtonKind.primary,
          onPressed: _working ? null : _again,
        ),
      ],
      children: _failure(),
    );
  }
}

class _Frame extends StatelessWidget {
  const _Frame({
    required this.title,
    required this.onClose,
    required this.child,
  });

  final String title;
  final VoidCallback? onClose;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ColoredBox(
      color: t.canvasBg,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 10, 10, 10),
            child: Row(
              children: [
                Expanded(
                  child: Text(title, style: t.textStyle(SynapTextRole.title)),
                ),
                SynapIconButton(
                  key: const ValueKey('pairing-close'),
                  icon: Icons.close_rounded,
                  tooltip: '关闭',
                  onPressed: onClose,
                ),
              ],
            ),
          ),
          const SynapDivider(),
          Flexible(child: SingleChildScrollView(child: child)),
        ],
      ),
    );
  }
}

class _Step extends StatelessWidget {
  const _Step({
    required this.title,
    required this.body,
    required this.actions,
    required this.children,
    this.icon,
    this.tone = SynapTone.neutral,
  });

  final String title;
  final String? body;
  final List<Widget> actions;
  final List<Widget> children;
  final IconData? icon;
  final SynapTone tone;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 18, 20, 20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (icon != null) ...[
            Align(
              alignment: Alignment.centerLeft,
              child: Icon(icon, size: 30, color: t.tone(tone).$1),
            ),
            const SizedBox(height: 10),
          ],
          Semantics(
            liveRegion: true,
            header: true,
            child: Text(
              title,
              style: t.textStyle(SynapTextRole.title).copyWith(fontSize: 17),
            ),
          ),
          if (body != null && body!.isNotEmpty) ...[
            const SizedBox(height: 6),
            Text(
              body!,
              style: t
                  .textStyle(SynapTextRole.subtitle)
                  .copyWith(fontWeight: FontWeight.w400, height: 1.55),
            ),
          ],
          if (children.isNotEmpty) const SizedBox(height: 16),
          ...children,
          if (actions.isNotEmpty) ...[
            const SizedBox(height: 20),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              runSpacing: 8,
              children: actions,
            ),
          ],
        ],
      ),
    );
  }
}

class _Label extends StatelessWidget {
  const _Label(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 6),
    child: Text(
      text,
      style: SynapTokens.of(context).textStyle(SynapTextRole.caption),
    ),
  );
}

class _Note extends StatelessWidget {
  const _Note({required this.icon, required this.text});

  final IconData icon;
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 1),
          child: Icon(icon, size: 15, color: t.textMuted),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: Text(
            text,
            style: t
                .textStyle(SynapTextRole.caption)
                .copyWith(color: t.textSecondary, height: 1.5),
          ),
        ),
      ],
    );
  }
}

class _Trouble extends StatelessWidget {
  const _Trouble({required this.trouble});

  final SyncTrouble trouble;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final words = troubleWords(trouble.code);
    final (fg, bg) = t.tone(SynapTone.warn);
    return Semantics(
      liveRegion: true,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        decoration: BoxDecoration(
          color: bg,
          borderRadius: BorderRadius.circular(t.controlRadius),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              words.what,
              style: TextStyle(
                fontSize: 13,
                fontWeight: FontWeight.w600,
                color: fg,
              ),
            ),
            if (words.next != null) ...[
              const SizedBox(height: 2),
              Text(
                words.next!,
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: t.textPrimary, height: 1.5),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class _Choice extends StatelessWidget {
  const _Choice({
    super.key,
    required this.value,
    required this.title,
    required this.body,
    required this.onChanged,
  });

  final bool value;
  final String title;
  final String body;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return MergeSemantics(
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onChanged == null ? null : () => onChanged!(!value),
        child: Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    title,
                    style: TextStyle(
                      fontSize: 13.5,
                      fontWeight: FontWeight.w500,
                      color: t.textPrimary,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(body, style: t.textStyle(SynapTextRole.caption)),
                ],
              ),
            ),
            const SizedBox(width: 12),
            SynapSwitch(value: value, onChanged: onChanged),
          ],
        ),
      ),
    );
  }
}

class _Numbered extends StatelessWidget {
  const _Numbered(this.number, this.text);

  final int number;
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 20,
            child: Text(
              '$number',
              style: t
                  .textStyle(SynapTextRole.subtitle)
                  .copyWith(color: t.accent, fontWeight: FontWeight.w600),
            ),
          ),
          Expanded(
            child: Text(
              text,
              style: t
                  .textStyle(SynapTextRole.subtitle)
                  .copyWith(fontWeight: FontWeight.w400),
            ),
          ),
        ],
      ),
    );
  }
}

/// 拿到这段文字的人就能申请加入，所以屏幕上不显示原文，只能复制。
class _InvitationText extends StatefulWidget {
  const _InvitationText({required this.text});

  final String text;

  @override
  State<_InvitationText> createState() => _InvitationTextState();
}

class _InvitationTextState extends State<_InvitationText> {
  bool _copied = false;

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.text));
    if (mounted) setState(() => _copied = true);
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              '一次性邀请 ••••••••••••••••',
              maxLines: 1,
              overflow: TextOverflow.clip,
              softWrap: false,
              style: t
                  .textStyle(SynapTextRole.subtitle)
                  .copyWith(fontWeight: FontWeight.w400),
            ),
          ),
          const SizedBox(width: 8),
          SynapButton(
            key: const ValueKey('pairing-copy'),
            label: _copied ? '已复制' : '复制邀请',
            icon: _copied ? Icons.check_rounded : Icons.copy_rounded,
            kind: _copied ? SynapButtonKind.secondary : SynapButtonKind.primary,
            onPressed: _copy,
          ),
        ],
      ),
    );
  }
}

/// 按钮在拉满宽度的一列里靠左，不被撑开。
class _Start extends StatelessWidget {
  const _Start(this.child);

  final Widget child;

  @override
  Widget build(BuildContext context) =>
      Align(alignment: AlignmentDirectional.centerStart, child: child);
}

class _Digits extends StatelessWidget {
  const _Digits({required this.code});

  final String code;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final half = code.length ~/ 2;
    final style = TextStyle(
      fontSize: 38,
      fontWeight: FontWeight.w600,
      letterSpacing: 4,
      color: t.textPrimary,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    return Semantics(
      label: '确认数字 ${code.split('').join(' ')}',
      excludeSemantics: true,
      child: Container(
        key: const ValueKey('pairing-code'),
        padding: const EdgeInsets.symmetric(vertical: 18),
        decoration: BoxDecoration(
          color: t.surfaceSubtleBg,
          borderRadius: BorderRadius.circular(t.cardRadius),
        ),
        child: FittedBox(
          fit: BoxFit.scaleDown,
          child: Row(
            children: [
              Text(code.substring(0, half), style: style),
              const SizedBox(width: 18),
              Text(code.substring(half), style: style),
            ],
          ),
        ),
      ),
    );
  }
}

/// 真的数得出来才画进度，否则只说明还在进行。
class _CopyProgress extends StatelessWidget {
  const _CopyProgress({required this.progress});

  final Progress? progress;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final progress = this.progress;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        ClipRRect(
          borderRadius: BorderRadius.circular(2),
          child: LinearProgressIndicator(
            minHeight: 4,
            value: progress == null ? null : progress.done / progress.total,
            color: t.accent,
            backgroundColor: t.accentSoft,
          ),
        ),
        if (progress != null) ...[
          const SizedBox(height: 6),
          Text(
            '${countWords(progress.done)} / ${countWords(progress.total)}',
            style: t
                .textStyle(SynapTextRole.caption)
                .copyWith(fontFeatures: const [FontFeature.tabularFigures()]),
          ),
        ],
      ],
    );
  }
}

/// 倒计时只在需要赶时间的两步里走。
class _Expiry extends StatefulWidget {
  const _Expiry({required this.at, required this.onExpired});

  final DateTime? at;
  final Future<void> Function() onExpired;

  @override
  State<_Expiry> createState() => _ExpiryState();
}

class _ExpiryState extends State<_Expiry> {
  late final Timer _timer = Timer.periodic(const Duration(seconds: 1), _tick);
  bool _told = false;

  @override
  void initState() {
    super.initState();
    _timer;
  }

  void _tick(Timer _) {
    if (_left() == Duration.zero && !_told) {
      _told = true;
      unawaited(widget.onExpired());
    }
    setState(() {});
  }

  Duration _left() {
    final left = widget.at?.difference(DateTime.now()) ?? Duration.zero;
    return left.isNegative ? Duration.zero : left;
  }

  @override
  void dispose() {
    _timer.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (widget.at == null) return const SizedBox.shrink();
    final t = SynapTokens.of(context);
    final seconds = _left().inSeconds;
    return Row(
      children: [
        Icon(Icons.schedule_rounded, size: 14, color: t.textMuted),
        const SizedBox(width: 6),
        Text(
          seconds == 0
              ? '已经过期'
              : '还有 ${seconds ~/ 60}:${'${seconds % 60}'.padLeft(2, '0')}',
          style: t
              .textStyle(SynapTextRole.caption)
              .copyWith(fontFeatures: const [FontFeature.tabularFigures()]),
        ),
      ],
    );
  }
}
