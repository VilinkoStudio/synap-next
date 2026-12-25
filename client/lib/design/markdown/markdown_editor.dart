import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';

import '../synap_kit.dart';
import '../synap_tokens.dart';
import 'markdown_controller.dart';
import 'markdown_edits.dart';
import 'markdown_syntax.dart';

/// 写 Markdown 的地方：排版跟着文字走，光标到哪儿，哪儿的标记才露出来。
///
/// 自始至终是一个输入框里的一份原文，所以跨段选择、输入法、系统的复制粘贴
/// 都是原生的，切到源码再切回来光标也不动。文字、撤销和它要存到哪里都不归
/// 这里管：控制器由写作的所有者给，这里拆掉重建不丢任何东西。
class SynapMarkdownEditor extends StatefulWidget {
  const SynapMarkdownEditor({
    super.key,
    required this.controller,
    this.focusNode,
    this.expand = false,
    this.minHeight = 160,
    this.autofocus = false,
    this.hintText,
    this.onSubmit,
    this.onCancel,
  });

  final MarkdownController controller;
  final FocusNode? focusNode;

  /// 占满给它的高度并自己滚动；否则随内容长高，由外面滚动。
  final bool expand;
  final double minHeight;
  final bool autofocus;
  final String? hintText;
  final VoidCallback? onSubmit, onCancel;

  @override
  State<SynapMarkdownEditor> createState() => _SynapMarkdownEditorState();
}

class _SynapMarkdownEditorState extends State<SynapMarkdownEditor> {
  late final FocusNode _ownFocus = FocusNode();
  FocusNode get _focus => widget.focusNode ?? _ownFocus;
  final _scroll = ScrollController();
  final _field = GlobalKey();
  bool _source = false;

  /// 按在任务方框上的那一下：勾选以后光标回到原处。
  ({TextEditingValue before, int offset, bool focused})? _box;

  MarkdownController get _text => widget.controller;

  @override
  void dispose() {
    _ownFocus.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _edit(TextEditingValue Function(TextEditingValue) change) {
    _text.edit(change);
    _focus.requestFocus();
  }

  void _toggleSource() {
    setState(() => _source = !_source);
    _focus.requestFocus();
  }

  RenderEditable? _editable() {
    RenderEditable? found;
    void visit(RenderObject object) {
      if (found != null) return;
      if (object is RenderEditable) {
        found = object;
      } else {
        object.visitChildren(visit);
      }
    }

    final root = _field.currentContext?.findRenderObject();
    if (root != null) visit(root);
    return found;
  }

  void _press(PointerDownEvent event) {
    _box = null;
    final editable = _editable();
    if (_source || editable == null) return;
    final outline = _text.outline;
    final index = outline.lineAt(
      editable.getPositionForPoint(event.position).offset,
    );
    if (!_text.showsBox(index, active: _focus.hasFocus)) return;
    final glyph = outline.starts[index] + outline.lines[index].box - 1;
    final hit = editable
        .getBoxesForSelection(
          TextSelection(baseOffset: glyph, extentOffset: glyph + 1),
        )
        .any(
          (box) => box
              .toRect()
              .inflate(5)
              .contains(editable.globalToLocal(event.position)),
        );
    if (hit) {
      _box = (before: _text.value, offset: glyph, focused: _focus.hasFocus);
    }
  }

  void _tapped() {
    final box = _box;
    _box = null;
    if (box == null || box.before.text != _text.text) return;
    _text.value = box.before;
    _text.edit((value) => toggleTaskAt(value, box.offset));
    if (!box.focused) _focus.unfocus();
  }

  KeyEventResult _key(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    // 组词时所有按键都归输入法，包括确认候选词的回车。
    if (_text.value.composing.isValid && !_text.value.composing.isCollapsed) {
      return KeyEventResult.skipRemainingHandlers;
    }
    final keys = HardwareKeyboard.instance;
    final key = event.logicalKey;
    final command = keys.isControlPressed || keys.isMetaPressed;
    if (key == LogicalKeyboardKey.escape && widget.onCancel != null) {
      widget.onCancel!();
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.tab && !command && !keys.isAltPressed) {
      final next = tabbed(_text.value, back: keys.isShiftPressed);
      if (next == null) return KeyEventResult.ignored;
      _text.edit((_) => next);
      return KeyEventResult.handled;
    }
    if (!command || keys.isAltPressed) return KeyEventResult.ignored;
    if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      if (event is KeyDownEvent) widget.onSubmit?.call();
      return KeyEventResult.handled;
    }
    if (keys.isShiftPressed) return KeyEventResult.ignored;
    if (key == LogicalKeyboardKey.slash) {
      _toggleSource();
      return KeyEventResult.handled;
    }
    final change = switch (key) {
      LogicalKeyboardKey.keyB => _mark(MarkdownMarkKind.strong),
      LogicalKeyboardKey.keyI => _mark(MarkdownMarkKind.emphasis),
      LogicalKeyboardKey.keyE => _mark(MarkdownMarkKind.code),
      LogicalKeyboardKey.keyK => insertLink,
      LogicalKeyboardKey.digit1 => _heading(1),
      LogicalKeyboardKey.digit2 => _heading(2),
      LogicalKeyboardKey.digit3 => _heading(3),
      _ => null,
    };
    if (change == null) return KeyEventResult.ignored;
    _edit(change);
    return KeyEventResult.handled;
  }

