part of 'live_terminal.dart';

class _AnswerText extends StatelessWidget {
  const _AnswerText(this.answer);
  final String answer;
  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final spans = <InlineSpan>[];
    final lines = answer.split('\n');
    for (var i = 0; i < lines.length; i++) {
      if (i > 0) spans.add(const TextSpan(text: '\n'));
      var line = lines[i];
      final heading = RegExp(r'^#{1,4} +').firstMatch(line);
      if (heading != null) line = line.substring(heading.end);
      if (line.startsWith('- ')) line = '• ${line.substring(2)}';
      final parts = <InlineSpan>[];
      var start = 0;
      for (final match in RegExp(r'\*\*(.+?)\*\*|`([^`]+)`').allMatches(line)) {
        parts.add(TextSpan(text: line.substring(start, match.start)));
        parts.add(
          TextSpan(
            text: match[1] ?? match[2],
            style: match[1] != null
                ? const TextStyle(fontWeight: FontWeight.w600)
                : TextStyle(
                    fontFamily: 'monospace',
                    backgroundColor: t.surfaceBg,
                  ),
          ),
        );
        start = match.end;
      }
      parts.add(TextSpan(text: line.substring(start)));
      spans.add(
        TextSpan(
          children: parts,
          style: heading != null
              ? const TextStyle(fontWeight: FontWeight.w600)
              : null,
        ),
      );
    }
    return SelectableText.rich(
      TextSpan(
        children: spans,
        style: t.textStyle(SynapTextRole.body).copyWith(height: 1.55),
      ),
    );
  }
}

class _ChangeList extends StatelessWidget {
  const _ChangeList(this.changes, {required this.onSelect});
  final Map<String, dynamic> changes;
  final ValueChanged<String> onSelect;
  Iterable<String> fieldChanges(
    dynamic before,
    dynamic after, [
    String path = '',
  ]) sync* {
    if (before is Map || after is Map) {
      final old = before is Map ? before : const {};
      final next = after is Map ? after : const {};
      for (final key in {...old.keys, ...next.keys}) {
        yield* fieldChanges(
          old[key],
          next[key],
          path.isEmpty ? '$key' : '$path · $key',
        );
      }
    } else if (jsonEncode(before) != jsonEncode(after)) {
      final value = before == null
          ? '$after'
          : after == null
          ? '$before → 已移除'
          : '$before → $after';
      yield path.isEmpty ? value : '$path   $value';
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final entities = changes['entities'] as Map? ?? {};
    final migration = changes['migration'] as Map?;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          _changeCounts(changes),
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        for (final d in changes['definitions'] as List? ?? [])
          Text('${d['key']}', style: t.textStyle(SynapTextRole.code)),
        for (final s in entities['sample'] as List? ?? [])
          Row(
            children: [
              Expanded(
                child: SelectableText(
                  fieldChanges(s['before'], s['after']).join('\n'),
                  style: t.textStyle(SynapTextRole.body),
                ),
              ),
              if (s['after'] != null)
                SynapIconButton(
                  icon: Icons.open_in_new,
                  tooltip: '查看记录',
                  onPressed: () => onSelect(s['id'] as String),
                ),
            ],
          ),
        if (migration != null &&
            (migration['migrated'] != 0 ||
                (migration['failed'] as List? ?? []).isNotEmpty)) ...[
          Text(
            '迁移 ${migration['migrated'] ?? 0} 条',
            style: t.textStyle(SynapTextRole.caption),
          ),
          for (final f in migration['failed'] as List? ?? [])
            SelectableText(
              "${f['entity']} · ${f['error']}",
              style: t.textStyle(SynapTextRole.body).copyWith(color: t.danger),
            ),
        ],
      ],
    );
  }
}

String _changeCounts(Map<String, dynamic> changes) {
  final e = changes['entities'] as Map? ?? {};
  return '新增 ${e['created'] ?? 0} · 修改 ${e['changed'] ?? 0} · 删除 ${e['deleted'] ?? 0}';
}

String _status(LiveAiEntry e) => switch (e.status) {
  'pending' => e.error == null ? '等待处理' : '等待重试',
  'processing' => '正在整理',
  'answered' => '已回答',
  'applied' => '已应用',
  'awaiting_review' => '等待确认',
  'failed' => '整理失败',
  'dismissed' => '已丢弃',
  _ => e.status,
};

