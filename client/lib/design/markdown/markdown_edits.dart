/// 对 Markdown 原文的编辑操作：给定文字和选区，算出新的文字和选区。
///
/// 每个操作只动它要动的那几个字符，别处的空行、缩进、换行风格和认不出的写法
/// 一概不碰。这里没有界面，也不知道文字从哪来、要存到哪去。
library;

import 'package:flutter/services.dart';

import 'markdown_syntax.dart';

/// 这篇文字用哪种换行。新插入的换行跟着它。
String lineBreakOf(String text) {
  final at = text.indexOf('\n');
  return at > 0 && text[at - 1] == '\r' ? '\r\n' : '\n';
}

/// 攒起几处互不重叠的改动，一次换上，选区跟着走。
class _Patch {
  _Patch(this.value);
  final TextEditingValue value;
  final _changes = <({int at, int end, String text})>[];

  void replace(int at, int end, String text) {
    if (at != end || text.isNotEmpty) {
      _changes.add((at: at, end: end, text: text));
    }
  }

  void insert(int at, String text) => replace(at, at, text);

  int _map(int offset, {required bool stay}) {
    var shift = 0;
    for (final change in _changes) {
      if (change.at > offset || (stay && change.at == offset)) break;
      if (change.end <= offset) {
        shift += change.text.length - (change.end - change.at);
      } else {
        return change.at + shift + change.text.length;
      }
    }
    return offset + shift;
  }

  /// 原来的 `[from, to)` 在新文字里的位置，不含贴着两头插入的内容。
  TextSelection covering(int from, int to) {
    _sort();
    return TextSelection(
      baseOffset: _map(from, stay: false),
      extentOffset: _map(to, stay: true),
    );
  }

  void _sort() =>
      _changes.sort((a, b) => a.at != b.at ? a.at - b.at : a.end - b.end);

  TextEditingValue done([TextSelection? selection]) {
    if (_changes.isEmpty) return value;
    _sort();
    final out = StringBuffer();
    var from = 0;
    for (final change in _changes) {
      out
        ..write(value.text.substring(from, change.at))
        ..write(change.text);
      from = change.end;
    }
    out.write(value.text.substring(from));
    final old = value.selection;
    return TextEditingValue(
      text: out.toString(),
      selection:
          selection ??
          (old.isCollapsed
              ? TextSelection.collapsed(offset: _map(old.start, stay: false))
              : covering(old.start, old.end)),
    );
  }
}

typedef _Touched = ({MarkdownOutline outline, int first, int last});

_Touched _touched(TextEditingValue value) {
  final outline = MarkdownOutline(value.text);
  final selection = value.selection;
  final first = outline.lineAt(selection.start);
  var last = outline.lineAt(selection.end);
  // 选到下一行行首时，那一行不算选中。
  if (last > first && outline.starts[last] == selection.end) last--;
  return (outline: outline, first: first, last: last);
}

TextEditingValue _placed(TextEditingValue value) => value.selection.isValid
    ? value.copyWith(composing: TextRange.empty)
    : TextEditingValue(
        text: value.text,
        selection: TextSelection.collapsed(offset: value.text.length),
      );

