/// 编辑时对 Markdown 原文的理解：每一行是什么、标记占了哪几个字符。
///
/// 只读原文、只报位置，从不改写文字，所以往返没有损失可言。认不出的写法就是普通
/// 文字。阅读用 `package:markdown` 解析成树；两边对常用写法的判断由
/// `markdown_syntax_test.dart` 逐项核对。这里不处理的写法（缩进代码、引用式链接、
/// 内嵌 HTML）在编辑时保持原样显示，阅读时仍按标准渲染。
library;

enum MarkdownLineKind {
  blank,
  text,
  heading,
  bullet,
  ordered,
  task,
  rule,
  fence,
  code,
  tableHead,
  tableRule,
  tableRow;

  bool get isTable =>
      this == tableHead || this == tableRule || this == tableRow;
  bool get isCode => this == fence || this == code;
  bool get isList => this == bullet || this == ordered || this == task;
}

enum MarkdownMarkKind { strong, emphasis, strike, code, link, image, escape }

/// 一段行内格式。`[start, open)` 和 `[close, end)` 是标记，中间是内容。
class MarkdownMark {
  const MarkdownMark(this.kind, this.start, this.open, this.close, this.end);
  final MarkdownMarkKind kind;
  final int start, open, close, end;

  @override
  String toString() => '${kind.name}($start,$open,$close,$end)';
}

/// 一行，不含换行符。所有位置都相对行首，所以上文增删时整行可以原样复用。
class MarkdownLine {
  MarkdownLine._(
    this.text,
    this.kind, {
    this.quote = 0,
    this.quoteDepth = 0,
    this.content = 0,
    this.level = 0,
    this.box = -1,
    required this._before,
    required this._after,
    required this._next,
  });

  final String text;
  final MarkdownLineKind kind;

  /// 引用前缀 `> ` 到哪里结束，以及有几层。
  final int quote, quoteDepth;

  /// 行首标记（`# `、`- [ ] `、`1. `）到哪里结束，内容从这里开始。
  final int content;

  /// 标题级别，或列表项的缩进字符数。
  final int level;

  /// 任务项括号里那个字符的位置；不是任务时为 -1。
  final int box;
  bool get done => box >= 0 && text[box] != ' ';

  final _Context _before, _after;

  /// 是不是表头要看下一行，所以带竖线的行复用时下一行也得没变。
  final String? _next;

  late final List<MarkdownMark> marks = switch (kind) {
    MarkdownLineKind.blank ||
    MarkdownLineKind.rule ||
    MarkdownLineKind.fence ||
    MarkdownLineKind.code ||
    MarkdownLineKind.tableRule => const [],
    // 每一格自成一段，格式不跨过竖线。
    MarkdownLineKind.tableHead || MarkdownLineKind.tableRow => [
      for (final (from, to) in tableCells(text, quote))
        ...inlineMarks(text, from, to),
    ],
    _ => inlineMarks(text, content),
  };

  bool _is(String text, String? next) =>
      this.text == text && (!text.contains('|') || _next == next);
}

/// 从上一行带下来的状态。
class _Context {
  const _Context({
    this.fence,
    this.fenceQuote = 0,
    this.list = -1,
    this.blank = true,
    this.table = false,
  });

  /// 正开着的围栏，例如 "```"。
  final String? fence;
  final int fenceQuote;

  /// 所在列表项内容的缩进；不在列表里为 -1。
  final int list;
  final bool blank, table;

  @override
  bool operator ==(Object other) =>
      other is _Context &&
      other.fence == fence &&
      other.fenceQuote == fenceQuote &&
      other.list == list &&
      other.blank == blank &&
      other.table == table;
  @override
  int get hashCode => Object.hash(fence, fenceQuote, list, blank, table);
}

/// 整篇的行。改动后用 [update] 得到新的一份：没变的行是同一个对象。
class MarkdownOutline {
  MarkdownOutline._(this.source, this.lines, this.starts);
  factory MarkdownOutline(String source) => empty.update(source);
  static final empty = MarkdownOutline._('', const [], const []);

