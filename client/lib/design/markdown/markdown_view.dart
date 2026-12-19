import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:markdown/markdown.dart' as md;

import '../synap_tokens.dart';

/// 宿主统一的安全 Markdown 渲染器（011 §3）。
///
/// 遵循三条边界：
/// - 仅使用 `package:markdown` 的 AST（CommonMark + GFM），不执行或解释 HTML；
/// - 仅对 `http` / `https` / `mailto` 链接响应点击（默认复制链接并提示，零额外原生插件）；
/// - 不把裸 UUID 自动识别成引用链接。
class SynapMarkdownView extends StatelessWidget {
  const SynapMarkdownView({
    super.key,
    required this.data,
    this.selectable = false,
    this.onSelectionChanged,
    this.compact = false,
    this.maxLines,
    this.baseStyle,
    this.onToggleTask,
    this.blockSpacing = 10,
  });

  final String data;
  final bool selectable;
  final ValueChanged<String>? onSelectionChanged;

  /// 紧凑摘要模式：用于卡片/列表预览，扁平化块级样式并限制行数。
  final bool compact;
  final int? maxLines;
  final TextStyle? baseStyle;

  /// 传入后，渲染出的 GFM 任务复选框可点击切换；回调参数为全文第 `index` 个任务（从 0 开始）。
  final ValueChanged<int>? onToggleTask;
  final double blockSpacing;

  static final md.Document _doc = md.Document(
    extensionSet: md.ExtensionSet.gitHubFlavored,
    encodeHtml: false,
  );

  List<md.Node> _parse(String source) {
    final lines = source.replaceAll('\r\n', '\n').split('\n');
    return _doc.parseLines(lines);
  }

  @override
  Widget build(BuildContext context) {
    if (data.isEmpty) return const SizedBox.shrink();
    final t = SynapTokens.of(context);
    final base =
        baseStyle ?? t.textStyle(SynapTextRole.body).copyWith(height: 1.7);

    final nodes = _parse(data);
    if (compact) {
      return _CompactMarkdownText(
        nodes: nodes,
        baseStyle: base,
        tokens: t,
        maxLines: maxLines,
      );
    }

    final taskCounter = _TaskCounter();
    final children = _renderBlocks(
      context,
      nodes,
      base,
      t,
      taskCounter,
      onToggleTask,
      blockSpacing,
    );
    if (children.isEmpty) return const SizedBox.shrink();

    final content = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: children,
    );

    if (!selectable) return content;
    return SelectionArea(
      onSelectionChanged: onSelectionChanged == null
          ? null
          : (selected) => onSelectionChanged!(selected?.plainText.trim() ?? ''),
      child: content,
    );
  }
}

class _TaskCounter {
  int next = 0;
}

class _CompactMarkdownText extends StatelessWidget {
  const _CompactMarkdownText({
    required this.nodes,
    required this.baseStyle,
    required this.tokens,
    this.maxLines,
  });

  final List<md.Node> nodes;
  final TextStyle baseStyle;
  final SynapTokens tokens;
  final int? maxLines;

  @override
  Widget build(BuildContext context) {
    final spans = <InlineSpan>[];
    for (var i = 0; i < nodes.length; i++) {
      if (i > 0) spans.add(const TextSpan(text: '\n'));
      _flattenCompact(nodes[i], baseStyle, tokens, spans);
    }
    return Text.rich(
      TextSpan(style: baseStyle, children: spans),
      maxLines: maxLines,
      overflow: maxLines == null ? TextOverflow.visible : TextOverflow.ellipsis,
    );
  }