/// 加粗、斜体、删除线、行内代码：选区都已经是就去掉，否则补上。
/// 选区跨行时每行各自成对，不把标记拉过段落。
TextEditingValue toggleMark(TextEditingValue input, MarkdownMarkKind kind) {
  final value = _placed(input);
  final (:outline, :first, :last) = _touched(value);
  final selection = value.selection;
  final sign = _sign(kind);
  if (selection.isCollapsed) {
    final line = outline.lines[first], start = outline.starts[first];
    final at = selection.start - start;
    final inside = line.marks
        .where((m) => m.kind == kind && at >= m.open && at <= m.close)
        .lastOrNull;
    final patch = _Patch(value);
    if (inside != null) {
      patch
        ..replace(start + inside.start, start + inside.open, '')
        ..replace(start + inside.close, start + inside.end, '');
      return patch.done();
    }
    final text = value.text, caret = selection.start;
    // 刚插入的一对空标记，再按一次收回。
    if (text.substring(0, caret).endsWith(sign) &&
        text.startsWith(sign, caret)) {
      patch
        ..replace(caret - sign.length, caret, '')
        ..replace(caret, caret + sign.length, '');
      return patch.done();
    }
    patch.insert(caret, sign + sign);
    return patch.done(TextSelection.collapsed(offset: caret + sign.length));
  }

  final segments = <({int start, MarkdownLine line, int from, int to})>[];
  for (var i = first; i <= last; i++) {
    final line = outline.lines[i], start = outline.starts[i];
    if (line.kind.isCode ||
        line.kind.isTable ||
        line.kind == MarkdownLineKind.blank ||
        line.kind == MarkdownLineKind.rule) {
      continue;
    }
    var from = (selection.start - start).clamp(line.content, line.text.length);
    var to = (selection.end - start).clamp(line.content, line.text.length);
    while (from < to && line.text[from].trim().isEmpty) {
      from++;
    }
    while (to > from && line.text[to - 1].trim().isEmpty) {
      to--;
    }
    if (from < to) segments.add((start: start, line: line, from: from, to: to));
  }
  MarkdownMark? covering(MarkdownLine line, int from, int to) => line.marks
      .where((m) => m.kind == kind && m.start <= from && m.end >= to)
      .where((m) => from >= m.open || from == m.start)
      .firstOrNull;
  final remove =
      segments.isNotEmpty &&
      segments.every((s) => covering(s.line, s.from, s.to) != null);
  final patch = _Patch(value);
  // 选区收到真正套上格式的那一段，紧接着再按一次就能去掉。
  int? kept, until;
  for (final (:start, :line, :from, :to) in segments) {
    kept ??= start + from;
    until = start + to;
    final cover = covering(line, from, to);
    if (remove) {
      patch
        ..replace(start + cover!.start, start + cover.open, '')
        ..replace(start + cover.close, start + cover.end, '');
      continue;
    }
    if (cover != null) continue;
    // 里面已有的同类标记并进来，不然会互相配错。
    final inner = line.marks.where(
      (m) => m.kind == kind && m.start >= from && m.end <= to,
    );
    final text = line.text;
    final (a, b) = _wrappable(text, from, to, sign);
    if (kept == start + from) kept = start + a;
    until = start + b;
    final open = _open(kind, text.substring(a, b), sign);
    patch.insert(start + a, open);
    for (final mark in inner) {
      patch
        ..replace(start + mark.start, start + mark.open, '')
        ..replace(start + mark.close, start + mark.end, '');
    }
    patch.insert(start + b, open.split('').reversed.join());
  }
  return kept == null ? value : patch.done(patch.covering(kept, until!));
}

String _sign(MarkdownMarkKind kind) => switch (kind) {
  MarkdownMarkKind.strong => '**',
  MarkdownMarkKind.emphasis => '*',
  MarkdownMarkKind.strike => '~~',
  MarkdownMarkKind.code => '`',
  _ => throw ArgumentError.value(kind, 'kind', 'not a simple mark'),
};

String _open(MarkdownMarkKind kind, String inner, String sign) {
  if (kind != MarkdownMarkKind.code || !inner.contains('`')) return sign;
  final longest = RegExp(
    '`+',
  ).allMatches(inner).map((m) => m[0]!.length).reduce((a, b) => a > b ? a : b);
  return '${'`' * (longest + 1)} ';
}

/// 中文里「重点：」这样以标点收尾、后面紧跟文字的选区，标准不承认它是强调。
/// 把首尾标点让到外面，加粗才真的生效。
(int, int) _wrappable(String text, int from, int to, String sign) {
  if (sign == '`') return (from, to);
  bool works(int a, int b) {
    final tried = text.replaceRange(b, b, sign).replaceRange(a, a, sign);
    return inlineMarks(tried).any(
      (m) =>
          m.start <= a &&
          m.open >= a + sign.length &&
          m.close == b + sign.length,
    );
  }

  final word = RegExp(r'[\p{L}\p{N}]', unicode: true);
  var a = from, b = to;
  if (works(a, b)) return (a, b);
  while (b > a && !word.hasMatch(text[b - 1])) {
    b--;
  }
  if (b > a && works(a, b)) return (a, b);
  while (a < b && !word.hasMatch(text[a])) {
    a++;
  }
  return a < b && works(a, b) ? (a, b) : (from, to);
}