class _TaskCapsule extends StatelessWidget {
  const _TaskCapsule({
    required this.entry,
    required this.onTap,
    this.configured = true,
  });
  final LiveAiEntry entry;
  final VoidCallback onTap;
  final bool configured;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final e = entry;
    final last = e.steps.lastOrNull;
    final turn = e.steps.where((s) => s.kind == 'turn').lastOrNull;
    final progress = e.status == 'pending' && !configured
        ? '等待启用整理助手'
        : !e.isRunning || last == null
        ? _status(e)
        : last.kind.startsWith('tool_') && turn != null
        ? '${turn.title} · ${last.title}'
        : last.title;
    return SynapSurface(
      subtle: true,
      onTap: onTap,
      padding: EdgeInsets.symmetric(
        horizontal: t.gap(SynapGap.sm),
        vertical: t.gap(SynapGap.xs),
      ),
      child: Row(
        children: [
          if (e.status == 'processing')
            SizedBox.square(
              dimension: 13,
              child: CircularProgressIndicator(
                strokeWidth: 1.6,
                color: t.accent,
              ),
            )
          else
            Icon(
              e.needsAttention ? Icons.info_outline : Icons.schedule,
              size: 15,
              color: e.needsAttention ? t.warn : t.textSecondary,
            ),
          SizedBox(width: t.gap(SynapGap.sm)),
          Flexible(
            child: Text(
              e.text,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: t.textStyle(SynapTextRole.body),
            ),
          ),
          SizedBox(width: t.gap(SynapGap.sm)),
          Expanded(
            flex: 2,
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Text(
                progress,
                maxLines: 1,
                style: t.textStyle(SynapTextRole.caption),
              ),
            ),
          ),
          Icon(Icons.unfold_more, size: 14, color: t.textSecondary),
        ],
      ),
    );
  }
}

class _SavedNotice extends StatelessWidget {
  const _SavedNotice({
    required this.record,
    required this.onOpen,
    required this.onDismiss,
  });
  final ({String id, String text, String? into}) record;
  final VoidCallback onOpen, onDismiss;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final into = record.into?.trim();
    final status = into == null || into.isEmpty ? '已记入库' : '已记入「$into」';
    return Row(
      children: [
        Icon(Icons.check_circle_outline, size: 16, color: t.ok),
        SizedBox(width: t.gap(SynapGap.xs)),
        Flexible(
          child: Text(
            status,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: t.textStyle(SynapTextRole.caption),
          ),
        ),
        Expanded(
          child: TextButton(
            onPressed: onOpen,
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    record.text,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                const Text('打开'),
                const Icon(Icons.chevron_right, size: 16),
              ],
            ),
          ),
        ),
        IconButton(
          tooltip: '收起保存提示',
          onPressed: onDismiss,
          icon: const Icon(Icons.close, size: 16),
        ),
      ],
    );
  }
}

class _CompletionNotice extends StatelessWidget {
  const _CompletionNotice({required this.entry, required this.onOpen});
  final LiveAiEntry entry;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Row(
      children: [
        Icon(Icons.check_circle_outline, color: t.ok, size: 15),
        SizedBox(width: t.gap(SynapGap.sm)),
        Expanded(
          child: Text(
            '${_status(entry)} · ${entry.text}',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: t.textStyle(SynapTextRole.caption),
          ),
        ),
        SynapButton(
          label: '打开记录',
          compact: true,
          kind: SynapButtonKind.ghost,
          onPressed: onOpen,
        ),
      ],
    );
  }
}

class _StepTimeline extends StatelessWidget {
  const _StepTimeline(this.entry);
  final LiveAiEntry entry;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final started = entry.steps.firstOrNull?.atMs;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (index, step) in entry.steps.indexed)
          Padding(
            padding: EdgeInsets.symmetric(vertical: t.gap(SynapGap.xs)),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Icon(
                  step.ok == false
                      ? Icons.error_outline
                      : step.ok == null &&
                            index == entry.steps.length - 1 &&
                            entry.isRunning
                      ? Icons.timelapse
                      : Icons.check_circle_outline,
                  size: 15,
                  color: step.ok == false
                      ? t.danger
                      : step.ok == true
                      ? t.ok
                      : t.accent,
                ),
                SizedBox(width: t.gap(SynapGap.sm)),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(step.title, style: t.textStyle(SynapTextRole.body)),
                      if (step.detail?.isNotEmpty == true)
                        SelectableText(
                          step.detail!,
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                    ],
                  ),
                ),
                if (started != null && step.atMs != null)
                  Text(
                    '+${(math.max(0, step.atMs! - started) / 1000).toStringAsFixed(1)} 秒',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
              ],
            ),
          ),
      ],
    );
  }
}

class _EntryList extends StatelessWidget {
  const _EntryList({
    required this.title,
    required this.entries,
    required this.onClose,
    required this.onOpen,
  });
  final String title;
  final List<LiveAiEntry> entries;
  final VoidCallback onClose;
  final ValueChanged<LiveAiEntry> onOpen;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      padding: EdgeInsets.all(t.gap(SynapGap.sm)),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(title, style: t.textStyle(SynapTextRole.subtitle)),
              ),
              SynapIconButton(
                icon: Icons.close,
                tooltip: '关闭$title',
                onPressed: onClose,
              ),
            ],
          ),
          const SynapDivider(),
          Flexible(
            child: ListView.builder(
              shrinkWrap: true,
              itemCount: entries.length,
              itemBuilder: (_, index) {
                final e = entries[index];
                return SynapSurface(
                  embedded: true,
                  onTap: () => onOpen(e),
                  padding: EdgeInsets.all(t.gap(SynapGap.sm)),
                  child: Row(
                    children: [
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              e.text,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: t.textStyle(SynapTextRole.body),
                            ),
                            Text(
                              e.sceneTitle ?? e.sceneId,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: t.textStyle(SynapTextRole.caption),
                            ),
                          ],
                        ),
                      ),
                      SynapBadge(
                        label: _status(e),
                        tone: e.needsAttention
                            ? SynapTone.warn
                            : SynapTone.neutral,
                      ),
                      Icon(
                        Icons.chevron_right,
                        size: 16,
                        color: t.textSecondary,
                      ),
                    ],
                  ),
                );
              },
            ),
          ),
        ],
      ),
    );
  }
}

