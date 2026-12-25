import 'package:flutter/material.dart';

import '../synap_tokens.dart';
import 'document_history.dart';
import 'markdown_syntax.dart';

/// 各级标题的字号。阅读和编辑用同一套，保存前后不会跳。
TextStyle markdownHeadingStyle(TextStyle base, int level, SynapTokens t) =>
    base.copyWith(
      fontSize: switch (level) {
        1 => 24.0,
        2 => 20.0,
        3 => 17.5,
        4 => 15.5,
        _ => 14.5,
      },
      fontWeight: FontWeight.w700,
      height: 1.32,
      letterSpacing: level <= 2 ? -0.3 : -0.1,
      color: level == 6 ? t.textSecondary : t.textPrimary,
    );

/// 一篇正在写的 Markdown：原文、选区、组词状态和撤销记录都在这里。
///
/// 原文就是权威内容，没有第二份。它不属于任何一个输入框：同一个控制器先后
/// 接到底部短输入、展开的写作区、专注页或源码视图，光标和撤销都接着用。
/// 排不排版由输入框上方有没有 [MarkdownSurface] 决定，没有就是普通文字。
class MarkdownController extends TextEditingController {
  MarkdownController({super.text, DateTime Function()? now}) {
    _history = DocumentHistory(value, now: now);
  }

  late final DocumentHistory _history;
  MarkdownOutline _outline = MarkdownOutline.empty;

  /// 最后一次单点光标。拖选时不跟着动，免得标记边拖边显隐，文字跑来跑去。
  int _caret = -1;

  MarkdownOutline get outline => _outline = _outline.update(text);
  bool get canUndo => _history.canUndo;
  bool get canRedo => _history.canRedo;

  @override
  set value(TextEditingValue next) {
    _history.note(next);
    _show(next);
  }

  void _show(TextEditingValue next) {
    if (next.selection.isValid && next.selection.isCollapsed) {
      _caret = next.selection.start;
    }
    super.value = next;
  }

  /// 换成另一篇，撤销不会退回上一篇。
  void open(String text, {TextSelection? selection}) {
    final next = TextEditingValue(
      text: text,
      selection: selection ?? TextSelection.collapsed(offset: text.length),
    );
    _history.reset(next);
    _show(next);
  }

  /// 做一次编辑操作，自成一步。
  void edit(TextEditingValue Function(TextEditingValue) change) {
    _history.seal();
    value = change(value);
    _history.seal();
  }

  void undo() => _restore(_history.undo(value));
  void redo() => _restore(_history.redo(value));
  void _restore(TextEditingValue? next) {
    if (next != null) _show(next);
  }

  /// 光标所在的行内格式，用来点亮工具。
  Set<MarkdownMarkKind> get marksAtCaret {
    if (!selection.isValid) return const {};
    final outline = this.outline;
    final index = outline.lineAt(selection.start);
    final at = selection.start - outline.starts[index];
    final to = selection.end - outline.starts[index];
    return {
      for (final mark in outline.lines[index].marks)
        if (at >= mark.open && to <= mark.close) mark.kind,
    };
  }

  MarkdownLine? get lineAtCaret =>
      selection.isValid ? outline.lines[outline.lineAt(selection.start)] : null;

  /// 这个任务项的方框现在是不是画成了可以点的样子。
  bool showsBox(int index, {required bool active}) =>
      outline.lines[index].box >= 0 &&
      !_inMarker(outline.lines[index], outline.starts[index], active);

  bool _inMarker(MarkdownLine line, int start, bool active) =>
      active && _caret >= start && _caret < start + line.content;

  _Look? _look;