  void _flattenCompact(
    md.Node node,
    TextStyle style,
    SynapTokens t,
    List<InlineSpan> out,
  ) {
    if (node is md.Text) {
      out.add(TextSpan(text: node.text, style: style));
      return;
    }
    if (node is md.UnparsedContent) {
      out.add(TextSpan(text: node.textContent, style: style));
      return;
    }
    if (node is! md.Element) return;
    switch (node.tag) {
      case 'h1':
      case 'h2':
      case 'h3':
      case 'h4':
      case 'h5':
      case 'h6':
        _flattenChildren(
          node.children,
          style.copyWith(fontWeight: FontWeight.w600),
          t,
          out,
        );
      case 'strong':
        _flattenChildren(
          node.children,
          style.copyWith(fontWeight: FontWeight.w600),
          t,
          out,
        );
      case 'em':
        _flattenChildren(
          node.children,
          style.copyWith(fontStyle: FontStyle.italic),
          t,
          out,
        );
      case 'del':
        _flattenChildren(
          node.children,
          style.copyWith(
            decoration: TextDecoration.lineThrough,
            color: t.textMuted,
          ),
          t,
          out,
        );
      case 'code':
        out.add(
          TextSpan(
            text: node.textContent.trimRight(),
            style: style.copyWith(
              fontFamily: 'monospace',
              fontSize: (style.fontSize ?? 14) - 1.5,
              backgroundColor: t.surfaceSubtleBg,
            ),
          ),
        );
      case 'pre':
        final text = node.textContent.trimRight().replaceAll('\n', ' ');
        out.add(
          TextSpan(
            text: text,
            style: style.copyWith(
              fontFamily: 'monospace',
              fontSize: (style.fontSize ?? 14) - 1.5,
              color: t.textSecondary,
              backgroundColor: t.surfaceSubtleBg,
            ),
          ),
        );
      case 'a':
        _flattenChildren(
          node.children,
          style.copyWith(color: t.accent),
          t,
          out,
        );
      case 'input':
        if (node.attributes['type'] == 'checkbox') {
          final checked = node.attributes.containsKey('checked');
          out.add(
            TextSpan(
              text: checked ? '☑ ' : '☐ ',
              style: style.copyWith(color: checked ? t.ok : t.textMuted),
            ),
          );
        }
      case 'ul':
      case 'ol':
        final items = node.children ?? const [];
        for (var i = 0; i < items.length; i++) {
          if (i > 0) out.add(const TextSpan(text: ' · '));
          final item = items[i];
          if (item is md.Element && !_isTaskItem(item)) {
            out.add(
              TextSpan(
                text: node.tag == 'ol' ? '${i + 1}. ' : '• ',
                style: style.copyWith(color: t.textMuted),
              ),
            );
          }
          _flattenCompact(item, style, t, out);
        }
      case 'blockquote':
        out.add(TextSpan(text: '❝ ', style: style.copyWith(color: t.textMuted)));
        _flattenChildren(
          node.children,
          style.copyWith(color: t.textSecondary),
          t,
          out,
        );
      case 'hr':
        out.add(TextSpan(text: '—', style: style.copyWith(color: t.textMuted)));
      case 'br':
        out.add(const TextSpan(text: ' '));
      default:
        _flattenChildren(node.children, style, t, out);
    }
  }

  void _flattenChildren(
    List<md.Node>? children,
    TextStyle style,
    SynapTokens t,
    List<InlineSpan> out,
  ) {
    if (children == null) return;
    for (final c in children) {
      _flattenCompact(c, style, t, out);
    }
  }
}

bool _isTaskItem(md.Element li) {
  final first = li.children?.firstOrNull;
  return first is md.Element &&
      first.tag == 'input' &&
      first.attributes['type'] == 'checkbox';
}

bool _isSafeUrl(String? raw) {
  if (raw == null || raw.isEmpty) return false;
  final uri = Uri.tryParse(raw.trim());
  if (uri == null) return false;
  final scheme = uri.scheme.toLowerCase();
  return scheme == 'http' || scheme == 'https' || scheme == 'mailto';
}

void _copyLink(BuildContext context, String url) {
  Clipboard.setData(ClipboardData(text: url));
  ScaffoldMessenger.maybeOf(context)?.showSnackBar(
    SnackBar(
      behavior: SnackBarBehavior.floating,
      content: Text('已复制链接：$url'),
      duration: const Duration(seconds: 2),
    ),
  );
}

