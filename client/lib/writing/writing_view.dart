import 'package:flutter/material.dart';

import '../backend/writing_host.dart';
import '../design/markdown/markdown_editor.dart';
import '../design/markdown/markdown_syntax.dart' show markdownFirstLine;
import '../design/markdown/markdown_view.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../views/generic_trait_view.dart' show formatTime;
import 'writing.dart';

/// 写作区：展开的随手记、详情里改正文、全屏专注用的都是它。
///
/// 它只显示一份 [Writing]：文字、草稿和保存都归写作自己管，收起或换一个
/// 界面不影响任何内容。
class WritingSurface extends StatelessWidget {
  const WritingSurface({
    super.key,
    required this.writing,
    required this.onSubmit,
    required this.onClose,
    this.header,
    this.submitLabel = '保存',
    this.hintText = '写下正文，支持 Markdown…',
    this.tools = const [],
    this.onFocus,
    this.expand = true,
  });

  final Writing writing;
  final VoidCallback onSubmit;

  /// 收起。不是放弃，草稿还在。
  final VoidCallback onClose;
  final Widget? header;
  final String submitLabel, hintText;
  final List<Widget> tools;

  /// 换到全屏接着写。已经是全屏时没有。
  final VoidCallback? onFocus;

  /// 占满给它的高度并自己滚动；否则随内容长高。
  final bool expand;

  Future<void> _discard(BuildContext context) async {
    if (await confirmDiscard(context, writing)) onClose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return LayoutBuilder(
      builder: (context, bounds) {
        final narrow = bounds.maxWidth < 560;
        Widget submit() => ListenableBuilder(
          listenable: writing,
          builder: (context, _) => SynapButton(
            label: writing.state == WritingState.publishing
                ? '保存中…'
                : submitLabel,
            kind: SynapButtonKind.primary,
            compact: true,
            onPressed: writing.canSubmit ? onSubmit : null,
          ),
        );
        final editor = SynapMarkdownEditor(
          controller: writing.text,
          expand: expand,
          autofocus: true,
          minHeight: 180,
          hintText: hintText,
          onSubmit: onSubmit,
          onCancel: onClose,
        );
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: expand ? MainAxisSize.max : MainAxisSize.min,
          children: [
            Row(
              children: [
                SynapIconButton(
                  icon: Icons.close_fullscreen_rounded,
                  tooltip: '收起',
                  onPressed: onClose,
                ),
                const SizedBox(width: 6),
                Expanded(child: header ?? const SizedBox.shrink()),
                if (onFocus != null)
                  SynapIconButton(
                    icon: Icons.open_in_full_rounded,
                    tooltip: '专注全屏',
                    onPressed: onFocus,
                  ),
                if (narrow) ...[const SizedBox(width: 6), submit()],
              ],
            ),
            const SizedBox(height: 8),
            if (expand) Expanded(child: editor) else editor,
            WritingTrouble(writing: writing),
            Row(
              children: [
                ...tools,
                Expanded(
                  child: WritingStatus(
                    writing: writing,
                    idle: narrow ? '' : 'Ctrl+Enter $submitLabel · Esc 收起',
                  ),
                ),
                ListenableBuilder(
                  listenable: writing,
                  builder: (context, _) =>
                      writing.isBlank ||
                          writing.state == WritingState.publishing
                      ? const SizedBox.shrink()
                      : SynapButton(
                          label: writing.isEdit ? '放弃修改' : '放弃',
                          kind: SynapButtonKind.ghost,
                          compact: true,
                          onPressed: () => _discard(context),
                        ),
                ),
                if (!narrow) ...[SizedBox(width: t.gap(SynapGap.sm)), submit()],
              ],
            ),
          ],
        );
      },
    );
  }
}

/// 一句话说清草稿现在的状况，悬停或长按说明它存在哪里、谁读得到。
class WritingStatus extends StatelessWidget {
  const WritingStatus({super.key, required this.writing, this.idle = ''});
  final Writing writing;