  final String source;
  final List<MarkdownLine> lines;

  /// 每一行在原文里的起点。
  final List<int> starts;

  int lineAt(int offset) {
    var low = 0, high = starts.length - 1;
    while (low < high) {
      final middle = (low + high + 1) >> 1;
      if (starts[middle] <= offset) {
        low = middle;
      } else {
        high = middle - 1;
      }
    }
    return low;
  }

  MarkdownOutline update(String next) {
    if (next == source && lines.isNotEmpty) return this;
    final texts = <String>[], begins = <int>[];
    var from = 0;
    while (true) {
      final newline = next.indexOf('\n', from);
      final end = newline < 0 ? next.length : newline;
      // CRLF 的 \r 属于换行，不属于这一行的文字。
      final cut = newline > from && next.codeUnitAt(newline - 1) == 13
          ? end - 1
          : end;
      texts.add(next.substring(from, cut));
      begins.add(from);
      if (newline < 0) break;
      from = newline + 1;
    }
    var head = 0;
    while (head < texts.length &&
        head < lines.length &&
        lines[head]._is(texts[head], texts.elementAtOrNull(head + 1))) {
      head++;
    }
    final shift = lines.length - texts.length;
    final result = lines.sublist(0, head);
    var context = result.isEmpty ? const _Context() : result.last._after;
    for (var i = head; i < texts.length; i++) {
      final following = texts.elementAtOrNull(i + 1);
      final old = lines.elementAtOrNull(
        i + shift < 0 ? lines.length : i + shift,
      );
      final line =
          old != null && old._before == context && old._is(texts[i], following)
          ? old
          : _scan(texts[i], context, following);
      result.add(line);
      context = line._after;
    }
    return MarkdownOutline._(next, result, begins);
  }
}

final _quoteRe = RegExp(r'^(?: {0,3}> ?)+');
final _fenceRe = RegExp(r'^( *)(`{3,}|~{3,})([^`]*)$');
final _headingRe = RegExp(r'^ {0,3}(#{1,6})(?:[ \t]+|$)');
final _ruleRe = RegExp(
  r'^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$',
);
final _itemRe = RegExp(r'^([ \t]*)([-*+]|\d{1,9}[.)])([ \t]+|$)');
final _taskRe = RegExp(r'^\[([ xX])\][ \t]+');
final _tableRuleRe = RegExp(
  r'^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$',
);

bool _isTableRule(String? line) =>
    line != null && line.contains('|') && _tableRuleRe.hasMatch(line);

/// 表格一行里真正分格的竖线位置。
List<int> tablePipes(String text, [int from = 0]) {
  final found = <int>[];
  for (var i = from; i < text.length; i++) {
    if (text[i] == r'\') {
      i++;
    } else if (text[i] == '|') {
      found.add(i);
    }
  }
  return found;
}

/// 表格一行里每一格的范围，不含竖线。行首行尾的竖线外面不算一格。
List<(int, int)> tableCells(String text, [int from = 0]) {
  final edges = [from - 1, ...tablePipes(text, from), text.length];
  return [
    for (var i = 0; i + 1 < edges.length; i++)
      if ((i > 0 && i + 2 < edges.length) ||
          text.substring(edges[i] + 1, edges[i + 1]).trim().isNotEmpty)
        (edges[i] + 1, edges[i + 1]),
  ];
}

int _columns(String line) {
  final trimmed = line.trim();
  final pipes = tablePipes(trimmed);
  return pipes.length +
      1 -
      (trimmed.startsWith('|') ? 1 : 0) -
      (pipes.isNotEmpty && pipes.last == trimmed.length - 1 ? 1 : 0);
}

