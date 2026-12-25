part of 'live_terminal.dart';

enum _Command {
  createRecord('/new', '按类型新建', null),
  ask('/ask', '提问', 'answer'),
  create('/create', '创建工具或视图', 'create'),
  migrate('/migrate', '批量整理或迁移', 'migrate'),
  ingest('/ingest', '记入已有类型', 'ingest'),
  ai('/ai', '交给 AI 判断用途', null);

  const _Command(this.token, this.label, this.hint);
  final String token, label;
  final String? hint;

  static _Command? parse(String text) {
    if (!text.startsWith('/')) return null;
    final token = text.split(RegExp(r'\s+')).first;
    return values.where((c) => c.token == token).firstOrNull;
  }
}

/// Shared by terminal input and draft revisions. Leave composing keys to the
/// input method, including the Enter that accepts a Chinese candidate.
class _SubmitField extends StatelessWidget {
  const _SubmitField({
    required this.input,
    required this.hint,
    required this.onSubmit,
    this.focus,
    this.enabled = true,
    this.onMenuKey,
  });

  final TextEditingController input;
  final FocusNode? focus;
  final String hint;
  final VoidCallback onSubmit;
  final bool enabled;
  final bool Function(LogicalKeyboardKey)? onMenuKey;

  KeyEventResult keyEvent(FocusNode _, KeyEvent event) {
    if (!enabled || event is KeyUpEvent) return KeyEventResult.ignored;
    if (input.value.composing.isValid) {
      return KeyEventResult.skipRemainingHandlers;
    }
    final key = event.logicalKey;
    final modifiers = HardwareKeyboard.instance;
    if (modifiers.isControlPressed ||
        modifiers.isAltPressed ||
        modifiers.isMetaPressed) {
      return KeyEventResult.ignored;
    }
    final enter =
        key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter;
    if (enter && event is KeyRepeatEvent) return KeyEventResult.handled;
    if (enter && modifiers.isShiftPressed) {
      final value = input.value;
      final selection = value.selection;
      final start = selection.isValid ? selection.start : value.text.length;
      final end = selection.isValid ? selection.end : start;
      input.value = TextEditingValue(
        text: value.text.replaceRange(start, end, '\n'),
        selection: TextSelection.collapsed(offset: start + 1),
      );
      return KeyEventResult.handled;
    }
    if (onMenuKey?.call(key) == true) return KeyEventResult.handled;
    if (!enter) return KeyEventResult.ignored;
    onSubmit();
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) => Focus(
    canRequestFocus: false,
    onKeyEvent: keyEvent,
    child: SynapTextField(
      controller: input,
      focusNode: focus,
      enabled: enabled,
      minLines: 1,
      maxLines: 6,
      bare: true,
      hintText: hint,
      textInputAction: TextInputAction.send,
      onEditingComplete: () {},
      onSubmitted: (_) {
        if (!input.value.composing.isValid) onSubmit();
      },
    ),
  );
}

class _TerminalComposer extends StatefulWidget {
  const _TerminalComposer({
    required this.focus,
    required this.reply,
    required this.configured,
    required this.supported,
    required this.hint,
    required this.input,
    required this.writing,
    required this.scope,
    required this.onChanged,
    required this.onSubmit,
    required this.onMoreCreate,
    required this.onSettings,
    required this.onHistory,
    required this.onCancelReply,
    this.destination,
    this.unfinished,
    this.onExpand,
  });
  final FocusNode focus;
  final LiveAiEntry? reply;
  final bool configured, supported;
  final String hint;

  /// 输入框里的文字。它跟着写作走，展开、换页和重建都不经过这里抄来抄去。
  final MarkdownController input;
  final Writing? writing;
  final int scope;
  final VoidCallback onChanged;
  final Future<bool> Function(_Command?, String) onSubmit;
  final Future<String?> Function() onMoreCreate;
  final VoidCallback onSettings, onCancelReply;
  final VoidCallback? onHistory;
  final Widget? destination, unfinished;
  final VoidCallback? onExpand;

  @override
  State<_TerminalComposer> createState() => _TerminalComposerState();
}

