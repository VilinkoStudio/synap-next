/// 无损的顶层 Markdown 分块工具。
///
/// 核心不变量：对任意输入 `source`，`joinMarkdownBlocks(splitMarkdownBlocks(source)) == source`。
/// 非聚焦块交给 AST 渲染器显示；聚焦块直接编辑原始 Markdown，切出或保存时无损还原，
/// 不洗掉空行、缩进、代码块语言或用户/AI 写好的任何符号。
library;

enum MarkdownBlockKind {
  heading,
  paragraph,
  codeFence,
  blockquote,
  list,
  table,
  thematicBreak,
}

class MarkdownBlock {
  const MarkdownBlock({
    required this.id,
    required this.kind,
    required this.text,
    this.after = '',
  });

  /// 稳定 ID，保证编辑期间 `TextEditingController` 与 `FocusNode` 不会丢失。
  final int id;
  final MarkdownBlockKind kind;
  final String text;

  /// 该块之后紧跟的原始分隔符（通常为 `'\n\n'`、紧排时的 `'\n'`，或文末 `''` / `'\n'`）。
  final String after;

  MarkdownBlock copyWith({
    int? id,
    MarkdownBlockKind? kind,
    String? text,
    String? after,
  }) => MarkdownBlock(
    id: id ?? this.id,
    kind: kind ?? this.kind,
    text: text ?? this.text,
    after: after ?? this.after,
  );
}

final _fenceOpenRe = RegExp(r'^ {0,3}(`{3,}|~{3,})');
final _headingRe = RegExp(r'^ {0,3}#{1,6}(?:\s|$)');
final _thematicBreakRe = RegExp(r'^ {0,3}(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$');
final _blockquoteRe = RegExp(r'^ {0,3}>');
final _listItemRe = RegExp(r'^ {0,3}(?:[-*+]|\d+[.)])(?:\s+|$)');
final _tableDelimRe = RegExp(
  r'^ {0,3}\|?(?:\s*:?-{1,}:?\s*\|)+\s*:?-{1,}:?\s*\|?\s*$',
);
final _taskCheckboxRe = RegExp(r'^(\s*(?:[-*+]|\d+[.)])\s+\[)([ xX])(\])');

/// 判断单行属于哪种块起始；空行返回 `null`。
bool isBlankMarkdownLine(String line) => line.trim().isEmpty;

/// 根据块的原始文本推断其类型（用于实时更新样式与键盘行为）。
MarkdownBlockKind classifyMarkdownBlock(String text) {
  final firstLine = text.split('\n').first;
  if (_fenceOpenRe.hasMatch(firstLine)) return MarkdownBlockKind.codeFence;
  if (_headingRe.hasMatch(firstLine) && !text.contains('\n')) {
    return MarkdownBlockKind.heading;
  }
  if (_thematicBreakRe.hasMatch(firstLine) && !text.contains('\n')) {
    return MarkdownBlockKind.thematicBreak;
  }
  if (_blockquoteRe.hasMatch(firstLine)) return MarkdownBlockKind.blockquote;
  if (_listItemRe.hasMatch(firstLine)) return MarkdownBlockKind.list;
  final lines = text.split('\n');
  if (lines.length >= 2 &&
      lines[0].contains('|') &&
      _tableDelimRe.hasMatch(lines[1])) {
    return MarkdownBlockKind.table;
  }
  return MarkdownBlockKind.paragraph;
}

/// 检查是否是 `closing` 围栏行。
bool _isClosingFence(String line, String markerChar, int minLen) {
  final trimmed = line.replaceFirst(RegExp(r'^ {0,3}'), '');
  if (trimmed.length < minLen) return false;
  var count = 0;
  while (count < trimmed.length && trimmed[count] == markerChar) {
    count++;
  }
  if (count < minLen) return false;
  return trimmed.substring(count).trim().isEmpty;
}

/// 检查一行列表是否是紧跟的续行（缩进或嵌套项）。
bool _isListContinuation(String line) {
  if (_listItemRe.hasMatch(line)) return true;
  if (line.startsWith('  ') || line.startsWith('\t')) return true;
  return false;
}