  /// 还没什么可说时显示的话。
  final String idle;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ListenableBuilder(
      listenable: writing,
      builder: (context, _) {
        final status = writing.status;
        final text = Text(
          status.isEmpty ? idle : status,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: t
              .textStyle(SynapTextRole.caption)
              .copyWith(
                color: writing.state == WritingState.failed ? t.danger : null,
              ),
        );
        if (status.isEmpty) return text;
        return Tooltip(message: writing.home.where, child: text);
      },
    );
  }
}

/// 正式保存没成时说明原因、给出路。文字和草稿都没动过。
class WritingTrouble extends StatelessWidget {
  const WritingTrouble({super.key, required this.writing});
  final Writing writing;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ListenableBuilder(
      listenable: writing,
      builder: (context, _) {
        final trouble = writing.trouble;
        if (trouble == null) return const SizedBox.shrink();
        Widget way(String label, VoidCallback run) => SynapButton(
          label: label,
          kind: SynapButtonKind.secondary,
          compact: true,
          onPressed: run,
        );
        final ways = switch (writing.refusal?.reason) {
          WritingReason.changed => [
            way('对照现在的原文', () => _compare(context)),
            way('另存为新记录', writing.saveAsNew),
          ],
          WritingReason.deleted ||
          WritingReason.heads ||
          WritingReason.refused => [way('另存为新记录', writing.saveAsNew)],
          WritingReason.context => [way('存到资料库', writing.saveAsNew)],
          _ => const <Widget>[],
        };
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                trouble,
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: t.danger),
              ),
              if (ways.isNotEmpty) ...[
                const SizedBox(height: 6),
                Wrap(spacing: 8, runSpacing: 6, children: ways),
              ],
            ],
          ),
        );
      },
    );
  }

  /// 覆盖只能在看过现在的原文以后选。
  Future<void> _compare(BuildContext context) async {
    final original = writing.currentBody();
    final head = await showDialog<String>(
      context: context,
      builder: (context) => FutureBuilder(
        future: original,
        builder: (context, found) => AlertDialog(
          title: const Text('现在的原文'),
          content: SizedBox(
            width: 560,
            child: switch (found) {
              AsyncSnapshot(:final error?) => Text('读取失败：$error'),
              AsyncSnapshot(:final data?) => SingleChildScrollView(
                child: SynapMarkdownView(data: data.body, selectable: true),
              ),
              AsyncSnapshot(connectionState: ConnectionState.done) =>
                const Text('没有可供覆盖的单一正文'),
              _ => const LinearProgressIndicator(),
            },
          ),
          actions: [
            TextButton(
              autofocus: true,
              onPressed: () => Navigator.pop(context),
              child: const Text('先不保存'),
            ),
            if (found.data case final reviewed?)
              FilledButton(
                onPressed: () => Navigator.pop(context, reviewed.head),
                child: const Text('用我写的覆盖'),
              ),
          ],
        ),
      ),
    );
    if (head != null) await writing.overwrite(head);
  }
}

/// 放弃前确认一次。返回真正放弃了没有。
Future<bool> confirmDiscard(BuildContext context, Writing writing) async {
  final sure = await showDialog<bool>(
    context: context,
    builder: (context) => AlertDialog(
      title: Text(writing.isEdit ? '放弃这次修改？' : '放弃这份草稿？'),
      content: Text(
        writing.isEdit ? '原来的正文不受影响，这次写的不会留下。' : '还没正式保存，放弃以后找不回来。',
      ),
      actions: [
        TextButton(
          autofocus: true,
          onPressed: () => Navigator.pop(context, false),
          child: const Text('接着写'),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(context, true),
          child: const Text('放弃'),
        ),
      ],
    ),
  );
  if (sure != true) return false;
  try {
    await writing.discard();
    return writing.isOver;
  } catch (error) {
    if (context.mounted) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text('没能放弃，草稿还在：$error')));
    }
    return false;
  }
}

/// 全屏写一份。正式保存了返回结果，收起返回 null。
///
/// [header] 说明写到哪里；[onSubmit] 只在保存前还要重新核对去处时才给。
Future<WritingReceipt?> openWritingPage(
  BuildContext context,
  Writing writing, {
  required String title,
  WidgetBuilder? header,
  Future<WritingReceipt?> Function()? onSubmit,
  String submitLabel = '保存',
}) => Navigator.of(context).push(
  MaterialPageRoute(
    fullscreenDialog: true,
    builder: (context) => _WritingPage(
      writing: writing,
      title: title,
      header: header,
      onSubmit: onSubmit ?? writing.submit,
      submitLabel: submitLabel,
    ),
  ),
);