/// 选中的行都是这一级标题就还原成正文，否则设成这一级。
TextEditingValue toggleHeading(TextEditingValue input, int level) {
  final value = _placed(input);
  final marker = '${'#' * level} ';
  return _mark(
    value,
    already: (line) =>
        line.kind == MarkdownLineKind.heading && line.level == level,
    marker: (_, _) => marker,
  );
}

enum MarkdownItem { bullet, ordered, task }

/// 列表同理：都是就去掉，否则换成这一种。缩进保留。
TextEditingValue toggleItems(TextEditingValue input, MarkdownItem item) {
  final kind = switch (item) {
    MarkdownItem.bullet => MarkdownLineKind.bullet,
    MarkdownItem.ordered => MarkdownLineKind.ordered,
    MarkdownItem.task => MarkdownLineKind.task,
  };
  return _mark(
    _placed(input),
    already: (line) => line.kind == kind,
    marker: (line, index) {
      final indent = _indentOf(line);
      return switch (item) {
        MarkdownItem.bullet => '$indent- ',
        MarkdownItem.ordered => '$indent${index + 1}. ',
        MarkdownItem.task => '$indent- [ ] ',
      };
    },
  );
}

String _indentOf(MarkdownLine line) {
  final rest = line.text.substring(line.quote);
  return rest.substring(0, rest.length - rest.trimLeft().length);
}

TextEditingValue _mark(
  TextEditingValue value, {
  required bool Function(MarkdownLine) already,
  required String Function(MarkdownLine, int) marker,
}) {
  final (:outline, :first, :last) = _touched(value);
  final lines = [
    for (var i = first; i <= last; i++)
      if (!outline.lines[i].kind.isCode &&
          !outline.lines[i].kind.isTable &&
          (first == last || outline.lines[i].kind != MarkdownLineKind.blank))
        i,
  ];
  final remove =
      lines.isNotEmpty && lines.every((i) => already(outline.lines[i]));
  final patch = _Patch(value);
  for (final (index, i) in lines.indexed) {
    final line = outline.lines[i], start = outline.starts[i];
    patch.replace(
      start + line.quote,
      start + line.content,
      remove ? (line.kind.isList ? _indentOf(line) : '') : marker(line, index),
    );
  }
  return patch.done();
}

/// 引用：都在引用里就退一层，否则整段加一层。段中的空行也要带上才连得起来。
TextEditingValue toggleQuote(TextEditingValue input) {
  final value = _placed(input);
  final (:outline, :first, :last) = _touched(value);
  final remove = outline.lines
      .sublist(first, last + 1)
      .every((line) => line.quoteDepth > 0);
  final patch = _Patch(value);
  for (var i = first; i <= last; i++) {
    final start = outline.starts[i], text = outline.lines[i].text;
    if (remove) {
      final mark = text.indexOf('>');
      final end = mark + 1 < text.length && text[mark + 1] == ' '
          ? mark + 2
          : mark + 1;
      patch.replace(start, start + end, '');
    } else {
      patch.insert(start, '> ');
    }
  }
  return patch.done();
}