MarkdownLine _scan(String text, _Context before, String? next) {
  MarkdownLine line(
    MarkdownLineKind kind,
    _Context after, {
    int quote = 0,
    int depth = 0,
    int? content,
    int level = 0,
    int box = -1,
  }) => MarkdownLine._(
    text,
    kind,
    quote: quote,
    quoteDepth: depth,
    content: content ?? quote,
    level: level,
    box: box,
    before: before,
    after: after,
    next: next,
  );

  final prefix = _quoteRe.firstMatch(text)?.end ?? 0;
  if (before.fence case final open?) {
    // 围栏开在引用里时，引用一断它就结束。
    if (before.fenceQuote == 0 || prefix > 0) {
      final body = text.substring(before.fenceQuote == 0 ? 0 : prefix).trim();
      final closes =
          body.length >= open.length && body.replaceAll(open[0], '').isEmpty;
      return line(
        closes ? MarkdownLineKind.fence : MarkdownLineKind.code,
        closes ? _Context(list: before.list, blank: false) : before,
        quote: before.fenceQuote == 0 ? 0 : prefix,
        depth: before.fenceQuote,
      );
    }
  }

  final depth = '>'.allMatches(text.substring(0, prefix)).length;
  final rest = text.substring(prefix);
  if (rest.trim().isEmpty) {
    return line(
      MarkdownLineKind.blank,
      _Context(list: before.list),
      quote: prefix,
      depth: depth,
    );
  }
  final indent = rest.length - rest.trimLeft().length;
  // 空行之后回到行首的普通文字离开列表；紧挨着的是续行。
  final inList = before.list >= 0 && (indent > 0 || !before.blank);
  final base = inList ? before.list : 0;

  if (_fenceRe.firstMatch(rest) case final match?
      when match[1]!.length <= base + 3) {
    return line(
      MarkdownLineKind.fence,
      _Context(fence: match[2], fenceQuote: depth, list: inList ? base : -1),
      quote: prefix,
      depth: depth,
    );
  }
  if (_headingRe.firstMatch(rest) case final match?) {
    return line(
      MarkdownLineKind.heading,
      const _Context(blank: false),
      quote: prefix,
      depth: depth,
      content: prefix + match.end,
      level: match[1]!.length,
    );
  }
  if (_ruleRe.hasMatch(rest)) {
    return line(
      MarkdownLineKind.rule,
      const _Context(),
      quote: prefix,
      depth: depth,
    );
  }
  final item = _itemRe.firstMatch(rest);
  // 缩进够深又不在列表里的，标准里是代码；这里当普通文字，不当成列表。
  if (item != null && (inList || item[1]!.length <= 3)) {
    final after = _Context(list: item.end, blank: false);
    final body = prefix + item.end;
    if (_taskRe.firstMatch(text.substring(body)) case final task?) {
      return line(
        MarkdownLineKind.task,
        after,
        quote: prefix,
        depth: depth,
        content: body + task.end,
        level: item[1]!.length,
        box: body + 1,
      );
    }
    return line(
      item[2]!.length > 1 ? MarkdownLineKind.ordered : MarkdownLineKind.bullet,
      after,
      quote: prefix,
      depth: depth,
      content: body,
      level: item[1]!.length,
    );
  }
  if (before.table) {
    return line(
      _isTableRule(rest)
          ? MarkdownLineKind.tableRule
          : MarkdownLineKind.tableRow,
      before,
      quote: prefix,
      depth: depth,
    );
  }
  if (rest.contains('|') && next != null) {
    final quoted = _quoteRe.firstMatch(next)?.end ?? 0;
    final rule = next.substring(quoted);
    if (_isTableRule(rule) && _columns(rule) == _columns(rest)) {
      return line(
        MarkdownLineKind.tableHead,
        const _Context(table: true, blank: false),
        quote: prefix,
        depth: depth,
      );
    }
  }
  return line(
    MarkdownLineKind.text,
    _Context(list: inList ? base : -1, blank: false),
    quote: prefix,
    depth: depth,
    content: prefix + indent,
  );
}

/// 第一行有字的内容，去掉标记，给只放得下一行的地方当名字。
String? markdownFirstLine(String source) {
  final head = source.length > 800 ? source.substring(0, 800) : source;
  for (final line in MarkdownOutline(head).lines) {
    if (line.kind == MarkdownLineKind.fence ||
        line.kind == MarkdownLineKind.rule) {
      continue;
    }
    final marks = [...line.marks]..sort((a, b) => a.start.compareTo(b.start));
    final shown = StringBuffer();
    for (var i = line.content; i < line.text.length; i++) {
      final hidden = marks.any(
        (mark) =>
            (i >= mark.start && i < mark.open) ||
            (i >= mark.close && i < mark.end),
      );
      if (!hidden) shown.write(line.text[i]);
    }
    final name = shown.toString().trim();
    if (name.isNotEmpty) return name;
  }
  return null;
}