class _TerminalComposerState extends State<_TerminalComposer> {
  MarkdownController get input => widget.input;
  final portal = OverlayPortalController();
  final link = LayerLink();
  int highlighted = 0;
  String? dismissed, acceptedPrefix, error;
  bool sending = false;

  List<_Command> get matches {
    final text = input.text;
    if (!text.startsWith('/') ||
        text.contains(RegExp(r'[\r\n]')) ||
        input.value.composing.isValid ||
        dismissed == text ||
        acceptedPrefix != null ||
        !widget.focus.hasFocus) {
      return const [];
    }
    // An argument must never turn an abbreviated prefix into an AI request.
    if (text.contains(RegExp(r'\s'))) return const [];
    return _Command.values
        .where(
          (c) =>
              (widget.configured || c == _Command.createRecord) &&
              c.token.startsWith(text),
        )
        .toList();
  }

  @override
  void initState() {
    super.initState();
    input.addListener(syncMenu);
    widget.focus.addListener(syncMenu);
  }

  @override
  void didUpdateWidget(_TerminalComposer old) {
    super.didUpdateWidget(old);
    if (old.focus != widget.focus) {
      old.focus.removeListener(syncMenu);
      widget.focus.addListener(syncMenu);
    }
    if (!identical(old.input, widget.input)) {
      old.input.removeListener(syncMenu);
      widget.input.addListener(syncMenu);
    }
    if (old.scope != widget.scope) {
      acceptedPrefix = null;
      dismissed = null;
      error = null;
    }
  }

  void syncMenu() {
    widget.onChanged();
    if (acceptedPrefix case final prefix?) {
      if (!input.text.startsWith(prefix)) acceptedPrefix = null;
    }
    final options = matches;
    highlighted = 0;
    if (options.isEmpty) {
      if (portal.isShowing) portal.hide();
    } else if (!portal.isShowing) {
      portal.show();
    }
    if (dismissed != input.text) dismissed = null;
  }

  @override
  void dispose() {
    widget.focus.removeListener(syncMenu);
    input.removeListener(syncMenu);
    super.dispose();
  }

  void pick(_Command command) {
    if (portal.isShowing) portal.hide();
    if (command == _Command.createRecord) {
      dismissed = input.text;
      submit(command: command);
      return;
    }
    final prefix = '${command.token} ';
    acceptedPrefix = prefix;
    input.value = TextEditingValue(
      text: prefix,
      selection: TextSelection.collapsed(offset: prefix.length),
    );
    widget.focus.requestFocus();
  }

