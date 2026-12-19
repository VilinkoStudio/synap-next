import 'package:flutter/material.dart';

import '../synap_tokens.dart';

/// 实时行内 Markdown 样式控制器（Typora / Obsidian Live Preview 风格）。
///
/// 关键约束：**绝对不增删任何字符**，确保光标偏移、选区、复制粘贴与中文 IME
/// 组合态（`composing`）100% 精确对齐。
class MarkdownInlineEditingController extends TextEditingController {
  MarkdownInlineEditingController({super.text, this.tokens});

  SynapTokens? tokens;

  static final _headingRe = RegExp(r'^( {0,3}(#{1,6})([ \t]+|$))(.*)$');
  static final _fenceRe = RegExp(r'^ {0,3}(`{3,}|~{3,})(.*)$');
  static final _quoteRe = RegExp(r'^( {0,3}>[ \t]?)(.*)$');
  static final _taskRe = RegExp(r'^(\s*(?:[-*+]|\d+[.)])[ \t]+\[[ xX]\][ \t]?)(.*)$');
  static final _listRe = RegExp(r'^(\s*(?:[-*+]|\d+[.)])[ \t]+)(.*)$');
  static final _ruleRe = RegExp(r'^ {0,3}(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$');

  // 按优先级匹配行内语法：行内代码 > 粗斜体 > 粗体 > 斜体 > 删除线 > 链接
  static final _inlineRe = RegExp(
    r'(`[^`\n]+`)'
    r'|(\*\*\*[^*\n]+\*\*\*)'
    r'|(\*\*[^*\n]+\*\*|__[^_\n]+__)'
    r'|(\*[^*\n]+\*|_[^_\n]+_)'
    r'|(~~[^~\n]+~~)'
    r'|(\[[^\]\n]+\]\([^)\n]+\))',
  );