  @override
  TextSpan buildTextSpan({
    required BuildContext context,
    TextStyle? style,
    required bool withComposing,
  }) {
    final surface = MarkdownSurface.maybeOf(context);
    if (surface == null || surface.source) {
      return super.buildTextSpan(
        context: context,
        style: style,
        withComposing: withComposing,
      );
    }
    final base = style ?? const TextStyle();
    var look = _look;
    final scaler = MediaQuery.textScalerOf(context);
    if (look == null || !look.fits(base, surface.tokens, scaler)) {
      look = _look = _Look(base, surface.tokens, scaler);
    }
    final outline = this.outline;
    final composing = withComposing && value.isComposingRangeValid
        ? value.composing
        : TextRange.empty;
    final caretLine = surface.active && _caret >= 0
        ? outline.lineAt(_caret.clamp(0, text.length))
        : -1;
    final fences = _openFences(outline, caretLine);

    final spans = <InlineSpan>[];
    for (var i = 0; i < outline.lines.length;) {
      final line = outline.lines[i];
      if (line.kind.isTable) {
        var end = i + 1;
        while (end < outline.lines.length &&
            outline.lines[end].kind.isTable &&
            outline.lines[end].kind != MarkdownLineKind.tableHead) {
          end++;
        }
        _table(outline, i, end, caretLine, composing, look, surface, spans);
        i = end;
        continue;
      }
      final start = outline.starts[i];
      final caret = i == caretLine ? _caret - start : null;
      spans.addAll(
        look.line(
          line,
          caret: caret,
          open: i == caretLine || fences.contains(i),
          ending: _ending(outline, i),
          composing: _within(composing, start, line),
        ),
      );
      i++;
    }
    return TextSpan(style: base, children: spans);
  }

  /// 光标在代码块里时，它的两条围栏都显出来。
  Set<int> _openFences(MarkdownOutline outline, int caretLine) {
    if (caretLine < 0 || !outline.lines[caretLine].kind.isCode) return const {};
    int? open;
    for (var i = 0; i < outline.lines.length; i++) {
      if (outline.lines[i].kind != MarkdownLineKind.fence) continue;
      if (open == null) {
        if (i > caretLine) break;
        open = i;
      } else {
        if (i >= caretLine) return {open, i};
        open = null;
      }
    }
    return {?open};
  }

  String _ending(MarkdownOutline outline, int index) =>
      index + 1 < outline.starts.length
      ? text.substring(
          outline.starts[index] + outline.lines[index].text.length,
          outline.starts[index + 1],
        )
      : '';

  TextRange _within(TextRange range, int start, MarkdownLine line) {
    if (!range.isValid ||
        range.isCollapsed ||
        range.end <= start ||
        range.start >= start + line.text.length) {
      return TextRange.empty;
    }
    return TextRange(
      start: (range.start - start).clamp(0, line.text.length),
      end: (range.end - start).clamp(0, line.text.length),
    );
  }

  /// 同一列对齐：差多少就在格子末尾补多少字距，原文一个空格都不用改。
  void _table(
    MarkdownOutline outline,
    int from,
    int to,
    int caretLine,
    TextRange composing,
    _Look look,
    MarkdownSurface surface,
    List<InlineSpan> out,
  ) {
    final rows = <({int index, List<TextSpan> spans, List<double> widths})>[];
    final columns = <double>[];
    for (var i = from; i < to; i++) {
      final line = outline.lines[i], start = outline.starts[i];
      final spans = look.line(
        line,
        caret: i == caretLine ? _caret - start : null,
        open: i == caretLine,
        ending: _ending(outline, i),
        composing: _within(composing, start, line),
      );
      final widths = line.kind == MarkdownLineKind.tableRule
          ? const <double>[]
          : look.cells(line, spans);
      for (final (c, width) in widths.indexed) {
        if (c == columns.length) columns.add(0);
        if (width > columns[c]) columns[c] = width;
      }
      rows.add((index: i, spans: spans, widths: widths));
    }
    final total = columns.fold(12.0 * (columns.length + 1), (a, b) => a + b);
    for (final (:index, :spans, :widths) in rows) {
      out.addAll(
        total > surface.width
            ? spans
            : look.padded(outline.lines[index], spans, [
                for (final (c, width) in widths.indexed) columns[c] - width,
              ]),
      );
    }
  }
}