class _WritingPage extends StatefulWidget {
  const _WritingPage({
    required this.writing,
    required this.title,
    required this.header,
    required this.onSubmit,
    required this.submitLabel,
  });
  final Writing writing;
  final String title, submitLabel;
  final WidgetBuilder? header;
  final Future<WritingReceipt?> Function() onSubmit;

  @override
  State<_WritingPage> createState() => _WritingPageState();
}

class _WritingPageState extends State<_WritingPage> {
  @override
  void initState() {
    super.initState();
    widget.writing.addListener(_follow);
  }

  @override
  void dispose() {
    widget.writing.removeListener(_follow);
    super.dispose();
  }

  /// 这份写作到头了就离开，不管是从哪个按钮、哪个窗口保存的。
  void _follow() {
    final writing = widget.writing;
    if (!writing.isOver || !mounted) return;
    writing.removeListener(_follow);
    final saved = writing.state == WritingState.published;
    Navigator.of(
      context,
    ).removeRoute(ModalRoute.of(context)!, saved ? writing.receipt : null);
  }

  void _close() {
    if (ModalRoute.of(context)?.isCurrent ?? false) Navigator.pop(context);
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Scaffold(
      backgroundColor: t.canvasBg,
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 860),
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 10, 12, 8),
              child: WritingSurface(
                writing: widget.writing,
                header:
                    widget.header?.call(context) ??
                    Text(
                      widget.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t.textStyle(SynapTextRole.title),
                    ),
                submitLabel: widget.submitLabel,
                onSubmit: widget.onSubmit,
                onClose: _close,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// 别处还没写完的。平时只是一行小字，点开才列出来，不做成草稿箱。
class UnfinishedWritings extends StatelessWidget {
  const UnfinishedWritings({super.key, required this.shelf, this.here});
  final WritingShelf shelf;

  /// 眼前正写着的那份，不算在内。
  final Writing? here;

  List<Writing> get _rest => [
    for (final writing in shelf.unfinished)
      if (!identical(writing, here)) writing,
  ];

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: shelf,
    builder: (context, _) {
      final count = _rest.length;
      if (count == 0) return const SizedBox.shrink();
      return TextButton.icon(
        onPressed: () => _show(context),
        icon: const Icon(Icons.edit_note_rounded, size: 17),
        label: Text('还有 $count 份没写完'),
      );
    },
  );

  Future<void> _show(BuildContext context) async {
    final picked = await showModalBottomSheet<Writing>(
      context: context,
      useSafeArea: true,
      builder: (sheet) => SafeArea(
        child: ListenableBuilder(
          listenable: shelf,
          builder: (sheet, _) => ListView(
            shrinkWrap: true,
            children: [
              for (final writing in _rest)
                ListTile(
                  title: Text(
                    markdownFirstLine(writing.text.text) ??
                        writing.text.text.trim(),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                  subtitle: Text(
                    '${writingPurpose(writing.target)} · '
                    '${formatTime(writing.touched.millisecondsSinceEpoch)}',
                  ),
                  trailing: TextButton(
                    onPressed: () => confirmDiscard(sheet, writing),
                    child: const Text('放弃'),
                  ),
                  onTap: () => Navigator.pop(sheet, writing),
                ),
            ],
          ),
        ),
      ),
    );
    if (picked == null || !context.mounted) return;
    await openWritingPage(
      context,
      picked,
      title: writingPurpose(picked.target),
    );
  }
}

/// 这份写作保存以后是什么。
String writingPurpose(WritingTarget target) => switch (target) {
  BodyEdit(:final title) => title == null ? '修改正文' : '修改「$title」',
  NewRecord(:final attributes, :final into) => [
    if (attributes.containsKey('previous')) '接着写',
    into == null ? '记入资料库' : '记入「$into」',
  ].join(' · '),
};