  @override
  TextSpan buildTextSpan({
    required BuildContext context,
    TextStyle? style,
    required bool withComposing,
  }) {
    final t = tokens ?? Theme.of(context).extension<SynapTokens>();
    final base = style ?? t?.textStyle(SynapTextRole.body) ?? const TextStyle();
    if (t == null || text.isEmpty) {
      return super.buildTextSpan(
        context: context,
        style: style,
        withComposing: withComposing,
      );
    }

    // 正在使用中文/日文输入法组合时，保留底层组合下划线，避免干扰候选窗。
    final composing = withComposing && value.composing.isValid && !value.composing.isCollapsed
        ? value.composing
        : null;

    final muted = base.copyWith(color: t.textMuted);
    final children = <InlineSpan>[];
    final lines = text.split('\n');
    var inFence = false;
    var fenceChar = '';
    var fenceLen = 0;
    var offset = 0;

    for (var i = 0; i < lines.length; i++) {
      if (i > 0) {
        children.add(TextSpan(text: '\n', style: base));
        offset++;
      }
      final line = lines[i];
      final lineStart = offset;
      offset += line.length;

      final fenceMatch = _fenceRe.firstMatch(line);
      if (fenceMatch != null) {
        final marker = fenceMatch.group(1)!;
        if (!inFence) {
          inFence = true;
          fenceChar = marker[0];
          fenceLen = marker.length;
        } else if (marker[0] == fenceChar &&
            marker.length >= fenceLen &&
            fenceMatch.group(2)!.trim().isEmpty) {
          inFence = false;
        }
        children.add(
          _withComposing(
            line,
            lineStart,
            base.copyWith(
              fontFamily: 'monospace',
              fontSize: (base.fontSize ?? 14.5) - 1,
              color: t.textMuted,
              backgroundColor: t.surfaceSubtleBg,
            ),
            composing,
          ),
        );
        continue;
      }

      if (inFence) {
        children.add(
          _withComposing(
            line,
            lineStart,
            base.copyWith(
              fontFamily: 'monospace',
              fontSize: (base.fontSize ?? 14.5) - 1.5,
              color: t.textPrimary,
              backgroundColor: t.surfaceSubtleBg,
            ),
            composing,
          ),
        );
        continue;
      }

      if (_ruleRe.hasMatch(line)) {
        children.add(_withComposing(line, lineStart, muted, composing));
        continue;
      }

      final heading = _headingRe.firstMatch(line);
      if (heading != null) {
        final prefix = heading.group(1)!;
        final level = heading.group(2)!.length;
        final rest = heading.group(4)!;
        final headingSize = switch (level) {
          1 => 24.0,
          2 => 20.0,
          3 => 17.5,
          4 => 16.0,
          _ => 15.0,
        };
        final hStyle = base.copyWith(
          fontSize: headingSize,
          fontWeight: FontWeight.w700,
          height: 1.35,
          letterSpacing: level <= 2 ? -0.3 : -0.1,
        );
        children.add(
          _withComposing(
            prefix,
            lineStart,
            hStyle.copyWith(color: t.textMuted.withValues(alpha: 0.7), fontWeight: FontWeight.w400),
            composing,
          ),
        );
        children.addAll(
          _styleInline(rest, lineStart + prefix.length, hStyle, t, composing),
        );
        continue;
      }

      final quote = _quoteRe.firstMatch(line);
      if (quote != null) {
        final prefix = quote.group(1)!;
        final rest = quote.group(2)!;
        children.add(
          _withComposing(
            prefix,
            lineStart,
            base.copyWith(color: t.accent, fontWeight: FontWeight.w600),
            composing,
          ),
        );
        children.addAll(
          _styleInline(
            rest,
            lineStart + prefix.length,
            base.copyWith(color: t.textSecondary),
            t,
            composing,
          ),
        );
        continue;
      }

      final task = _taskRe.firstMatch(line);
      if (task != null) {
        final prefix = task.group(1)!;
        final rest = task.group(2)!;
        final done = prefix.contains('[x]') || prefix.contains('[X]');
        children.add(
          _withComposing(
            prefix,
            lineStart,
            base.copyWith(
              color: done ? t.ok : t.accent,
              fontFamily: 'monospace',
              fontSize: (base.fontSize ?? 14.5) - 1,
            ),
            composing,
          ),
        );
        children.addAll(
          _styleInline(
            rest,
            lineStart + prefix.length,
            done
                ? base.copyWith(
                    color: t.textMuted,
                    decoration: TextDecoration.lineThrough,
                  )
                : base,
            t,
            composing,
          ),
        );
        continue;
      }

      final list = _listRe.firstMatch(line);
      if (list != null) {
        final prefix = list.group(1)!;
        final rest = list.group(2)!;
        children.add(
          _withComposing(
            prefix,
            lineStart,
            base.copyWith(color: t.accent, fontWeight: FontWeight.w600),
            composing,
          ),
        );
        children.addAll(
          _styleInline(rest, lineStart + prefix.length, base, t, composing),
        );
        continue;
      }

      children.addAll(_styleInline(line, lineStart, base, t, composing));
    }

    return TextSpan(style: base, children: children);
  }