  Widget _menu(BuildContext context, EditableTextState field) {
    final buttons = field.contextMenuButtonItems;
    if (!_text.selection.isCollapsed) {
      ContextMenuButtonItem item(
        String label,
        TextEditingValue Function(TextEditingValue) change,
      ) => ContextMenuButtonItem(
        label: label,
        onPressed: () {
          field.hideToolbar();
          _edit(change);
        },
      );
      buttons.addAll([
        item('加粗', _mark(MarkdownMarkKind.strong)),
        item('斜体', _mark(MarkdownMarkKind.emphasis)),
        item('链接', insertLink),
      ]);
    }
    return AdaptiveTextSelectionToolbar.buttonItems(
      anchors: field.contextMenuAnchors,
      buttonItems: buttons,
    );
  }

  /// 两侧留给引用竖条和代码底色的位置。
  static const _gutter = 14.0;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final base = _source
        ? t.textStyle(SynapTextRole.code).copyWith(fontSize: 14, height: 1.7)
        : t
              .textStyle(SynapTextRole.body)
              .copyWith(fontSize: 15.5, height: 1.75);
    final field = Listener(
      key: _field,
      onPointerDown: _press,
      child: TextField(
        controller: _text,
        focusNode: _focus,
        scrollController: _scroll,
        autofocus: widget.autofocus,
        expands: widget.expand,
        maxLines: null,
        minLines: widget.expand
            ? null
            : math.max(1, widget.minHeight ~/ (15.5 * 1.75)),
        keyboardType: TextInputType.multiline,
        textInputAction: TextInputAction.newline,
        textAlignVertical: TextAlignVertical.top,
        inputFormatters: const [MarkdownTyping()],
        style: base,
        // 默认会按正文字号把每一行压成一样高，标题就叠到一起了。
        strutStyle: StrutStyle.disabled,
        cursorColor: t.accent,
        contextMenuBuilder: _menu,
        onTap: _tapped,
        decoration: InputDecoration(
          border: InputBorder.none,
          enabledBorder: InputBorder.none,
          focusedBorder: InputBorder.none,
          filled: false,
          isDense: true,
          contentPadding: const EdgeInsets.fromLTRB(_gutter, 6, _gutter, 12),
          hintText: widget.hintText,
          hintStyle: base.copyWith(color: t.textMuted),
        ),
      ),
    );
    final writing = Material(
      type: MaterialType.transparency,
      child: LayoutBuilder(
        builder: (context, bounds) => ListenableBuilder(
          listenable: _focus,
          builder: (context, child) => MarkdownSurface(
            tokens: t,
            width: bounds.maxWidth - _gutter * 2,
            active: _focus.hasFocus,
            source: _source,
            child: CustomPaint(
              painter: _source
                  ? null
                  : _Backdrop(
                      text: _text,
                      editable: _editable,
                      tokens: t,
                      clipped: widget.expand,
                      repaint: Listenable.merge([_text, _scroll]),
                    ),
              child: child,
            ),
          ),
          child: field,
        ),
      ),
    );
    return MarkdownUndo(
      controller: _text,
      child: Focus(
        canRequestFocus: false,
        skipTraversal: true,
        onKeyEvent: _key,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: widget.expand ? MainAxisSize.max : MainAxisSize.min,
          children: [
            if (widget.expand) Expanded(child: writing) else writing,
            TextFieldTapRegion(
              child: _Tools(
                controller: _text,
                source: _source,
                onSource: _toggleSource,
                onEdit: _edit,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

TextEditingValue Function(TextEditingValue) _mark(MarkdownMarkKind kind) =>
    (value) => toggleMark(value, kind);
TextEditingValue Function(TextEditingValue) _heading(int level) =>
    (value) => toggleHeading(value, level);
TextEditingValue Function(TextEditingValue) _items(MarkdownItem item) =>
    (value) => toggleItems(value, item);

/// 撤销交给文档自己的记录。底部短输入和写作区包的是同一个控制器，
/// 展开前打的字，展开以后照样退得回去。
class MarkdownUndo extends StatelessWidget {
  const MarkdownUndo({
    super.key,
    required this.controller,
    required this.child,
  });
  final MarkdownController controller;
  final Widget child;

  @override
  Widget build(BuildContext context) => Actions(
    actions: {
      UndoTextIntent: CallbackAction<UndoTextIntent>(
        onInvoke: (_) => controller.undo(),
      ),
      RedoTextIntent: CallbackAction<RedoTextIntent>(
        onInvoke: (_) => controller.redo(),
      ),
    },
    child: child,
  );
}

/// 一行工具。平时只有两个字，选中文字或点开以后才列出格式；
/// 高度始终不变，不会在拖选时把正文顶得跳一下。
class _Tools extends StatefulWidget {
  const _Tools({
    required this.controller,
    required this.source,
    required this.onSource,
    required this.onEdit,
  });
  final MarkdownController controller;
  final bool source;
  final VoidCallback onSource;
  final void Function(TextEditingValue Function(TextEditingValue)) onEdit;

  @override
  State<_Tools> createState() => _ToolsState();
}

class _ToolsState extends State<_Tools> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SizedBox(
      height: 44,
      child: Row(
        children: [
          SynapIconButton(
            icon: Icons.text_format_rounded,
            tooltip: _open ? '收起格式' : '格式',
            onPressed: () => setState(() => _open = !_open),
          ),
          Expanded(
            child: ListenableBuilder(
              listenable: widget.controller,
              builder: (context, _) {
                final selection = widget.controller.selection;
                if (!_open && (!selection.isValid || selection.isCollapsed)) {
                  return const SizedBox.shrink();
                }
                final marks = widget.controller.marksAtCaret;
                final line = widget.controller.lineAtCaret;
                Widget tool(
                  IconData icon,
                  String label,
                  TextEditingValue Function(TextEditingValue) change, {
                  bool on = false,
                }) => IconButton(
                  icon: Icon(icon, size: 18),
                  tooltip: label,
                  isSelected: on,
                  color: on ? t.accent : t.textSecondary,
                  visualDensity: VisualDensity.compact,
                  onPressed: () => widget.onEdit(change),
                );
                return SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: Row(
                    children: [
                      for (final (kind, icon, label) in const [
                        (MarkdownMarkKind.strong, Icons.format_bold, '加粗'),
                        (MarkdownMarkKind.emphasis, Icons.format_italic, '斜体'),
                        (MarkdownMarkKind.strike, Icons.strikethrough_s, '删除线'),
                        (MarkdownMarkKind.code, Icons.code, '行内代码'),
                      ])
                        tool(
                          icon,
                          label,
                          _mark(kind),
                          on: marks.contains(kind),
                        ),
                      tool(
                        Icons.link,
                        '链接',
                        insertLink,
                        on: marks.contains(MarkdownMarkKind.link),
                      ),
                      for (final level in const [1, 2])
                        tool(
                          level == 1 ? Icons.title : Icons.text_fields,
                          level == 1 ? '大标题' : '小标题',
                          _heading(level),
                          on:
                              line?.kind == MarkdownLineKind.heading &&
                              line?.level == level,
                        ),
                      tool(
                        Icons.format_list_bulleted,
                        '列表',
                        _items(MarkdownItem.bullet),
                        on: line?.kind == MarkdownLineKind.bullet,
                      ),
                      tool(
                        Icons.format_list_numbered,
                        '编号列表',
                        _items(MarkdownItem.ordered),
                        on: line?.kind == MarkdownLineKind.ordered,
                      ),
                      tool(
                        Icons.checklist,
                        '待办项',
                        _items(MarkdownItem.task),
                        on: line?.kind == MarkdownLineKind.task,
                      ),
                      tool(
                        Icons.format_quote,
                        '引用',
                        toggleQuote,
                        on: (line?.quoteDepth ?? 0) > 0,
                      ),
                      tool(
                        Icons.data_object,
                        '代码块',
                        toggleCodeBlock,
                        on: line?.kind.isCode ?? false,
                      ),
                      tool(Icons.table_chart_outlined, '表格', insertTable),
                    ],
                  ),
                );
              },
            ),
          ),
          SynapButton(
            label: widget.source ? '排版' : '源码',
            icon: widget.source ? Icons.notes_rounded : Icons.code_rounded,
            kind: SynapButtonKind.ghost,
            compact: true,
            onPressed: widget.onSource,
          ),
        ],
      ),
    );
  }
}

/// 垫在文字下面的装饰：引用竖条、代码底色、分隔线和表头线。
/// 位置从排好的文字里量出来，原文里不多一个字符。
class _Backdrop extends CustomPainter {
  _Backdrop({
    required this.text,
    required this.editable,
    required this.tokens,
    required this.clipped,
    required super.repaint,
  });

  final MarkdownController text;
  final RenderEditable? Function() editable;
  final SynapTokens tokens;

  /// 自己滚动的只画看得见的那几行；随内容长高的由外面裁剪。
  final bool clipped;

  @override
  void paint(Canvas canvas, Size size) {
    final target = editable();
    if (target == null || !target.attached || !target.hasSize) return;
    final outline = text.outline;
    if (outline.source.isEmpty) return;
    final origin = target.localToGlobal(Offset.zero);
    var first = 0, last = outline.lines.length - 1;
    if (clipped) {
      canvas.clipRect(Offset.zero & size);
      first = outline.lineAt(target.getPositionForPoint(origin).offset);
      last = outline.lineAt(
        target
            .getPositionForPoint(
              origin + Offset(target.size.width, target.size.height),
            )
            .offset,
      );
    }
    final box = _boxOf(target);
    final shift = box == null
        ? Offset.zero
        : target.localToGlobal(Offset.zero, ancestor: box);

    Rect? span(int from, int to) {
      final end = outline.starts[to] + outline.lines[to].text.length;
      final boxes = target.getBoxesForSelection(
        TextSelection(
          baseOffset: outline.starts[from],
          extentOffset: math.min(
            math.max(end, outline.starts[from] + 1),
            outline.source.length,
          ),
        ),
      );
      if (boxes.isEmpty) return null;
      var top = double.infinity, bottom = double.negativeInfinity;
      for (final b in boxes) {
        top = math.min(top, b.top);
        bottom = math.max(bottom, b.bottom);
      }
      return Rect.fromLTRB(0, top, target.size.width, bottom).shift(shift);
    }

    void run(
      bool Function(MarkdownLine) test,
      void Function(Rect area, MarkdownLine line) draw,
    ) {
      for (var i = first; i <= last; i++) {
        if (!test(outline.lines[i])) continue;
        final from = i;
        while (i < last && test(outline.lines[i + 1])) {
          i++;
        }
        final area = span(from, i);
        if (area != null) draw(area, outline.lines[from]);
      }
    }

    final fill = Paint()..color = tokens.surfaceSubtleBg;
    final stroke = Paint()
      ..color = tokens.border
      ..strokeWidth = 1;
    // 围栏逐块画：两个代码块挨着时底色不能连成一片。
    for (var i = first; i <= last; i++) {
      if (!outline.lines[i].kind.isCode) continue;
      final from = i;
      while (i < last &&
          outline.lines[i + 1].kind.isCode &&
          !(i > from && outline.lines[i].kind == MarkdownLineKind.fence)) {
        i++;
      }
      final area = span(from, i);
      if (area == null) continue;
      canvas.drawRRect(
        RRect.fromRectAndRadius(
          Rect.fromLTRB(
            area.left - 10,
            area.top - 2,
            area.right + 10,
            area.bottom + 2,
          ),
          Radius.circular(tokens.controlRadius),
        ),
        fill,
      );
    }
    for (var depth = 1; depth <= 3; depth++) {
      run((line) => line.quoteDepth >= depth, (area, _) {
        final left = area.left - 12 + 4.5 * (depth - 1);
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            Rect.fromLTRB(left, area.top, left + 3, area.bottom),
            const Radius.circular(1.5),
          ),
          Paint()
            ..color = tokens.accent.withValues(alpha: depth == 1 ? 1 : 0.45),
        );
      });
    }
    for (var i = first; i <= last; i++) {
      final kind = outline.lines[i].kind;
      if (kind != MarkdownLineKind.rule && kind != MarkdownLineKind.tableHead) {
        continue;
      }
      final area = span(i, i);
      if (area == null) continue;
      final y = kind == MarkdownLineKind.rule
          ? area.center.dy
          : area.bottom + 1;
      if (kind == MarkdownLineKind.rule && _onLine(outline, i)) continue;
      canvas.drawLine(Offset(area.left, y), Offset(area.right, y), stroke);
    }
  }

  bool _onLine(MarkdownOutline outline, int index) =>
      text.selection.isValid &&
      outline.lineAt(text.selection.extentOffset) == index;

  RenderObject? _boxOf(RenderObject from) {
    for (var at = from.parent; at != null; at = at.parent) {
      if (at is RenderCustomPaint && identical(at.painter, this)) return at;
    }
    return null;
  }

  @override
  bool shouldRepaint(_Backdrop old) =>
      old.text != text || old.tokens != tokens || old.clipped != clipped;
}