List<Widget> _renderBlocks(
  BuildContext context,
  List<md.Node> nodes,
  TextStyle base,
  SynapTokens t,
  _TaskCounter taskCounter,
  ValueChanged<int>? onToggleTask,
  double spacing,
) {
  final widgets = <Widget>[];
  for (final node in nodes) {
    final w = _renderBlock(context, node, base, t, taskCounter, onToggleTask);
    if (w == null) continue;
    if (widgets.isNotEmpty) widgets.add(SizedBox(height: spacing));
    widgets.add(w);
  }
  return widgets;
}

Widget? _renderBlock(
  BuildContext context,
  md.Node node,
  TextStyle base,
  SynapTokens t,
  _TaskCounter taskCounter,
  ValueChanged<int>? onToggleTask,
) {
  if (node is md.Text) {
    final trimmed = node.text.trim();
    if (trimmed.isEmpty) return null;
    return Text(trimmed, style: base);
  }
  if (node is md.UnparsedContent) {
    final trimmed = node.textContent.trim();
    if (trimmed.isEmpty) return null;
    return Text(trimmed, style: base);
  }
  if (node is! md.Element) return null;

  switch (node.tag) {
    case 'h1':
    case 'h2':
    case 'h3':
    case 'h4':
    case 'h5':
    case 'h6':
      final level = int.parse(node.tag.substring(1));
      final size = switch (level) {
        1 => 24.0,
        2 => 20.0,
        3 => 17.5,
        4 => 15.5,
        _ => 14.5,
      };
      final hStyle = base.copyWith(
        fontSize: size,
        fontWeight: FontWeight.w700,
        height: 1.32,
        letterSpacing: level <= 2 ? -0.3 : -0.1,
        color: level == 6 ? t.textSecondary : t.textPrimary,
      );
      return Padding(
        padding: EdgeInsets.only(top: level <= 2 ? 4 : 2),
        child: _buildInlineText(context, node.children ?? const [], hStyle, t),
      );

    case 'p':
      final children = node.children ?? const [];
      if (children.isEmpty) return null;
      return _buildInlineText(context, children, base, t);

    case 'pre':
      final codeEl = (node.children ?? const [])
          .whereType<md.Element>()
          .where((e) => e.tag == 'code')
          .firstOrNull;
      final cls = codeEl?.attributes['class'] ?? '';
      final lang = cls.startsWith('language-')
          ? cls.substring('language-'.length).trim()
          : '';
      final raw = (codeEl ?? node).textContent;
      final code = raw.endsWith('\n') ? raw.substring(0, raw.length - 1) : raw;
      return _CodeBlock(code: code, language: lang, tokens: t);

    case 'blockquote':
      final inner = _renderBlocks(
        context,
        node.children ?? const [],
        base.copyWith(color: t.textSecondary),
        t,
        taskCounter,
        onToggleTask,
        8,
      );
      return Container(
        decoration: BoxDecoration(
          border: Border(left: BorderSide(color: t.accent, width: 3)),
          color: t.surfaceSubtleBg.withValues(alpha: 0.45),
          borderRadius: BorderRadius.only(
            topRight: Radius.circular(t.controlRadius),
            bottomRight: Radius.circular(t.controlRadius),
          ),
        ),
        padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: inner,
        ),
      );

    case 'ul':
    case 'ol':
      return _renderList(
        context,
        node,
        base,
        t,
        taskCounter,
        onToggleTask,
        ordered: node.tag == 'ol',
      );

    case 'table':
      return _renderTable(context, node, base, t);

    case 'hr':
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Divider(height: 1, thickness: 1, color: t.border),
      );

    case 'img':
      final alt = node.attributes['alt'] ?? '';
      return _ImagePlaceholder(alt: alt, tokens: t);

    default:
      final children = node.children ?? const [];
      if (children.isEmpty) {
        final raw = node.textContent;
        return raw.trim().isEmpty ? null : Text(raw, style: base);
      }
      return _buildInlineText(context, children, base, t);
  }
}