  List<InlineSpan> _styleInline(
    String segment,
    int segmentStart,
    TextStyle base,
    SynapTokens t,
    TextRange? composing,
  ) {
    if (segment.isEmpty) return const [];
    final spans = <InlineSpan>[];
    final markerStyle = base.copyWith(
      color: t.textMuted.withValues(alpha: 0.72),
      fontWeight: FontWeight.w400,
    );
    var pos = 0;

    for (final m in _inlineRe.allMatches(segment)) {
      if (m.start > pos) {
        spans.add(
          _withComposing(
            segment.substring(pos, m.start),
            segmentStart + pos,
            base,
            composing,
          ),
        );
      }
      final raw = m.group(0)!;
      final abs = segmentStart + m.start;

      if (m.group(1) != null) {
        // `code`
        final codeStyle = base.copyWith(
          fontFamily: 'monospace',
          fontSize: (base.fontSize ?? 14.5) - 1.5,
          backgroundColor: t.surfaceSubtleBg,
        );
        spans.add(_withComposing('`', abs, markerStyle.copyWith(backgroundColor: t.surfaceSubtleBg), composing));
        spans.add(_withComposing(raw.substring(1, raw.length - 1), abs + 1, codeStyle, composing));
        spans.add(_withComposing('`', abs + raw.length - 1, markerStyle.copyWith(backgroundColor: t.surfaceSubtleBg), composing));
      } else if (m.group(2) != null) {
        // ***bold italic***
        spans.add(_withComposing(raw.substring(0, 3), abs, markerStyle, composing));
        spans.add(
          _withComposing(
            raw.substring(3, raw.length - 3),
            abs + 3,
            base.copyWith(fontWeight: FontWeight.w700, fontStyle: FontStyle.italic),
            composing,
          ),
        );
        spans.add(_withComposing(raw.substring(raw.length - 3), abs + raw.length - 3, markerStyle, composing));
      } else if (m.group(3) != null) {
        // **bold** / __bold__
        spans.add(_withComposing(raw.substring(0, 2), abs, markerStyle, composing));
        spans.add(
          _withComposing(
            raw.substring(2, raw.length - 2),
            abs + 2,
            base.copyWith(fontWeight: FontWeight.w700),
            composing,
          ),
        );
        spans.add(_withComposing(raw.substring(raw.length - 2), abs + raw.length - 2, markerStyle, composing));
      } else if (m.group(4) != null) {
        // *italic* / _italic_
        spans.add(_withComposing(raw.substring(0, 1), abs, markerStyle, composing));
        spans.add(
          _withComposing(
            raw.substring(1, raw.length - 1),
            abs + 1,
            base.copyWith(fontStyle: FontStyle.italic),
            composing,
          ),
        );
        spans.add(_withComposing(raw.substring(raw.length - 1), abs + raw.length - 1, markerStyle, composing));
      } else if (m.group(5) != null) {
        // ~~strike~~
        spans.add(_withComposing(raw.substring(0, 2), abs, markerStyle, composing));
        spans.add(
          _withComposing(
            raw.substring(2, raw.length - 2),
            abs + 2,
            base.copyWith(decoration: TextDecoration.lineThrough, color: t.textMuted),
            composing,
          ),
        );
        spans.add(_withComposing(raw.substring(raw.length - 2), abs + raw.length - 2, markerStyle, composing));
      } else if (m.group(6) != null) {
        // [label](url)
        final split = raw.indexOf('](');
        final label = raw.substring(1, split);
        final url = raw.substring(split + 2, raw.length - 1);
        spans.add(_withComposing('[', abs, markerStyle, composing));
        spans.add(
          _withComposing(
            label,
            abs + 1,
            base.copyWith(
              color: t.accent,
              decoration: TextDecoration.underline,
              decorationColor: t.accent.withValues(alpha: 0.45),
            ),
            composing,
          ),
        );
        spans.add(_withComposing(']($url)', abs + 1 + label.length, markerStyle, composing));
      }
      pos = m.end;
    }

    if (pos < segment.length) {
      spans.add(
        _withComposing(segment.substring(pos), segmentStart + pos, base, composing),
      );
    }
    return spans;
  }

  InlineSpan _withComposing(
    String piece,
    int absStart,
    TextStyle style,
    TextRange? composing,
  ) {
    if (composing == null || piece.isEmpty) {
      return TextSpan(text: piece, style: style);
    }
    final absEnd = absStart + piece.length;
    if (composing.end <= absStart || composing.start >= absEnd) {
      return TextSpan(text: piece, style: style);
    }
    final localStart = (composing.start - absStart).clamp(0, piece.length);
    final localEnd = (composing.end - absStart).clamp(0, piece.length);
    return TextSpan(
      children: [
        if (localStart > 0)
          TextSpan(text: piece.substring(0, localStart), style: style),
        TextSpan(
          text: piece.substring(localStart, localEnd),
          style: style.copyWith(decoration: TextDecoration.underline),
        ),
        if (localEnd < piece.length)
          TextSpan(text: piece.substring(localEnd), style: style),
      ],
    );
  }
}