/// 输入框上方有它，正文就按 Markdown 排版；没有就是一字不差的原文。
class MarkdownSurface extends InheritedWidget {
  const MarkdownSurface({
    super.key,
    required this.tokens,
    required this.width,
    required this.active,
    this.source = false,
    required super.child,
  });

  final SynapTokens tokens;
  final double width;

  /// 有焦点时才在光标附近露出标记。
  final bool active;

  /// 看原文：不排版，也不藏任何字符。
  final bool source;

  static MarkdownSurface? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<MarkdownSurface>();

  @override
  bool updateShouldNotify(MarkdownSurface old) =>
      old.tokens != tokens ||
      old.width != width ||
      old.active != active ||
      old.source != source;
}

abstract final class _Bit {
  static const strong = 1, emphasis = 2, strike = 4, code = 8, link = 16;
  static const image = 32, marker = 64, hidden = 128, composing = 256;
  static const glyph = 512, done = 1024, faint = 2048;
}

/// 一套字体和颜色下，每种行、每种格式长什么样。样式不变时行可以整行复用。
class _Look {
  _Look(this.base, this.tokens, this.scaler);
  final TextStyle base;
  final SynapTokens tokens;
  final TextScaler scaler;

  final _styles = <(int, int), TextStyle>{};
  final _lines = Expando<({String key, List<TextSpan> spans})>();
  final _widths = Expando<List<double>>();

  bool fits(TextStyle base, SynapTokens tokens, TextScaler scaler) =>
      base == this.base && tokens == this.tokens && scaler == this.scaler;

  List<TextSpan> line(
    MarkdownLine line, {
    required int? caret,
    required bool open,
    required String ending,
    required TextRange composing,
  }) {
    final shown = [
      for (final (i, mark) in line.marks.indexed)
        if (caret != null && caret >= mark.start && caret <= mark.end) i,
    ];
    final marker = caret != null && caret < line.content;
    final key = '$marker$open$shown$ending';
    final cached = _lines[line];
    if (!composing.isValid && cached != null && cached.key == key) {
      return cached.spans;
    }
    final spans = _build(line, shown, marker, open, ending, composing);
    if (!composing.isValid) _lines[line] = (key: key, spans: spans);
    return spans;
  }