/// 把任意 Markdown 文本无损拆成顶层块序列。
///
/// 如果文档为空，返回单个空段落块；如果文档开头有空行，保留在前导块中以免丢失。
List<MarkdownBlock> splitMarkdownBlocks(
  String source, {
  int Function()? nextId,
}) {
  var seq = 0;
  int allocId() => nextId != null ? nextId() : ++seq;

  if (source.isEmpty) {
    return [
      MarkdownBlock(id: allocId(), kind: MarkdownBlockKind.paragraph, text: ''),
    ];
  }

  // 把原文切成带行尾的切片，确保每字节无损拼接。
  final lines = <String>[];
  final lineEnds = <String>[];
  var pos = 0;
  while (pos < source.length) {
    final nl = source.indexOf('\n', pos);
    if (nl == -1) {
      lines.add(source.substring(pos));
      lineEnds.add('');
      break;
    }
    if (nl > pos && source[nl - 1] == '\r') {
      lines.add(source.substring(pos, nl - 1));
      lineEnds.add('\r\n');
    } else {
      lines.add(source.substring(pos, nl));
      lineEnds.add('\n');
    }
    pos = nl + 1;
  }

  String sliceText(int start, int endInclusive) {
    final buf = StringBuffer();
    for (var i = start; i <= endInclusive; i++) {
      buf.write(lines[i]);
      if (i < endInclusive) buf.write(lineEnds[i]);
    }
    return buf.toString();
  }

  String sliceBlanks(int start, int endExclusive) {
    final buf = StringBuffer();
    for (var i = start; i < endExclusive; i++) {
      buf.write(lines[i]);
      buf.write(lineEnds[i]);
    }
    return buf.toString();
  }

  final result = <MarkdownBlock>[];
  var i = 0;
  // 若全文以空行开头，把它们折叠进第一块（或独立空白段落）。
  if (isBlankMarkdownLine(lines[0])) {
    var j = 0;
    while (j < lines.length && isBlankMarkdownLine(lines[j])) {
      j++;
    }
    if (j == lines.length) {
      return [
        MarkdownBlock(
          id: allocId(),
          kind: MarkdownBlockKind.paragraph,
          text: source,
        ),
      ];
    }
    result.add(
      MarkdownBlock(
        id: allocId(),
        kind: MarkdownBlockKind.paragraph,
        text: '',
        after: sliceBlanks(0, j),
      ),
    );
    i = j;
  }

  while (i < lines.length) {
    final line = lines[i];
    final start = i;
    MarkdownBlockKind kind;

    final fenceMatch = _fenceOpenRe.firstMatch(line);
    if (fenceMatch != null) {
      kind = MarkdownBlockKind.codeFence;
      final marker = fenceMatch.group(1)!;
      final ch = marker[0];
      final minLen = marker.length;
      i++;
      while (i < lines.length) {
        if (_isClosingFence(lines[i], ch, minLen)) {
          i++;
          break;
        }
        i++;
      }
    } else if (_headingRe.hasMatch(line)) {
      kind = MarkdownBlockKind.heading;
      i++;
    } else if (_thematicBreakRe.hasMatch(line)) {
      kind = MarkdownBlockKind.thematicBreak;
      i++;
    } else if (_blockquoteRe.hasMatch(line)) {
      kind = MarkdownBlockKind.blockquote;
      i++;
      while (i < lines.length && _blockquoteRe.hasMatch(lines[i])) {
        i++;
      }
    } else if (i + 1 < lines.length &&
        line.contains('|') &&
        _tableDelimRe.hasMatch(lines[i + 1])) {
      kind = MarkdownBlockKind.table;
      i += 2;
      while (i < lines.length &&
          !isBlankMarkdownLine(lines[i]) &&
          lines[i].contains('|')) {
        i++;
      }
    } else if (_listItemRe.hasMatch(line)) {
      kind = MarkdownBlockKind.list;
      i++;
      while (i < lines.length) {
        if (isBlankMarkdownLine(lines[i])) {
          // 只有空行后紧跟缩进或同类列表项时才归入同一松散列表。
          var look = i;
          while (look < lines.length && isBlankMarkdownLine(lines[look])) {
            look++;
          }
          if (look < lines.length && _listItemRe.hasMatch(lines[look])) {
            i = look;
            continue;
          }
          break;
        }
        if (_isListContinuation(lines[i])) {
          i++;
        } else {
          break;
        }
      }
    } else {
      kind = MarkdownBlockKind.paragraph;
      i++;
      while (i < lines.length && !isBlankMarkdownLine(lines[i])) {
        if (_fenceOpenRe.hasMatch(lines[i]) ||
            _headingRe.hasMatch(lines[i]) ||
            _thematicBreakRe.hasMatch(lines[i]) ||
            _blockquoteRe.hasMatch(lines[i]) ||
            _listItemRe.hasMatch(lines[i])) {
          break;
        }
        if (i + 1 < lines.length &&
            lines[i].contains('|') &&
            _tableDelimRe.hasMatch(lines[i + 1])) {
          break;
        }
        i++;
      }
    }

    final endInclusive = i - 1;
    final text = sliceText(start, endInclusive);
    final trailingEnd = lineEnds[endInclusive];

    // 收集该块之后紧跟的空行作为分隔符。
    final blankStart = i;
    while (i < lines.length && isBlankMarkdownLine(lines[i])) {
      i++;
    }
    final after = '$trailingEnd${sliceBlanks(blankStart, i)}';
    result.add(
      MarkdownBlock(id: allocId(), kind: kind, text: text, after: after),
    );
  }

  return result;
}