/// 代码块：在里面就拆掉围栏，否则把选中的行围起来。
TextEditingValue toggleCodeBlock(TextEditingValue input) {
  final value = _placed(input);
  final (:outline, :first, :last) = _touched(value);
  final lines = outline.lines, starts = outline.starts;
  final patch = _Patch(value);
  if (lines[first].kind.isCode) {
    // 从头数围栏，才分得清哪条是开、哪条是合。
    int? open;
    for (final (i, line) in lines.indexed) {
      if (line.kind != MarkdownLineKind.fence) continue;
      if (open == null) {
        open = i;
      } else if (i < first) {
        open = null;
      } else {
        patch.replace(starts[i], _nextStart(outline, i), '');
        break;
      }
    }
    patch.replace(starts[open!], _nextStart(outline, open), '');
    return patch.done();
  }
  final eol = lineBreakOf(value.text);
  final end = starts[last] + lines[last].text.length;
  final body = value.text.substring(starts[first], end);
  var fence = '```';
  while (body.contains(fence)) {
    fence += '`';
  }
  patch
    ..insert(starts[first], '$fence$eol')
    ..insert(end, '$eol$fence');
  return patch.done(
    value.selection.isCollapsed
        ? TextSelection.collapsed(
            offset: value.selection.start + fence.length + eol.length,
          )
        : null,
  );
}

int _nextStart(MarkdownOutline outline, int line) =>
    line + 1 < outline.starts.length
    ? outline.starts[line + 1]
    : outline.source.length;

final _urlRe = RegExp(r'^(?:https?://|mailto:)\S+$', caseSensitive: false);

/// 链接：选中文字就等着填地址，选中地址就等着填文字。
TextEditingValue insertLink(TextEditingValue input) {
  final value = _placed(input);
  final selection = value.selection;
  final text = selection.textInside(value.text);
  if (text.contains('\n')) return value;
  final isUrl = _urlRe.hasMatch(text.trim());
  final patch = _Patch(value)
    ..replace(
      selection.start,
      selection.end,
      isUrl ? '[](${text.trim()})' : '[$text]()',
    );
  return patch.done(
    TextSelection.collapsed(
      offset: selection.start + (isUrl || text.isEmpty ? 1 : text.length + 3),
    ),
  );
}

/// 在当前行之后插入一张两列的表格，选中第一格等着写。
TextEditingValue insertTable(TextEditingValue input) {
  final value = _placed(input);
  final (:outline, first: _, :last) = _touched(value);
  final line = outline.lines[last];
  if (line.kind.isCode || line.kind.isTable) return value;
  final eol = lineBreakOf(value.text);
  final end = outline.starts[last] + line.text.length;
  final blank = line.kind == MarkdownLineKind.blank;
  final before = blank ? '' : '$eol$eol';
  final at = blank ? outline.starts[last] : end;
  final next = outline.lines.elementAtOrNull(last + 1);
  final after = next == null || next.kind == MarkdownLineKind.blank ? '' : eol;
  final patch = _Patch(value)
    ..replace(at, end, '$before| 列一 | 列二 |$eol| --- | --- |$eol|  |  |$after');
  final cell = at + before.length + 2;
  return patch.done(TextSelection(baseOffset: cell, extentOffset: cell + 2));
}

/// 任务项的勾选。[offset] 在哪一行就勾哪一行，内容相同的别的任务不受影响。
TextEditingValue toggleTaskAt(TextEditingValue value, int offset) {
  final outline = MarkdownOutline(value.text);
  final index = outline.lineAt(offset);
  final line = outline.lines[index];
  if (line.box < 0) return value;
  final at = outline.starts[index] + line.box;
  return value.copyWith(
    text: value.text.replaceRange(at, at + 1, line.done ? ' ' : 'x'),
  );
}

