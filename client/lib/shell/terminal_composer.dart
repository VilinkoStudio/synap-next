part of 'live_terminal.dart';

enum _Command {
  createRecord('/new', '按类型新建', null),
  ask('/ask', '提问', 'answer'),
  create('/create', '创建工具或视图', 'create'),
  migrate('/migrate', '批量整理或迁移', 'migrate'),
  ingest('/ingest', '记入已有类型', 'ingest');

  const _Command(this.token, this.label, this.hint);
  final String token, label;
  final String? hint;

  static _Command? parse(String text) {
    final token = text.trimLeft().split(RegExp(r'\s+')).first;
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
      maxLines: 4,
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
    required this.onSubmit,
    required this.onSettings,
    required this.onHistory,
    required this.onCancelReply,
  });
  final FocusNode focus;
  final LiveAiEntry? reply;
  final bool configured;
  final Future<bool> Function(_Command?, String) onSubmit;
  final VoidCallback onSettings, onCancelReply;
  final VoidCallback? onHistory;

  @override
  State<_TerminalComposer> createState() => _TerminalComposerState();
}

class _TerminalComposerState extends State<_TerminalComposer> {
  final input = TextEditingController();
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
    final token = text.split(RegExp(r'\s+')).first;
    return _Command.values.where((c) => c.token.startsWith(token)).toList();
  }

  @override
  void initState() {
    super.initState();
    input.addListener(syncMenu);
    widget.focus.addListener(syncMenu);
  }

  void syncMenu() {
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
    input.dispose();
    super.dispose();
  }

  void pick(_Command command) {
    portal.hide();
    final typed = input.text.trimLeft();
    final token = typed.split(RegExp(r'\s+')).first;
    final argument = typed.substring(token.length).trim();
    if (command == _Command.createRecord || argument.isNotEmpty) {
      dismissed = input.text;
      submit(command: command, prefill: argument);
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
    final trimmed = original.trim();
    final mode = command ?? _Command.parse(trimmed);
    final body = command != null
        ? prefill ?? ''
        : trimmed.substring(mode?.token.length ?? 0).trim();
    if (body.isEmpty && mode != _Command.createRecord) {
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
      final accepted = await widget.onSubmit(mode, body);
      if (mounted && accepted && input.text == original) input.clear();
    } catch (e) {
      if (mounted) setState(() => error = '提交失败 · $e');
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
          child: SynapSurface(
            padding: EdgeInsets.all(t.gap(SynapGap.xs)),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (reply != null)
                  Row(
                    children: [
                      Icon(Icons.reply, size: 15, color: t.accent),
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
                        tooltip: '结束追问',
                        onPressed: widget.onCancelReply,
                      ),
                    ],
                  ),
                if (error != null)
                  Text(
                    error!,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(color: t.danger),
                  ),
                Row(
                  children: [
                    SynapIconButton(
                      icon: Icons.add,
                      tooltip: '按类型新建',
                      onPressed: sending
                          ? null
                          : () => submit(
                              command: _Command.createRecord,
                              prefill: input.text.trim(),
                            ),
                    ),
                    Padding(
                      padding: EdgeInsets.symmetric(
                        horizontal: t.gap(SynapGap.xs),
                      ),
                      child: ValueListenableBuilder<TextEditingValue>(
                        valueListenable: input,
                        builder: (_, value, _) {
                          final mode = _Command.parse(value.text);
                          return SynapBadge(
                            label:
                                mode?.token ?? (reply == null ? '自动' : '追问中'),
                            tone: mode != null || reply != null
                                ? SynapTone.accent
                                : SynapTone.neutral,
                          );
                        },
                      ),
                    ),
                    Expanded(
                      child: _SubmitField(
                        input: input,
                        focus: widget.focus,
                        hint: reply == null ? '记一笔，或问点什么…' : '继续追问…',
                        onSubmit: sendOrChoose,
                        onMenuKey: menuKey,
                      ),
                    ),
                    SynapIconButton(
                      icon: Icons.history,
                      tooltip: '输入记录',
                      onPressed: widget.onHistory,
                    ),
                    if (!widget.configured)
                      SynapIconButton(
                        icon: Icons.tune,
                        tooltip: '设置整理助手',
                        onPressed: widget.onSettings,
                      ),
                    ValueListenableBuilder<TextEditingValue>(
                      valueListenable: input,
                      builder: (_, value, _) {
                        final enabled =
                            value.text.trim().isNotEmpty &&
                            !value.composing.isValid &&
                            !sending;
                        return SynapIconButton(
                          icon: Icons.arrow_upward,
                          tooltip: '发送',
                          active: enabled,
                          onPressed: enabled ? sendOrChoose : null,
                        );
                      },
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