  List<TextSpan> _build(
    MarkdownLine line,
    List<int> shown,
    bool marker,
    bool open,
    String ending,
    TextRange composing,
  ) {
    final text = line.text;
    final flags = List<int>.filled(text.length, 0);
    final glyphs = <int, IconData>{};
    void add(int from, int to, int bits) {
      for (var i = from; i < to; i++) {
        flags[i] |= bits;
      }
    }

    void sign(int from, int to, {required bool reveal}) =>
        add(from, to, reveal ? _Bit.marker : _Bit.hidden);

    final kind = line.kind;
    switch (kind) {
      case MarkdownLineKind.fence:
        final ticks = RegExp('[`~]+').firstMatch(text)!;
        sign(0, ticks.end, reveal: open);
        add(ticks.end, text.length, _Bit.marker);
      case MarkdownLineKind.code:
        sign(0, line.quote, reveal: open);
      case MarkdownLineKind.rule:
        add(line.quote, text.length, open ? _Bit.marker : _Bit.faint);
        sign(0, line.quote, reveal: marker);
      case MarkdownLineKind.tableRule:
        sign(0, text.length, reveal: open);
      case MarkdownLineKind.bullet || MarkdownLineKind.task when !marker:
        sign(0, line.quote, reveal: false);
        final at = line.quote + line.level;
        add(at, line.content, _Bit.marker);
        if (line.box >= 0) {
          sign(at, line.content - 1, reveal: false);
          flags[line.box - 1] = _Bit.glyph | (line.done ? _Bit.done : 0);
          glyphs[line.box - 1] = line.done
              ? Icons.check_box_rounded
              : Icons.check_box_outline_blank_rounded;
        }
      case MarkdownLineKind.ordered:
        sign(0, line.quote, reveal: marker);
        add(line.quote, line.content, _Bit.marker);
      default:
        sign(0, line.content, reveal: marker);
    }
    if (kind.isTable && kind != MarkdownLineKind.tableRule) {
      for (final at in tablePipes(text, line.quote)) {
        flags[at] |= _Bit.marker;
      }
    }
    for (final (i, mark) in line.marks.indexed) {
      final reveal = shown.contains(i) || mark.open == mark.close;
      if (mark.kind == MarkdownMarkKind.escape) {
        sign(mark.start, mark.open, reveal: shown.contains(i));
        continue;
      }
      add(mark.open, mark.close, switch (mark.kind) {
        MarkdownMarkKind.strong => _Bit.strong,
        MarkdownMarkKind.emphasis => _Bit.emphasis,
        MarkdownMarkKind.strike => _Bit.strike,
        MarkdownMarkKind.code => _Bit.code,
        MarkdownMarkKind.link => _Bit.link,
        _ => _Bit.image,
      });
      sign(mark.start, mark.open, reveal: reveal);
      sign(mark.close, mark.end, reveal: reveal);
      if (mark.kind == MarkdownMarkKind.image && !reveal) {
        flags[mark.start] = _Bit.glyph;
        glyphs[mark.start] = Icons.image_outlined;
      }
    }
    if (composing.isValid) add(composing.start, composing.end, _Bit.composing);

    final spans = <TextSpan>[];
    var from = 0;
    while (from < text.length) {
      final bits = flags[from];
      var to = from + 1;
      if (bits & _Bit.glyph == 0) {
        while (to < text.length && flags[to] == bits) {
          to++;
        }
      }
      final glyph = glyphs[from];
      // 替换只换显示，长度一定不变，光标和选区才对得上原文。
      final shownText = glyph != null
          ? String.fromCharCode(glyph.codePoint)
          : kind == MarkdownLineKind.bullet &&
                !marker &&
                from == line.quote + line.level
          ? '•${text.substring(from + 1, to)}'
          : text.substring(from, to);
      spans.add(TextSpan(text: shownText, style: _style(line, bits)));
      from = to;
    }
    if (ending.isNotEmpty) {
      final hidden = kind == MarkdownLineKind.tableRule && !open;
      if (ending.length > 1) {
        spans.add(TextSpan(text: '\r', style: _style(line, _Bit.hidden)));
      }
      spans.add(
        TextSpan(text: '\n', style: _style(line, hidden ? _Bit.hidden : 0)),
      );
    }
    return spans;
  }

  TextStyle _style(MarkdownLine line, int bits) {
    final block = switch (line.kind) {
      MarkdownLineKind.heading => line.level,
      MarkdownLineKind.code || MarkdownLineKind.fence => 7,
      MarkdownLineKind.tableHead => 8,
      MarkdownLineKind.task when line.done => 9,
      _ => line.quoteDepth > 0 ? 10 : 0,
    };
    return _styles[(block, bits)] ??= _compose(block, bits);
  }