class _EntryDetail extends StatefulWidget {
  const _EntryDetail({
    super.key,
    required this.entry,
    required this.collapsed,
    required this.onCollapse,
    required this.onClose,
    required this.onFollow,
    required this.onReview,
    required this.onRetry,
    required this.onOpenEntity,
    required this.onParent,
  });
  final LiveAiEntry entry;
  final bool collapsed;
  final VoidCallback onCollapse, onClose, onFollow, onReview;
  final Future<String> Function() onRetry;
  final ValueChanged<String> onOpenEntity;
  final VoidCallback? onParent;

  @override
  State<_EntryDetail> createState() => _EntryDetailState();
}

class _EntryDetailState extends State<_EntryDetail> {
  String? retryError;
  bool retrying = false;
  bool showAnswerSteps = false;

  Future<void> retry() async {
    setState(() {
      retrying = true;
      retryError = null;
    });
    try {
      await widget.onRetry();
    } catch (e) {
      if (mounted) setState(() => retryError = '$e');
    } finally {
      if (mounted) setState(() => retrying = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final e = widget.entry;
    final question = e.status == 'answered';
    return SynapSurface(
      padding: EdgeInsets.all(t.gap(SynapGap.sm)),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Icon(
                question ? Icons.chat_bubble_outline : Icons.history,
                color: t.accent,
                size: 16,
              ),
              SizedBox(width: t.gap(SynapGap.sm)),
              Expanded(
                child: Text(
                  e.text,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: t.textStyle(SynapTextRole.subtitle),
                ),
              ),
              SynapIconButton(
                icon: widget.collapsed ? Icons.expand_more : Icons.expand_less,
                tooltip: widget.collapsed ? '展开' : '收起',
                onPressed: widget.onCollapse,
              ),
              SynapIconButton(
                icon: Icons.close,
                tooltip: question ? '关闭回答' : '关闭任务详情',
                onPressed: widget.onClose,
              ),
            ],
          ),
          if (!widget.collapsed)
            Flexible(
              child: SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Text(
                      '${e.sceneTitle ?? e.sceneId} · ${_status(e)}',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                    if (e.summary case final summary?) _AnswerText(summary),
                    if (retryError ?? e.error case final String message)
                      SelectableText(
                        message,
                        style: t
                            .textStyle(SynapTextRole.body)
                            .copyWith(color: t.danger),
                      ),
                    if (e.sources.isNotEmpty)
                      Wrap(
                        spacing: t.gap(SynapGap.xs),
                        runSpacing: t.gap(SynapGap.xs),
                        children: [
                          for (final s in e.sources.entries)
                            SynapBadge(
                              label: s.value,
                              icon: Icons.notes,
                              onTap: () => widget.onOpenEntity(s.key),
                            ),
                        ],
                      ),
                    if (!question || showAnswerSteps) _StepTimeline(e),
                    if (e.changes case final changes?)
                      _ChangeList(changes, onSelect: widget.onOpenEntity),
                    Wrap(
                      alignment: WrapAlignment.end,
                      spacing: t.gap(SynapGap.sm),
                      children: [
                        if (question && e.steps.isNotEmpty)
                          SynapButton(
                            label: showAnswerSteps ? '收起步骤' : '查看步骤',
                            compact: true,
                            kind: SynapButtonKind.ghost,
                            onPressed: () => setState(
                              () => showAnswerSteps = !showAnswerSteps,
                            ),
                          ),
                        if (widget.onParent != null)
                          SynapButton(
                            label: '上一轮',
                            compact: true,
                            kind: SynapButtonKind.ghost,
                            onPressed: widget.onParent,
                          ),
                        if (question)
                          SynapButton(
                            label: '追问',
                            compact: true,
                            icon: Icons.reply,
                            onPressed: widget.onFollow,
                          ),
                        if (e.status == 'failed')
                          SynapButton(
                            label: '重新整理',
                            compact: true,
                            onPressed: retrying ? null : retry,
                          ),
                        if (e.status == 'awaiting_review')
                          SynapButton(
                            label: '审阅草稿',
                            compact: true,
                            onPressed: widget.onReview,
                          ),
                        if (e.outputs.isNotEmpty)
                          SynapButton(
                            label: '打开记录',
                            compact: true,
                            onPressed: () =>
                                widget.onOpenEntity(e.outputs.first),
                          ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }
}