/// Tab：表格里跳格，列表里缩进。别处返回 `null`，按键照常处理。
TextEditingValue? tabbed(TextEditingValue input, {required bool back}) {
  final value = _placed(input);
  final (:outline, :first, :last) = _touched(value);
  if (outline.lines[first].kind.isTable) {
    return _nextCell(value, outline, first, back: back);
  }
  final lines = [
    for (var i = first; i <= last; i++)
      if (outline.lines[i].kind.isList) i,
  ];
  if (lines.isEmpty) return null;
  final patch = _Patch(value);
  for (final i in lines) {
    final line = outline.lines[i], at = outline.starts[i] + line.quote;
    // 子项要缩到上一层文字的位置才算进去，编号列表比圆点深。
    final step = line.kind == MarkdownLineKind.ordered ? 3 : 2;
    if (back) {
      patch.replace(at, at + (line.level < step ? line.level : step), '');
    } else {
      patch.insert(at, ' ' * step);
    }
  }
  return patch.done();
}

TextEditingValue _nextCell(
  TextEditingValue value,
  MarkdownOutline outline,
  int row, {
  required bool back,
}) {
  final cells = <TextSelection>[];
  var current = 0;
  final caret = value.selection.start;
  var top = row, bottom = row;
  while (top > 0 && outline.lines[top - 1].kind.isTable) {
    top--;
  }
  while (bottom + 1 < outline.lines.length &&
      outline.lines[bottom + 1].kind.isTable) {
    bottom++;
  }
  for (var i = top; i <= bottom; i++) {
    final line = outline.lines[i], start = outline.starts[i];
    if (line.kind == MarkdownLineKind.tableRule) continue;
    for (final (from, to) in tableCells(line.text, line.quote)) {
      if (start + from <= caret) current = cells.length;
      final inner = line.text.substring(from, to);
      final lead = inner.length - inner.trimLeft().length;
      final body = inner.trim().length;
      cells.add(
        body == 0
            ? TextSelection.collapsed(
                offset: start + from + (inner.isEmpty ? 0 : 1),
              )
            : TextSelection(
                baseOffset: start + from + lead,
                extentOffset: start + from + lead + body,
              ),
      );
    }
  }
  final next = current + (back ? -1 : 1);
  if (next < 0) return value;
  if (next < cells.length) return value.copyWith(selection: cells[next]);
  return _addRow(value, outline, bottom, top);
}

TextEditingValue _addRow(
  TextEditingValue value,
  MarkdownOutline outline,
  int after,
  int head,
) {
  final line = outline.lines[after];
  final columns = tableCells(outline.lines[head].text, line.quote).length;
  final prefix =
      '${lineBreakOf(value.text)}${line.text.substring(0, line.quote)}';
  final at = outline.starts[after] + line.text.length;
  final patch = _Patch(value)..insert(at, '$prefix|${'  |' * columns}');
  return patch.done(TextSelection.collapsed(offset: at + prefix.length + 2));
}

/// 在光标处换行时，列表、引用、表格和代码缩进怎么接下去。
TextEditingValue brokenLine(TextEditingValue input) {
  final value = _placed(input);
  final selection = value.selection;
  if (!selection.isCollapsed) {
    return brokenLine(
      TextEditingValue(
        text: value.text.replaceRange(selection.start, selection.end, ''),
        selection: TextSelection.collapsed(offset: selection.start),
      ),
    );
  }
  final outline = MarkdownOutline(value.text);
  final index = outline.lineAt(selection.start);
  final line = outline.lines[index], start = outline.starts[index];
  final eol = lineBreakOf(value.text);
  final at = selection.start - start;
  final quote = line.text.substring(0, line.quote);
  final patch = _Patch(value);

  if (line.kind.isTable) {
    final empty = tableCells(
      line.text,
      line.quote,
    ).every((c) => line.text.substring(c.$1, c.$2).trim().isEmpty);
    // 空的一行再按回车，就是写完了这张表。
    if (line.kind == MarkdownLineKind.tableRow && empty) {
      patch.replace(start, start + line.text.length, eol);
      return patch.done(TextSelection.collapsed(offset: start + eol.length));
    }
    var top = index;
    while (top > 0 && outline.lines[top - 1].kind.isTable) {
      top--;
    }
    // 表头下面那条线不能和表头分开。
    return _addRow(value, outline, index == top ? top + 1 : index, top);
  }

  var next = '';
  if (line.kind == MarkdownLineKind.code) {
    next = quote + _indentOf(line);
    if (at < next.length) next = line.text.substring(0, at);
  } else if (line.kind.isList && at >= line.content) {
    if (line.text.substring(line.content).trim().isEmpty) {
      // 空的一项再按回车，就是写完了这个列表。
      patch.replace(start + line.quote, start + line.text.length, '');
      return patch.done(TextSelection.collapsed(offset: start + line.quote));
    }
    next = quote + _nextMarker(line);
  } else if (line.quote > 0 && at >= line.quote) {
    if (line.kind == MarkdownLineKind.blank) {
      patch.replace(start, start + line.text.length, '');
      return patch.done(TextSelection.collapsed(offset: start));
    }
    next = quote;
  }
  patch.insert(selection.start, eol + next);
  return patch.done();
}