/// 将块序列无损拼回原始 Markdown。
String joinMarkdownBlocks(List<MarkdownBlock> blocks) {
  final buf = StringBuffer();
  for (final b in blocks) {
    buf.write(b.text);
    buf.write(b.after);
  }
  return buf.toString();
}

/// 在列表块（或整篇文本）中切换第 `taskIndex` 个 GFM 任务复选框（从 0 开始）。
/// 找不到则返回原文本。
String toggleMarkdownTaskAt(String source, int taskIndex) {
  var current = 0;
  final lines = source.split('\n');
  var inFence = false;
  var fenceChar = '';
  var fenceLen = 0;
  for (var i = 0; i < lines.length; i++) {
    final line = lines[i];
    if (!inFence) {
      final open = _fenceOpenRe.firstMatch(line);
      if (open != null) {
        final marker = open.group(1)!;
        inFence = true;
        fenceChar = marker[0];
        fenceLen = marker.length;
        continue;
      }
    } else {
      if (_isClosingFence(line, fenceChar, fenceLen)) {
        inFence = false;
      }
      continue;
    }
    final m = _taskCheckboxRe.firstMatch(line);
    if (m == null) continue;
    if (current == taskIndex) {
      final checked = m.group(2)!.toLowerCase() == 'x';
      lines[i] = line.replaceRange(
        m.start + m.group(1)!.length,
        m.start + m.group(1)!.length + 1,
        checked ? ' ' : 'x',
      );
      return lines.join('\n');
    }
    current++;
  }
  return source;
}

/// 计算一段文本中任务复选框的数量（跳过围栏代码块）。
int countMarkdownTasks(String source) {
  var count = 0;
  var inFence = false;
  var fenceChar = '';
  var fenceLen = 0;
  for (final line in source.split('\n')) {
    if (!inFence) {
      final open = _fenceOpenRe.firstMatch(line);
      if (open != null) {
        final marker = open.group(1)!;
        inFence = true;
        fenceChar = marker[0];
        fenceLen = marker.length;
        continue;
      }
    } else {
      if (_isClosingFence(line, fenceChar, fenceLen)) inFence = false;
      continue;
    }
    if (_taskCheckboxRe.hasMatch(line)) count++;
  }
  return count;
}