/// 长文的开头几行，断在整行上；本来就不长时返回 null。
String? markdownOpening(String source, {int lines = 14, int chars = 700}) {
  var end = 0;
  for (var seen = 0; seen < lines && end < chars; seen++) {
    final next = source.indexOf('\n', end);
    if (next < 0) return source.length > chars * 2 ? source : null;
    end = next + 1;
  }
  return source.length - end < 40 ? null : source.substring(0, end);
}

final _wordRe = RegExp(r'[\p{L}\p{N}]', unicode: true);
final _spaceRe = RegExp(r'\s');
const _escapable = r'''!"#$%&'()*+,-./:;<=>?@[\]^_`{|}~''';

class _Run {
  _Run(this.char, this.start, this.length, this.opens, this.closes);
  final String char;
  int start, length;
  final bool opens, closes;
}

/// [text] 里 `[from, to)` 这一段的行内格式，按出现位置排序。只看这一行。
List<MarkdownMark> inlineMarks(String text, [int from = 0, int? to]) {
  final marks = <MarkdownMark>[];
  _inline(text, from, to ?? text.length, marks, inLink: false);
  marks.sort((a, b) => a.start != b.start ? a.start - b.start : b.end - a.end);
  return marks;
}

void _inline(
  String text,
  int from,
  int to,
  List<MarkdownMark> marks, {
  required bool inLink,
}) {
  final runs = <_Run>[];
  // 链接文字的两边是方括号，不是空白。
  bool space(int i) =>
      i < from || i >= to ? !inLink : _spaceRe.hasMatch(text[i]);
  bool punctuation(int i) {
    if (i < from || i >= to) return inLink;
    if (space(i)) return false;
    final unit = text.codeUnitAt(i);
    // 代理对（表情、扩展汉字）一律按文字算。
    return !(unit >= 0xD800 && unit < 0xE000) && !_wordRe.hasMatch(text[i]);
  }

  var i = from;
  while (i < to) {
    final char = text[i];
    if (char == r'\' && i + 1 < to && _escapable.contains(text[i + 1])) {
      marks.add(MarkdownMark(MarkdownMarkKind.escape, i, i + 1, i + 2, i + 2));
      i += 2;
      continue;
    }
    if (char == '`') {
      final open = _runEnd(text, i, to);
      final end = _codeEnd(text, i, to);
      if (end >= 0) {
        marks.add(
          MarkdownMark(MarkdownMarkKind.code, i, open, end - (open - i), end),
        );
      }
      i = end >= 0 ? end : open;
      continue;
    }
    if (char == '*' || char == '_' || char == '~') {
      final end = _runEnd(text, i, to);
      final left =
          !space(end) &&
          (!punctuation(end) || space(i - 1) || punctuation(i - 1));
      final right =
          !space(i - 1) &&
          (!punctuation(i - 1) || space(end) || punctuation(end));
      final word = char == '_';
      final run = _Run(
        char,
        i,
        end - i,
        left && (!word || !right || punctuation(i - 1)),
        right && (!word || !left || punctuation(end)),
      );
      if (run.closes) _close(run, runs, marks);
      if (run.length > 0 && run.opens) runs.add(run);
      i = end;
      continue;
    }
    if (char == '[' && !inLink ||
        char == '!' && i + 1 < to && text[i + 1] == '[') {
      final image = char == '!';
      final open = image ? i + 2 : i + 1;
      if (_labelEnd(text, open, to, image: image) case final label?) {
        marks.add(
          MarkdownMark(
            image ? MarkdownMarkKind.image : MarkdownMarkKind.link,
            i,
            open,
            label.close,
            label.end,
          ),
        );
        // 链接文字自成一段，里外的强调不互相配对。
        _inline(text, open, label.close, marks, inLink: true);
        i = label.end;
        continue;
      }
    }
    i++;
  }
}