String _nextMarker(MarkdownLine line) {
  final marker = line.text.substring(line.quote, line.content);
  final number = RegExp(r'\d+').firstMatch(marker);
  if (line.kind == MarkdownLineKind.task) {
    final cut = marker.indexOf('[');
    return '${_counted(marker.substring(0, cut), number)}[ ] ';
  }
  return _counted(marker, number);
}

String _counted(String marker, RegExpMatch? number) => number == null
    ? marker
    : marker.replaceRange(
        number.start,
        number.end,
        '${int.parse(number[0]!) + 1}',
      );

/// 键盘和输入法改字时的配合：回车接列表，在内容开头退格去掉整个标记，
/// 换行符始终成对。组词过程一律放行。
class MarkdownTyping extends TextInputFormatter {
  const MarkdownTyping();

  @override
  TextEditingValue formatEditUpdate(
    TextEditingValue old,
    TextEditingValue now,
  ) {
    if (now.composing.isValid && !now.composing.isCollapsed) return now;
    final selection = old.selection;
    if (!selection.isValid || !now.selection.isCollapsed) return now;
    final kept = old.text.length - (selection.end - selection.start);
    if (now.text.length == kept + 1 &&
        now.selection.start == selection.start + 1 &&
        now.text[selection.start] == '\n' &&
        now.text.startsWith(old.text.substring(0, selection.start)) &&
        now.text.endsWith(old.text.substring(selection.end))) {
      return brokenLine(old.copyWith(composing: TextRange.empty));
    }
    if (selection.isCollapsed &&
        now.text.length < old.text.length &&
        now.selection.start < selection.start &&
        now.text ==
            old.text.replaceRange(now.selection.start, selection.start, '')) {
      return _erased(old, now);
    }
    return now;
  }

  TextEditingValue _erased(TextEditingValue old, TextEditingValue now) {
    final at = now.selection.start, caret = old.selection.start;
    if (caret - at != 1) return now;
    // 只删掉 \n 会留下半个换行。
    if (old.text[at] == '\n' && at > 0 && old.text[at - 1] == '\r') {
      return TextEditingValue(
        text: now.text.replaceRange(at - 1, at, ''),
        selection: TextSelection.collapsed(offset: at - 1),
      );
    }
    final outline = MarkdownOutline(old.text);
    final index = outline.lineAt(caret);
    final line = outline.lines[index], start = outline.starts[index];
    if (caret != start + line.content || line.content == 0) return now;
    if (line.kind.isList || line.kind == MarkdownLineKind.heading) {
      return (_Patch(
        old,
      )..replace(start + line.quote, start + line.content, '')).done();
    }
    if (line.quote > 0 && line.content == line.quote && !line.kind.isCode) {
      final mark = line.text.lastIndexOf('>', line.quote - 1);
      return (_Patch(
        old,
      )..replace(start + mark, start + line.quote, '')).done();
    }
    return now;
  }
}