  bool menuKey(LogicalKeyboardKey key) {
    final options = matches;
    if (options.isEmpty || !portal.isShowing) return false;
    if (key == LogicalKeyboardKey.escape) {
      dismissed = input.text;
      portal.hide();
      return true;
    }
    if (key == LogicalKeyboardKey.arrowDown ||
        key == LogicalKeyboardKey.arrowUp) {
      final delta = key == LogicalKeyboardKey.arrowDown ? 1 : -1;
      setState(() => highlighted = (highlighted + delta) % options.length);
      return true;
    }
    if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      pick(options[highlighted]);
      return true;
    }
    return false;
  }

  void handToAi() {
    const prefix = '/ai ';
    acceptedPrefix = prefix;
    setText(prefix + input.text);
  }

  void cancelCommand(_Command mode) {
    setText(
      input.text.substring(mode.token.length).replaceFirst(RegExp(r'^\s'), ''),
    );
  }

  void setText(String text) {
    setState(() => error = null);
    input.value = TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: text.length),
    );
    widget.focus.requestFocus();
  }

  void sendOrChoose() {
    if (portal.isShowing && matches.isNotEmpty) {
      pick(matches[highlighted]);
    } else {
      submit();
    }
  }

  Future<void> submit({_Command? command, String? prefill}) async {
    if (sending || input.value.composing.isValid) return;
    final original = input.text;
    final scope = widget.scope;
    final mode = command ?? _Command.parse(original);
    final body = command != null
        ? prefill ?? ''
        : mode == null
        ? original
        : original.substring(mode.token.length).trim();
    if (body.trim().isEmpty && mode != _Command.createRecord) {
      if (mode != null) pick(mode);
      return;
    }
    if (portal.isShowing) portal.hide();
    setState(() {
      sending = true;
      error = null;
    });
    widget.focus.requestFocus();
    try {
      await widget.onSubmit(mode, body);
    } catch (e) {
      if (mounted && widget.scope == scope) {
        setState(() => error = '提交失败 · $e');
      }
    } finally {
      if (mounted) setState(() => sending = false);
    }
  }

  Future<void> moreCreate() async {
    if (sending || input.value.composing.isValid) return;
    final scope = widget.scope;
    if (portal.isShowing) portal.hide();
    setState(() {
      sending = true;
      error = null;
    });
    try {
      await widget.onMoreCreate();
    } catch (e) {
      if (mounted && widget.scope == scope) {
        setState(() => error = '提交失败 · $e');
      }
    } finally {
      if (mounted) setState(() => sending = false);
    }
  }

  Widget commandMenu(double width) {
    final t = SynapTokens.of(context);
    return Positioned(
      width: width,
      child: CompositedTransformFollower(
        link: link,
        showWhenUnlinked: false,
        targetAnchor: Alignment.topLeft,
        followerAnchor: Alignment.bottomLeft,
        offset: Offset(0, -t.gap(SynapGap.xs)),
        child: TextFieldTapRegion(
          child: ValueListenableBuilder<TextEditingValue>(
            valueListenable: input,
            builder: (context, _, _) {
              final options = matches;
              if (options.isEmpty) return const SizedBox.shrink();
              return SynapSurface(
                padding: EdgeInsets.all(t.gap(SynapGap.xs)),
                child: ConstrainedBox(
                  constraints: BoxConstraints(
                    maxHeight: MediaQuery.sizeOf(context).height * .45,
                  ),
                  child: SingleChildScrollView(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        for (final (i, c) in options.indexed)
                          SynapSurface(
                            embedded: true,
                            selected: i == highlighted,
                            padding: EdgeInsets.all(t.gap(SynapGap.sm)),
                            onTap: () => pick(c),
                            child: Row(
                              children: [
                                SizedBox(
                                  width: 85,
                                  child: Text(
                                    c.token,
                                    style: t.textStyle(SynapTextRole.code),
                                  ),
                                ),
                                Expanded(
                                  child: Text(
                                    c.label,
                                    style: t.textStyle(SynapTextRole.body),
                                  ),
                                ),
                                if (i == highlighted)
                                  Icon(
                                    Icons.keyboard_return,
                                    size: 15,
                                    color: t.accent,
                                  ),
                              ],
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
              );
            },
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final reply = widget.reply;
    return LayoutBuilder(
      builder: (_, bounds) => OverlayPortal(
        controller: portal,
        overlayChildBuilder: (_) => commandMenu(bounds.maxWidth),
        child: CompositedTransformTarget(
          link: link,
          child: ListenableBuilder(
            listenable: widget.focus,
            // 焦点由整块输入区表示，里面的文字框不再画第二层边框。
            builder: (_, child) => AnimatedContainer(
              duration: const Duration(milliseconds: 120),
              // 左边让出边框和文字框内边距后，文字落在正文的左边线上。
              padding: const EdgeInsets.fromLTRB(
                SynapLayout.inset - 11,
                4,
                4,
                4,
              ),
              decoration: BoxDecoration(
                color: t.surfaceBg,
                borderRadius: BorderRadius.circular(t.cardRadius),
                border: Border.all(
                  color: widget.focus.hasFocus
                      ? t.accent.withValues(alpha: 0.7)
                      : t.border,
                  width: t.borderWidth,
                ),
                boxShadow: [
                  BoxShadow(
                    color: Colors.black.withValues(
                      alpha: t.isDark ? 0.28 : 0.06,
                    ),
                    blurRadius: 14,
                    offset: const Offset(0, 3),
                  ),
                ],
              ),
              child: child,
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (reply != null)
                  Padding(
                    padding: const EdgeInsets.only(left: 10),
                    child: Row(
                      children: [
                        Icon(Icons.reply, size: 15, color: t.accent),
                        const SizedBox(width: 6),
                        Expanded(
                          child: Text(
                            reply.text,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: t.textStyle(SynapTextRole.caption),
                          ),
                        ),
                        SynapIconButton(
                          icon: Icons.close,
                          size: 16,
                          tooltip: '结束追问',
                          onPressed: widget.onCancelReply,
                        ),
                      ],
                    ),
                  ),
                if (error != null)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(10, 4, 10, 0),
                    child: Text(
                      error!,
                      style: t
                          .textStyle(SynapTextRole.caption)
                          .copyWith(color: t.danger),
                    ),
                  ),
                if (widget.writing case final writing?)
                  WritingTrouble(writing: writing),
                // 输入框不随命令、草稿状态或窗口宽度重建，保留组词和撤销记录。
                MarkdownUndo(
                  controller: input,
                  child: _SubmitField(
                    input: input,
                    focus: widget.focus,
                    hint: reply != null ? '继续追问…' : widget.hint,
                    onSubmit: sendOrChoose,
                    onMenuKey: menuKey,
                  ),
                ),
                ValueListenableBuilder<TextEditingValue>(
                  valueListenable: input,
                  builder: (_, value, _) {
                    final mode = _Command.parse(value.text);
                    final plain = mode == null && reply == null;
                    final canSubmit =
                        value.text.trim().isNotEmpty &&
                        !value.composing.isValid &&
                        !sending;
                    final compact =
                        bounds.maxWidth < 540 ||
                        MediaQuery.textScalerOf(context).scale(14) > 18;
                    final label = mode == _Command.createRecord
                        ? '新建'
                        : plain
                        ? '记下'
                        : '发送';
                    final details = Row(
                      children: [
                        if (widget.destination case final destination?)
                          Flexible(child: destination),
                        Expanded(
                          child: widget.writing == null
                              ? const SizedBox.shrink()
                              : WritingStatus(writing: widget.writing!),
                        ),
                        ?widget.unfinished,
                      ],
                    );
                    final controls = Row(
                      children: [
                        SynapIconButton(
                          tooltip: '更多创建',
                          icon: Icons.add_rounded,
                          size: 19,
                          onPressed: sending ? null : moreCreate,
                        ),
                        const SizedBox(width: 2),
                        if (mode != null || reply != null)
                          SynapBadge(
                            label: mode?.token ?? '追问中',
                            tone: SynapTone.accent,
                          ),
                        if (plain && !compact)
                          Expanded(child: details)
                        else
                          const Spacer(),
                        if (widget.onHistory != null && (!compact || plain))
                          SynapIconButton(
                            icon: Icons.history_rounded,
                            tooltip: 'AI 对话记录',
                            onPressed: widget.onHistory,
                          ),
                        if (!widget.configured &&
                            widget.supported &&
                            (plain || !compact))
                          SynapIconButton(
                            icon: Icons.tune_rounded,
                            tooltip: '设置 AI',
                            onPressed: widget.onSettings,
                          ),
                        if (plain && widget.onExpand != null)
                          SynapIconButton(
                            icon: Icons.open_in_full_rounded,
                            size: 15,
                            tooltip: '展开写作',
                            onPressed: sending ? null : widget.onExpand,
                          ),
                        if (plain && widget.configured)
                          SynapButton(
                            label: '交给 AI',
                            kind: SynapButtonKind.ghost,
                            compact: true,
                            onPressed: sending || value.composing.isValid
                                ? null
                                : handToAi,
                          ),
                        if (mode != null)
                          SynapIconButton(
                            tooltip: '取消命令',
                            icon: Icons.close_rounded,
                            size: 17,
                            onPressed: sending
                                ? null
                                : () => cancelCommand(mode),
                          ),
                        const SizedBox(width: 6),
                        Tooltip(
                          message: plain ? '回车记下，Shift + 回车换行' : label,
                          child: FilledButton(
                            style: FilledButton.styleFrom(
                              minimumSize: const Size(60, 32),
                              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                              backgroundColor: t.accent,
                              foregroundColor: t.onAccent,
                              disabledBackgroundColor: t.surfaceSubtleBg,
                              disabledForegroundColor: t.textMuted,
                            ),
                            onPressed: canSubmit ? sendOrChoose : null,
                            child: Text(sending ? '提交中' : label),
                          ),
                        ),
                      ],
                    );
                    if (!plain || !compact) return controls;
                    return Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [details, controls],
                    );
                  },
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