int _runEnd(String text, int from, int to) {
  var end = from;
  while (end < to && text[end] == text[from]) {
    end++;
  }
  return end;
}

/// 从 [from] 的反引号起，到配对的反引号之后；没有配对时为 -1。
int _codeEnd(String text, int from, int to) {
  final ticks = _runEnd(text, from, to) - from;
  for (var i = from + ticks; i < to;) {
    if (text[i] != '`') {
      i++;
      continue;
    }
    final end = _runEnd(text, i, to);
    if (end - i == ticks) return end;
    i = end;
  }
  return -1;
}

/// 链接文字从 [from] 开始，它在哪里收尾、整个链接在哪里结束。
({int close, int end})? _labelEnd(
  String text,
  int from,
  int to, {
  required bool image,
}) {
  final nested = <bool>[];
  for (var i = from; i < to; i++) {
    switch (text[i]) {
      case r'\':
        i++;
      case '`':
        final end = _codeEnd(text, i, to);
        i = (end >= 0 ? end : _runEnd(text, i, to)) - 1;
      case '[':
        nested.add(i > from && text[i - 1] == '!');
      case ']':
        final end = _linkEnd(text, i + 1, to);
        if (nested.isEmpty) return end < 0 ? null : (close: i, end: end);
        // 链接不能套链接：里面那个成立，外面的就不是。
        if (!nested.removeLast() && end >= 0 && !image) return null;
    }
  }
  return null;
}

void _close(_Run closer, List<_Run> runs, List<MarkdownMark> marks) {
  while (closer.length > 0) {
    var at = runs.length - 1;
    while (at >= 0 && !_pairs(runs[at], closer)) {
      at--;
    }
    if (at < 0) return;
    final opener = runs[at];
    runs.length = at + 1;
    final width = closer.char == '~'
        ? closer.length
        : closer.length >= 2 && opener.length >= 2
        ? 2
        : 1;
    marks.add(
      MarkdownMark(
        closer.char == '~'
            ? MarkdownMarkKind.strike
            : width == 2
            ? MarkdownMarkKind.strong
            : MarkdownMarkKind.emphasis,
        opener.start + opener.length - width,
        opener.start + opener.length,
        closer.start,
        closer.start + width,
      ),
    );
    opener.length -= width;
    closer.start += width;
    closer.length -= width;
    if (opener.length == 0) runs.removeLast();
  }
}

bool _pairs(_Run opener, _Run closer) {
  if (opener.char != closer.char) return false;
  if (closer.char == '~') {
    return opener.length == closer.length && closer.length <= 2;
  }
  // CommonMark 的“三的倍数”规则。
  return !((opener.closes || closer.opens) &&
      (opener.length + closer.length) % 3 == 0 &&
      (opener.length % 3 != 0 || closer.length % 3 != 0));
}

/// `(目标 "标题")` 结束的位置；不是链接时为 -1。
int _linkEnd(String text, int from, int to) {
  if (from >= to || text[from] != '(') return -1;
  var depth = 0;
  for (var i = from; i < to; i++) {
    switch (text[i]) {
      case r'\':
        i++;
      case '(':
        depth++;
      case ')':
        if (--depth == 0) {
          return _targetRe.hasMatch(text.substring(from + 1, i)) ? i + 1 : -1;
        }
    }
  }
  return -1;
}

final _targetRe = RegExp(
  r'''^\s*(?:<[^<>]*>|[^\s<]*)(?:\s+(?:"[^"]*"|'[^']*'|\([^()]*\)))?\s*$''',
);

/// 链接目标：`](` 和标题之间的那一段。
String markdownTarget(String text, MarkdownMark link) {
  final inner = text.substring(link.close + 2, link.end - 1).trim();
  if (inner.startsWith('<')) return inner.substring(1, inner.indexOf('>'));
  return inner.split(RegExp(r'\s')).first;
}