  TextStyle _compose(int block, int bits) {
    final t = tokens;
    bool has(int bit) => bits & bit != 0;
    // 不能是 0 号字：留一丁点宽度，光标才走得过去。
    if (has(_Bit.hidden)) {
      return base.copyWith(
        fontSize: 0.01,
        letterSpacing: 0,
        color: const Color(0x00000000),
      );
    }
    var style = switch (block) {
      0 => base,
      7 => base.merge(t.textStyle(SynapTextRole.code)).copyWith(height: 1.6),
      8 => base.copyWith(fontWeight: FontWeight.w600),
      9 => base.copyWith(
        color: t.textMuted,
        decoration: TextDecoration.lineThrough,
      ),
      10 => base.copyWith(color: t.textSecondary),
      _ => markdownHeadingStyle(base, block, t),
    };
    if (has(_Bit.glyph)) {
      return base.copyWith(
        fontFamily: Icons.check_box_rounded.fontFamily,
        fontSize: (base.fontSize ?? 14.5) + 3,
        height: 1,
        color: has(_Bit.done) ? t.ok : t.textMuted,
        decoration: TextDecoration.none,
      );
    }
    if (has(_Bit.strong)) style = style.copyWith(fontWeight: FontWeight.w700);
    if (has(_Bit.emphasis)) style = style.copyWith(fontStyle: FontStyle.italic);
    if (has(_Bit.code)) {
      style = style.copyWith(
        fontFamily: 'monospace',
        fontSize: (style.fontSize ?? 14.5) - 1.5,
        backgroundColor: t.surfaceSubtleBg,
      );
    }
    if (has(_Bit.link)) style = style.copyWith(color: t.accent);
    if (has(_Bit.image)) style = style.copyWith(color: t.textMuted);
    if (has(_Bit.strike)) {
      style = style.copyWith(
        color: t.textMuted,
        decoration: TextDecoration.lineThrough,
      );
    }
    if (has(_Bit.marker)) {
      style = style.copyWith(
        color: t.textMuted,
        fontWeight: FontWeight.w400,
        fontStyle: FontStyle.normal,
        decoration: TextDecoration.none,
      );
    }
    if (has(_Bit.faint)) style = style.copyWith(color: const Color(0x00000000));
    if (has(_Bit.composing)) {
      style = style.copyWith(decoration: TextDecoration.underline);
    }
    return style;
  }

  /// 一行表格里每一格画出来多宽。
  List<double> cells(MarkdownLine line, List<TextSpan> spans) {
    final cached = _lines[line];
    final known = cached != null && identical(cached.spans, spans);
    if (known && _widths[line] != null) return _widths[line]!;
    final painter = TextPainter(
      text: TextSpan(children: spans),
      textDirection: TextDirection.ltr,
      textScaler: scaler,
      maxLines: 1,
    )..layout();
    double x(int offset) =>
        painter.getOffsetForCaret(TextPosition(offset: offset), Rect.zero).dx;
    final widths = [
      for (final (from, to) in tableCells(line.text, line.quote))
        x(to) - x(from),
    ];
    painter.dispose();
    if (known) _widths[line] = widths;
    return widths;
  }

  List<TextSpan> padded(
    MarkdownLine line,
    List<TextSpan> spans,
    List<double> pads,
  ) {
    if (pads.every((pad) => pad < 0.5)) return spans;
    // 字距加在格子最后一个字符后面；空格子就加在它前面那条竖线后面。
    final extra = {
      for (final (i, (_, to)) in tableCells(line.text, line.quote).indexed)
        if (pads[i] >= 0.5 && to > 0 && to < line.text.length) to - 1: pads[i],
    };
    final out = <TextSpan>[];
    var at = 0;
    for (final span in spans) {
      final text = span.text!, end = at + text.length;
      var from = at;
      for (final MapEntry(key: index, value: pad) in extra.entries) {
        if (index < from || index >= end) continue;
        if (index > from) {
          out.add(
            TextSpan(
              text: text.substring(from - at, index - at),
              style: span.style,
            ),
          );
        }
        out.add(
          TextSpan(
            text: text.substring(index - at, index + 1 - at),
            style: span.style!.copyWith(letterSpacing: pad),
          ),
        );
        from = index + 1;
      }
      if (from == at) {
        out.add(span);
      } else if (from < end) {
        out.add(TextSpan(text: text.substring(from - at), style: span.style));
      }
      at = end;
    }
    return out;
  }
}