Widget _renderList(
  BuildContext context,
  md.Element listNode,
  TextStyle base,
  SynapTokens t,
  _TaskCounter taskCounter,
  ValueChanged<int>? onToggleTask, {
  required bool ordered,
}) {
  final start = int.tryParse(listNode.attributes['start'] ?? '') ?? 1;
  final items = (listNode.children ?? const []).whereType<md.Element>().toList();
  final rows = <Widget>[];

  for (var i = 0; i < items.length; i++) {
    final item = items[i];
    if (rows.isNotEmpty) rows.add(const SizedBox(height: 6));

    final children = List<md.Node>.of(item.children ?? const []);
    final isTask = _isTaskItem(item);
    Widget marker;
    if (isTask) {
      final checkbox = children.removeAt(0) as md.Element;
      final checked = checkbox.attributes.containsKey('checked');
      final idx = taskCounter.next++;
      marker = Padding(
        padding: const EdgeInsets.only(top: 3),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: onToggleTask == null ? null : () => onToggleTask(idx),
          child: MouseRegion(
            cursor: onToggleTask == null
                ? MouseCursor.defer
                : SystemMouseCursors.click,
            child: Icon(
              checked
                  ? Icons.check_box_rounded
                  : Icons.check_box_outline_blank_rounded,
              size: 18,
              color: checked ? t.ok : t.textMuted,
            ),
          ),
        ),
      );
    } else if (ordered) {
      marker = Padding(
        padding: const EdgeInsets.only(top: 0),
        child: SizedBox(
          width: 22,
          child: Text(
            '${start + i}.',
            textAlign: TextAlign.right,
            style: base.copyWith(
              color: t.textMuted,
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
        ),
      );
    } else {
      marker = Padding(
        padding: const EdgeInsets.only(top: 9),
        child: Container(
          width: 5,
          height: 5,
          decoration: BoxDecoration(color: t.textMuted, shape: BoxShape.circle),
        ),
      );
    }

    // 分离内联内容与嵌套块级子元素（如子列表 / 代码块）。
    final inlineNodes = <md.Node>[];
    final blockNodes = <md.Node>[];
    for (final child in children) {
      if (child is md.Element &&
          const {
            'ul',
            'ol',
            'pre',
            'blockquote',
            'table',
            'hr',
            'h1',
            'h2',
            'h3',
            'h4',
            'h5',
            'h6',
          }.contains(child.tag)) {
        blockNodes.add(child);
      } else if (child is md.Element && child.tag == 'p') {
        if (blockNodes.isEmpty && inlineNodes.isEmpty) {
          inlineNodes.addAll(child.children ?? const []);
        } else {
          blockNodes.add(child);
        }
      } else {
        inlineNodes.add(child);
      }
    }

    final itemTextStyle = isTask && (item.children?.firstOrNull is md.Element)
        ? ((item.children!.first as md.Element).attributes.containsKey('checked')
            ? base.copyWith(
                color: t.textMuted,
                decoration: TextDecoration.lineThrough,
              )
            : base)
        : base;

    rows.add(
      Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: ordered ? 26 : 20,
            child: Align(
              alignment: ordered ? Alignment.topRight : Alignment.topCenter,
              child: marker,
            ),
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              mainAxisSize: MainAxisSize.min,
              children: [
                if (inlineNodes.isNotEmpty)
                  _buildInlineText(context, inlineNodes, itemTextStyle, t),
                if (blockNodes.isNotEmpty) ...[
                  if (inlineNodes.isNotEmpty) const SizedBox(height: 6),
                  ..._renderBlocks(
                    context,
                    blockNodes,
                    base,
                    t,
                    taskCounter,
                    onToggleTask,
                    6,
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }

  return Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    mainAxisSize: MainAxisSize.min,
    children: rows,
  );
}

Widget _renderTable(
  BuildContext context,
  md.Element tableNode,
  TextStyle base,
  SynapTokens t,
) {
  final headerRows = <md.Element>[];
  final bodyRows = <md.Element>[];
  for (final section in (tableNode.children ?? const []).whereType<md.Element>()) {
    if (section.tag == 'thead') {
      headerRows.addAll((section.children ?? const []).whereType<md.Element>());
    } else if (section.tag == 'tbody') {
      bodyRows.addAll((section.children ?? const []).whereType<md.Element>());
    } else if (section.tag == 'tr') {
      bodyRows.add(section);
    }
  }
  final allRows = [...headerRows, ...bodyRows];
  if (allRows.isEmpty) return const SizedBox.shrink();

  TextAlign alignOf(md.Element cell) => switch (cell.attributes['align']) {
    'center' => TextAlign.center,
    'right' => TextAlign.right,
    _ => TextAlign.left,
  };

  final columnCount = allRows
      .map((r) => (r.children ?? const []).whereType<md.Element>().length)
      .fold<int>(0, (a, b) => a > b ? a : b);
  if (columnCount == 0) return const SizedBox.shrink();

  Widget cellWidget(md.Element cell, {required bool isHeader}) {
    final style = isHeader
        ? base.copyWith(fontWeight: FontWeight.w600, fontSize: 13.5)
        : base.copyWith(fontSize: 13.5);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      child: _buildInlineText(
        context,
        cell.children ?? const [],
        style,
        t,
        textAlign: alignOf(cell),
      ),
    );
  }

  return SingleChildScrollView(
    scrollDirection: Axis.horizontal,
    child: ClipRRect(
      borderRadius: BorderRadius.circular(t.controlRadius),
      child: Container(
        decoration: BoxDecoration(
          border: Border.all(color: t.border, width: t.borderWidth),
          borderRadius: BorderRadius.circular(t.controlRadius),
        ),
        child: Table(
          defaultColumnWidth: const IntrinsicColumnWidth(),
          border: TableBorder.symmetric(
            inside: BorderSide(color: t.border, width: t.borderWidth),
          ),
          children: [
            for (final (rowIdx, row) in allRows.indexed)
              TableRow(
                decoration: BoxDecoration(
                  color: rowIdx < headerRows.length
                      ? t.surfaceSubtleBg
                      : (rowIdx - headerRows.length).isOdd
                      ? t.surfaceSubtleBg.withValues(alpha: 0.35)
                      : Colors.transparent,
                ),
                children: [
                  for (var c = 0; c < columnCount; c++)
                    c < (row.children ?? const []).length &&
                            row.children![c] is md.Element
                        ? cellWidget(
                            row.children![c] as md.Element,
                            isHeader: rowIdx < headerRows.length,
                          )
                        : const SizedBox.shrink(),
                ],
              ),
          ],
        ),
      ),
    ),
  );
}

Widget _buildInlineText(
  BuildContext context,
  List<md.Node> nodes,
  TextStyle style,
  SynapTokens t, {
  TextAlign textAlign = TextAlign.start,
}) {
  final spans = _buildInlineSpans(context, nodes, style, t);
  return Text.rich(
    TextSpan(style: style, children: spans),
    textAlign: textAlign,
  );
}

List<InlineSpan> _buildInlineSpans(
  BuildContext context,
  List<md.Node> nodes,
  TextStyle style,
  SynapTokens t,
) {
  final spans = <InlineSpan>[];
  for (final node in nodes) {
    if (node is md.Text) {
      spans.add(TextSpan(text: node.text, style: style));
    } else if (node is md.UnparsedContent) {
      spans.add(TextSpan(text: node.textContent, style: style));
    } else if (node is md.Element) {
      switch (node.tag) {
        case 'strong':
          spans.addAll(
            _buildInlineSpans(
              context,
              node.children ?? const [],
              style.copyWith(fontWeight: FontWeight.w700),
              t,
            ),
          );
        case 'em':
          spans.addAll(
            _buildInlineSpans(
              context,
              node.children ?? const [],
              style.copyWith(fontStyle: FontStyle.italic),
              t,
            ),
          );
        case 'del':
          spans.addAll(
            _buildInlineSpans(
              context,
              node.children ?? const [],
              style.copyWith(
                decoration: TextDecoration.lineThrough,
                color: t.textMuted,
              ),
              t,
            ),
          );
        case 'code':
          spans.add(
            WidgetSpan(
              alignment: PlaceholderAlignment.baseline,
              baseline: TextBaseline.alphabetic,
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
                decoration: BoxDecoration(
                  color: t.surfaceSubtleBg,
                  borderRadius: BorderRadius.circular(4),
                  border: Border.all(
                    color: t.border.withValues(alpha: 0.7),
                    width: 0.75,
                  ),
                ),
                child: Text(
                  node.textContent,
                  style: style.copyWith(
                    fontFamily: 'monospace',
                    fontSize: (style.fontSize ?? 14.5) - 1.5,
                    height: 1.35,
                  ),
                ),
              ),
            ),
          );
        case 'a':
          final href = node.attributes['href'];
          final safe = _isSafeUrl(href);
          final linkStyle = safe
              ? style.copyWith(
                  color: t.accent,
                  decoration: TextDecoration.underline,
                  decorationColor: t.accent.withValues(alpha: 0.5),
                )
              : style;
          final recognizer = safe
              ? (TapGestureRecognizer()..onTap = () => _copyLink(context, href!))
              : null;
          spans.add(
            TextSpan(
              text: node.textContent,
              style: linkStyle,
              recognizer: recognizer,
            ),
          );
        case 'br':
          spans.add(const TextSpan(text: '\n'));
        case 'img':
          final alt = node.attributes['alt'] ?? '';
          spans.add(
            TextSpan(
              text: alt.isEmpty ? '[图片]' : '[图片：$alt]',
              style: style.copyWith(color: t.textMuted),
            ),
          );
        default:
          final children = node.children ?? const [];
          if (children.isEmpty) {
            spans.add(TextSpan(text: node.textContent, style: style));
          } else {
            spans.addAll(_buildInlineSpans(context, children, style, t));
          }
      }
    }
  }
  return spans;
}

class _CodeBlock extends StatefulWidget {
  const _CodeBlock({
    required this.code,
    required this.language,
    required this.tokens,
  });

  final String code;
  final String language;
  final SynapTokens tokens;

  @override
  State<_CodeBlock> createState() => _CodeBlockState();
}

class _CodeBlockState extends State<_CodeBlock> {
  bool _copied = false;

  void _copy() {
    Clipboard.setData(ClipboardData(text: widget.code));
    setState(() => _copied = true);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = widget.tokens;
    return Container(
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            padding: const EdgeInsets.fromLTRB(12, 4, 6, 4),
            decoration: BoxDecoration(
              border: Border(
                bottom: BorderSide(color: t.border, width: t.borderWidth),
              ),
            ),
            child: Row(
              children: [
                Text(
                  widget.language.isEmpty ? 'code' : widget.language,
                  style: t.textStyle(SynapTextRole.caption),
                ),
                const Spacer(),
                InkWell(
                  borderRadius: BorderRadius.circular(4),
                  onTap: _copy,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 6,
                      vertical: 3,
                    ),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Icon(
                          _copied ? Icons.check_rounded : Icons.copy_rounded,
                          size: 13,
                          color: _copied ? t.ok : t.textMuted,
                        ),
                        const SizedBox(width: 4),
                        Text(
                          _copied ? '已复制' : '复制',
                          style: t
                              .textStyle(SynapTextRole.caption)
                              .copyWith(color: _copied ? t.ok : t.textMuted),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.all(12),
            child: Text(
              widget.code,
              style: t.textStyle(SynapTextRole.code).copyWith(height: 1.55),
            ),
          ),
        ],
      ),
    );
  }
}

class _ImagePlaceholder extends StatelessWidget {
  const _ImagePlaceholder({required this.alt, required this.tokens});

  final String alt;
  final SynapTokens tokens;

  @override
  Widget build(BuildContext context) {
    final t = tokens;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.image_outlined, size: 16, color: t.textMuted),
          const SizedBox(width: 8),
          Flexible(
            child: Text(
              alt.isEmpty ? '图片' : alt,
              style: t.textStyle(SynapTextRole.caption),
              overflow: TextOverflow.ellipsis,
            ),
          ),
        ],
      ),
    );
  }
}
