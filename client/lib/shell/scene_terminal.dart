import 'package:flutter/material.dart';

import '../backend/ai_controller.dart';
import '../backend/live_session.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/scene_model.dart';
import '../views/create_form.dart';

/// 013 场景底部悬浮终端（支持真实后端进程内 AI Worker 实时轨迹与离线演示双模式）。
class SceneTerminalDock extends StatefulWidget {
  const SceneTerminalDock({
    super.key,
    required this.state,
    required this.liveSession,
    required this.aiController,
    required this.onOpenAiSettings,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;
  final AiController aiController;
  final VoidCallback onOpenAiSettings;

  @override
  State<SceneTerminalDock> createState() => _SceneTerminalDockState();
}

class _SceneTerminalDockState extends State<SceneTerminalDock> {
  final TextEditingController _inputCtrl = TextEditingController();
  final TextEditingController _reviseCtrl = TextEditingController();
  String? _revisingEntryId;
  bool _queueCollapsed = false;
  final Set<String> _expandedTraceIds = {};

  @override
  void dispose() {
    _inputCtrl.dispose();
    _reviseCtrl.dispose();
    super.dispose();
  }

  bool get _isLive => widget.liveSession.isLive;
  bool get _isLocalFfi => widget.liveSession.mode == BackendMode.localFfi;
  String get _sceneId => widget.state.activeSceneId;
  bool get _isSlashMode => _inputCtrl.text.trimLeft().startsWith('/');

  String get _liveSceneKey => widget.liveSession.activeView ?? 'sys/timeline';

  Future<void> _openLiveCreateForm() async {
    final backend = widget.liveSession.backend;
    if (backend == null) return;
    final id = await openCreateForm(
      context,
      backend,
      widget.liveSession.catalog,
    );
    if (id != null && mounted) {
      widget.liveSession.openEntity(id);
    }
  }

  Future<void> _submitInput() async {
    final raw = _inputCtrl.text.trim();
    if (raw.isEmpty) return;

    if (_isLive) {
      if (raw == '/new' || raw.startsWith('/new ') || raw == '/') {
        _inputCtrl.clear();
        setState(() {});
        await _openLiveCreateForm();
        return;
      }

      if (_isLocalFfi) {
        if (!widget.aiController.isConfigured) {
          widget.onOpenAiSettings();
          return;
        }
        String? intentHint;
        var text = raw;
        if (raw.startsWith('/create ')) {
          intentHint = 'create';
          text = raw.substring('/create '.length).trim();
        } else if (raw.startsWith('/migrate ')) {
          intentHint = 'migrate';
          text = raw.substring('/migrate '.length).trim();
        }
        if (text.isEmpty) return;

        await widget.aiController.enqueue(
          sceneId: _liveSceneKey,
          sceneTitle: _liveSceneKey,
          text: text,
          intentHint: intentHint,
        );
        _inputCtrl.clear();
        _queueCollapsed = false;
        setState(() {});
        return;
      }

      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(
            behavior: SnackBarBehavior.floating,
            width: 420,
            content: Text('远端节点模式暂未挂接终端 AI，可输入 /new 或点左侧按钮打开表单新建。'),
          ),
        );
      }
      return;
    }

    if (raw.startsWith('/')) {
      final parts = raw.substring(1).split(RegExp(r'\s+'));
      final cmd = parts.first.toLowerCase();
      final rest = parts.length > 1 ? raw.substring(cmd.length + 1).trim() : '';
      final kind = switch (cmd) {
        'todo' || '待办' => 'todo',
        'expense' || '账' || '支出' => 'expense',
        'coffee' || '咖啡' => 'coffee',
        _ => 'note',
      };
      if (rest.isEmpty) return;
      widget.state.directConstructInScene(
        sceneId: _sceneId,
        rawText: rest,
        kind: kind,
      );
      _inputCtrl.clear();
      setState(() {});
      return;
    }

    widget.state.enqueueTerminalInput(sceneId: _sceneId, rawText: raw);
    _inputCtrl.clear();
    _queueCollapsed = false;
    setState(() {});
  }

  void _applySlashPrefix(String cmd) {
    _inputCtrl.text = '/$cmd ';
    _inputCtrl.selection =
        TextSelection.collapsed(offset: _inputCtrl.text.length);
    setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final scene = widget.state.activeScene;
    final demoQueue =
        _isLive ? const <TerminalEntry>[] : widget.state.queueForScene(scene.id);
    final liveAiQueue = _isLocalFfi
        ? widget.aiController.entriesForScene(_liveSceneKey)
        : const <LiveAiEntry>[];

    final reviewCount = _isLive
        ? liveAiQueue.where((e) => e.status == 'awaiting_review').length
        : demoQueue
            .where((e) => e.status == TerminalStatus.awaitingReview)
            .length;
    final totalCount = _isLive ? liveAiQueue.length : demoQueue.length;

    final liveViewLabel = widget.liveSession.activeView ?? '当前库';
    final hint = _isLive
        ? (_isLocalFfi
            ? (widget.aiController.isConfigured
                ? '向「$liveViewLabel」输入自然语言（AI 自动归类/建草稿），或 /new 打开表单…'
                : '输入 /new 打开表单，或点右侧配置 AI（${widget.aiController.model}）…')
            : '在「$liveViewLabel」输入 /new 构造记录，或点左侧按钮新建…')
        : scene.isContext
            ? '记入「${scene.title}」… 回车 0ms 入队，或 / 直达构造'
            : '在「${scene.title}」输入想法或 / 命令…';

    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 4, 20, 14),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 780),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              // 1. 真实本地 AI 队列与实时工具调用轨迹
              if (liveAiQueue.isNotEmpty) ...[
                _QueueHeaderRow(
                  title: 'AI 终端队列',
                  queueCount: totalCount,
                  reviewCount: reviewCount,
                  collapsed: _queueCollapsed,
                  onToggle: () =>
                      setState(() => _queueCollapsed = !_queueCollapsed),
                ),
                if (!_queueCollapsed) ...[
                  const SizedBox(height: 8),
                  ConstrainedBox(
                    constraints: const BoxConstraints(maxHeight: 280),
                    child: SingleChildScrollView(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          for (var i = 0; i < liveAiQueue.length; i++) ...[
                            if (i > 0) const SizedBox(height: 8),
                            _LiveAiEntryCard(
                              entry: liveAiQueue[i],
                              traceExpanded:
                                  _expandedTraceIds.contains(liveAiQueue[i].id) ||
                                      liveAiQueue[i].status == 'processing',
                              onToggleTrace: () {
                                setState(() {
                                  if (!_expandedTraceIds
                                      .add(liveAiQueue[i].id)) {
                                    _expandedTraceIds.remove(liveAiQueue[i].id);
                                  }
                                });
                              },
                              revising: _revisingEntryId == liveAiQueue[i].id,
                              reviseCtrl: _reviseCtrl,
                              onApply: () async {
                                await widget.aiController.draftAction(
                                  itemId: liveAiQueue[i].id,
                                  action: 'apply',
                                );
                                widget.liveSession.store?.refresh();
                              },
                              onDismiss: () async {
                                if (_revisingEntryId == liveAiQueue[i].id) {
                                  _revisingEntryId = null;
                                }
                                await widget.aiController.draftAction(
                                  itemId: liveAiQueue[i].id,
                                  action: 'discard',
                                );
                              },
                              onStartRevise: () {
                                _reviseCtrl.clear();
                                setState(
                                    () => _revisingEntryId = liveAiQueue[i].id);
                              },
                              onCancelRevise: () =>
                                  setState(() => _revisingEntryId = null),
                              onSubmitRevise: () async {
                                final text = _reviseCtrl.text.trim();
                                if (text.isEmpty) return;
                                await widget.aiController.draftAction(
                                  itemId: liveAiQueue[i].id,
                                  action: 'revise',
                                  followUp: text,
                                );
                                _reviseCtrl.clear();
                                setState(() => _revisingEntryId = null);
                              },
                              onOpenOutput: (id) =>
                                  widget.liveSession.openEntity(id),
                            ),
                          ],
                        ],
                      ),
                    ),
                  ),
                ],
                const SizedBox(height: 8),
              ]

              // 2. 离线演示模式的队列状态条
              else if (demoQueue.isNotEmpty) ...[
                _QueueHeaderRow(
                  title: '本场景终端队列',
                  queueCount: totalCount,
                  reviewCount: reviewCount,
                  collapsed: _queueCollapsed,
                  onToggle: () =>
                      setState(() => _queueCollapsed = !_queueCollapsed),
                ),
                if (!_queueCollapsed) ...[
                  const SizedBox(height: 8),
                  ConstrainedBox(
                    constraints: const BoxConstraints(maxHeight: 210),
                    child: SingleChildScrollView(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          for (var i = 0; i < demoQueue.length; i++) ...[
                            if (i > 0) const SizedBox(height: 6),
                            _QueueEntryCard(
                              entry: demoQueue[i],
                              revising: _revisingEntryId == demoQueue[i].id,
                              reviseCtrl: _reviseCtrl,
                              onApply: () => widget.state
                                  .applyTerminalDraft(demoQueue[i].id),
                              onDismiss: () {
                                if (_revisingEntryId == demoQueue[i].id) {
                                  _revisingEntryId = null;
                                }
                                widget.state
                                    .dismissTerminalEntry(demoQueue[i].id);
                              },
                              onStartRevise: () {
                                _reviseCtrl.clear();
                                setState(
                                    () => _revisingEntryId = demoQueue[i].id);
                              },
                              onCancelRevise: () =>
                                  setState(() => _revisingEntryId = null),
                              onSubmitRevise: () {
                                final text = _reviseCtrl.text.trim();
                                if (text.isEmpty) return;
                                widget.state.reviseTerminalDraft(
                                  demoQueue[i].id,
                                  text,
                                );
                                _reviseCtrl.clear();
                                setState(() => _revisingEntryId = null);
                              },
                            ),
                          ],
                        ],
                      ),
                    ),
                  ),
                ],
                const SizedBox(height: 8),
              ],

              // 3. `/` 命令提示条
              if (_isSlashMode) ...[
                Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text('命令', style: t.textStyle(SynapTextRole.caption)),
                      if (_isLive) ...[
                        SynapBadge(
                          label: '/new 打开表单新建',
                          tone: SynapTone.accent,
                          onTap: () {
                            _inputCtrl.clear();
                            setState(() {});
                            _openLiveCreateForm();
                          },
                        ),
                        if (_isLocalFfi) ...[
                          SynapBadge(
                            label: '/create 让 AI 造新类型',
                            tone: SynapTone.neutral,
                            onTap: () => _applySlashPrefix('create'),
                          ),
                          SynapBadge(
                            label: '/migrate 让 AI 迁移整理',
                            tone: SynapTone.neutral,
                            onTap: () => _applySlashPrefix('migrate'),
                          ),
                        ],
                      ] else
                        for (final (cmd, label) in const [
                          ('note', '/note 随手记'),
                          ('todo', '/todo 待办'),
                          ('expense', '/expense 支出'),
                          ('coffee', '/coffee 咖啡冲煮'),
                        ])
                          SynapBadge(
                            label: label,
                            tone: SynapTone.accent,
                            onTap: () => _applySlashPrefix(cmd),
                          ),
                    ],
                  ),
                ),
              ],

              // 4. 悬浮底部终端输入条
              SynapSurface(
                padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
                radius: t.cardRadius + 2,
                child: Row(
                  children: [
                    if (_isLive)
                      SynapIconButton(
                        icon: Icons.add_box_outlined,
                        tooltip: '按 Schema 表单新建记录',
                        onPressed: widget.liveSession.schemas.isEmpty
                            ? null
                            : _openLiveCreateForm,
                      )
                    else
                      PopupMenuButton<String>(
                        tooltip: '选择类型直达构造',
                        position: PopupMenuPosition.over,
                        onSelected: _applySlashPrefix,
                        itemBuilder: (_) => const [
                          PopupMenuItem(value: 'note', child: Text('/note  随手记')),
                          PopupMenuItem(value: 'todo', child: Text('/todo  待办')),
                          PopupMenuItem(
                              value: 'expense', child: Text('/expense  支出')),
                          PopupMenuItem(
                              value: 'coffee', child: Text('/coffee  咖啡冲煮')),
                        ],
                        child: Padding(
                          padding: const EdgeInsets.all(6),
                          child: Icon(Icons.add_box_outlined,
                              size: 18, color: t.textSecondary),
                        ),
                      ),
                    const SizedBox(width: 4),
                    Expanded(
                      child: TextField(
                        controller: _inputCtrl,
                        onChanged: (_) => setState(() {}),
                        onSubmitted: (_) => _submitInput(),
                        style: TextStyle(fontSize: 13.5, color: t.textPrimary),
                        decoration: InputDecoration(
                          hintText: hint,
                          hintStyle:
                              TextStyle(fontSize: 13.5, color: t.textMuted),
                          isDense: true,
                          border: InputBorder.none,
                          contentPadding: const EdgeInsets.symmetric(
                              horizontal: 6, vertical: 8),
                        ),
                      ),
                    ),
                    if (_isLocalFfi && !widget.aiController.isConfigured) ...[
                      SynapButton(
                        label: '配置 AI',
                        icon: Icons.auto_awesome_outlined,
                        kind: SynapButtonKind.ghost,
                        compact: true,
                        onPressed: widget.onOpenAiSettings,
                      ),
                      const SizedBox(width: 4),
                    ],
                    SynapButton(
                      label: _isSlashMode ? '直达写入' : '入队',
                      icon: _isSlashMode
                          ? Icons.flash_on_rounded
                          : Icons.arrow_upward_rounded,
                      kind: SynapButtonKind.primary,
                      compact: true,
                      onPressed:
                          _inputCtrl.text.trim().isEmpty ? null : _submitInput,
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _LiveAiEntryCard extends StatelessWidget {
  const _LiveAiEntryCard({
    required this.entry,
    required this.traceExpanded,
    required this.onToggleTrace,
    required this.revising,
    required this.reviseCtrl,
    required this.onApply,
    required this.onDismiss,
    required this.onStartRevise,
    required this.onCancelRevise,
    required this.onSubmitRevise,
    required this.onOpenOutput,
  });

  final LiveAiEntry entry;
  final bool traceExpanded;
  final VoidCallback onToggleTrace;
  final bool revising;
  final TextEditingController reviseCtrl;
  final VoidCallback onApply;
  final VoidCallback onDismiss;
  final VoidCallback onStartRevise;
  final VoidCallback onCancelRevise;
  final VoidCallback onSubmitRevise;
  final ValueChanged<String> onOpenOutput;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (statusLabel, statusTone) = switch (entry.status) {
      'pending' => ('排队中', SynapTone.neutral),
      'processing' => ('AI 工作中', SynapTone.accent),
      'awaiting_review' => ('草稿 ${entry.draftId ?? ''} · 待审阅', SynapTone.warn),
      'applied' => ('已沉淀', SynapTone.ok),
      'failed' => ('失败', SynapTone.danger),
      _ => (entry.status, SynapTone.neutral),
    };

    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              if (entry.status == 'processing') ...[
                SizedBox(
                  width: 13,
                  height: 13,
                  child: CircularProgressIndicator(
                      strokeWidth: 2, color: t.accent),
                ),
                const SizedBox(width: 8),
              ],
              SynapBadge(label: statusLabel, tone: statusTone),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  entry.text,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w500,
                    color: t.textPrimary,
                  ),
                ),
              ),
              if (entry.steps.isNotEmpty)
                SynapButton(
                  label: traceExpanded
                      ? '收起轨迹'
                      : '轨迹 (${entry.steps.length})',
                  kind: SynapButtonKind.ghost,
                  compact: true,
                  onPressed: onToggleTrace,
                ),
              if (entry.status == 'applied' || entry.status == 'failed')
                SynapIconButton(
                  icon: Icons.close_rounded,
                  tooltip: '隐藏',
                  size: 15,
                  onPressed: onDismiss,
                ),
            ],
          ),

          if (entry.summary != null && entry.summary!.isNotEmpty) ...[
            const SizedBox(height: 6),
            Text(entry.summary!,
                style: t.textStyle(SynapTextRole.caption)
                    .copyWith(color: t.textSecondary)),
          ],
          if (entry.error != null && entry.error!.isNotEmpty) ...[
            const SizedBox(height: 6),
            Text(entry.error!,
                style: t.textStyle(SynapTextRole.caption)
                    .copyWith(color: t.danger)),
          ],

          if (traceExpanded && entry.steps.isNotEmpty) ...[
            const SizedBox(height: 8),
            Container(
              padding: const EdgeInsets.all(8),
              decoration: BoxDecoration(
                color: t.surfaceBg,
                borderRadius: BorderRadius.circular(t.controlRadius),
                border: Border.all(color: t.border, width: t.borderWidth),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  for (final step in entry.steps)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 2.5),
                      child: Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Icon(
                            step.ok == false
                                ? Icons.error_outline_rounded
                                : step.kind == 'tool_call'
                                    ? Icons.build_outlined
                                    : step.kind == 'tool_result'
                                        ? Icons.check_circle_outline_rounded
                                        : Icons.chevron_right_rounded,
                            size: 13.5,
                            color: step.ok == false
                                ? t.danger
                                : step.ok == true
                                    ? t.ok
                                    : t.accent,
                          ),
                          const SizedBox(width: 6),
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Text(
                                  step.title,
                                  style: TextStyle(
                                    fontSize: 12,
                                    fontWeight: FontWeight.w500,
                                    color: t.textPrimary,
                                  ),
                                ),
                                if (step.detail != null &&
                                    step.detail!.isNotEmpty)
                                  Text(
                                    step.detail!,
                                    maxLines: 2,
                                    overflow: TextOverflow.ellipsis,
                                    style: t.textStyle(SynapTextRole.code)
                                        .copyWith(
                                            fontSize: 11, color: t.textMuted),
                                  ),
                              ],
                            ),
                          ),
                        ],
                      ),
                    ),
                ],
              ),
            ),
          ],

          if (entry.outputs.isNotEmpty) ...[
            const SizedBox(height: 8),
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final id in entry.outputs)
                  SynapBadge(
                    label: '打开 ${id.length > 8 ? id.substring(0, 8) : id}…',
                    icon: Icons.open_in_new_rounded,
                    tone: SynapTone.accent,
                    onTap: () => onOpenOutput(id),
                  ),
              ],
            ),
          ],

          if (entry.status == 'awaiting_review') ...[
            const SizedBox(height: 10),
            if (revising)
              Row(
                children: [
                  Expanded(
                    child: SynapTextField(
                      controller: reviseCtrl,
                      autofocus: true,
                      hintText: '在这份草稿上补充修改意见…',
                      onSubmitted: (_) => onSubmitRevise(),
                    ),
                  ),
                  const SizedBox(width: 6),
                  SynapButton(
                    label: '取消',
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: onCancelRevise,
                  ),
                  const SizedBox(width: 4),
                  SynapButton(
                    label: '重算草稿',
                    kind: SynapButtonKind.primary,
                    compact: true,
                    onPressed: onSubmitRevise,
                  ),
                ],
              )
            else
              Row(
                children: [
                  SynapButton(
                    label: '应用到场景',
                    icon: Icons.check_rounded,
                    kind: SynapButtonKind.primary,
                    compact: true,
                    onPressed: onApply,
                  ),
                  const SizedBox(width: 6),
                  SynapButton(
                    label: '追加修正',
                    icon: Icons.edit_note_rounded,
                    kind: SynapButtonKind.secondary,
                    compact: true,
                    onPressed: onStartRevise,
                  ),
                  const Spacer(),
                  SynapButton(
                    label: '丢弃',
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: onDismiss,
                  ),
                ],
              ),
          ],
        ],
      ),
    );
  }
}

class _QueueHeaderRow extends StatelessWidget {
  const _QueueHeaderRow({
    required this.title,
    required this.queueCount,
    required this.reviewCount,
    required this.collapsed,
    required this.onToggle,
  });

  final String title;
  final int queueCount;
  final int reviewCount;
  final bool collapsed;
  final VoidCallback onToggle;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        onTap: onToggle,
        child: Row(
          children: [
            Icon(
              collapsed
                  ? Icons.keyboard_arrow_up_rounded
                  : Icons.keyboard_arrow_down_rounded,
              size: 16,
              color: t.textMuted,
            ),
            const SizedBox(width: 4),
            Text(title, style: t.sectionLabelStyle),
            const SizedBox(width: 8),
            if (reviewCount > 0)
              SynapBadge(
                label: '$reviewCount 份草稿待审阅',
                tone: SynapTone.warn,
              )
            else
              SynapBadge(
                label: '$queueCount 条记录',
                tone: SynapTone.accent,
              ),
            const Spacer(),
            Text(
              collapsed ? '展开' : '收起',
              style: t.textStyle(SynapTextRole.caption),
            ),
          ],
        ),
      ),
    );
  }
}

class _QueueEntryCard extends StatelessWidget {
  const _QueueEntryCard({
    required this.entry,
    required this.revising,
    required this.reviseCtrl,
    required this.onApply,
    required this.onDismiss,
    required this.onStartRevise,
    required this.onCancelRevise,
    required this.onSubmitRevise,
  });

  final TerminalEntry entry;
  final bool revising;
  final TextEditingController reviseCtrl;
  final VoidCallback onApply;
  final VoidCallback onDismiss;
  final VoidCallback onStartRevise;
  final VoidCallback onCancelRevise;
  final VoidCallback onSubmitRevise;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);

    if (entry.status == TerminalStatus.pending ||
        entry.status == TerminalStatus.processing) {
      return SynapSurface(
        subtle: true,
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        child: Row(
          children: [
            SizedBox(
              width: 14,
              height: 14,
              child: CircularProgressIndicator(
                strokeWidth: 2,
                color: t.accent,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                entry.body,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 13, color: t.textPrimary),
              ),
            ),
            const SizedBox(width: 8),
            SynapBadge(
              label: entry.status == TerminalStatus.pending ? '排队中' : 'AI 归类中',
              tone: SynapTone.accent,
            ),
          ],
        ),
      );
    }

    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              SynapBadge(
                label: '草稿 ${entry.draftId ?? ''} · 待审阅',
                tone: SynapTone.warn,
                icon: Icons.fact_check_outlined,
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  entry.summary ?? entry.body,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w500,
                    color: t.textPrimary,
                  ),
                ),
              ),
            ],
          ),
          if (entry.draftTitle != null) ...[
            const SizedBox(height: 6),
            Text(
              '拟落盘内容：${entry.draftTitle}',
              style: t.textStyle(SynapTextRole.caption)
                  .copyWith(color: t.textSecondary),
            ),
          ],
          if (entry.revisions.isNotEmpty) ...[
            const SizedBox(height: 4),
            Text(
              '已追加修正：${entry.revisions.join(' → ')}',
              style: t.textStyle(SynapTextRole.caption),
            ),
          ],
          const SizedBox(height: 10),
          if (revising)
            Row(
              children: [
                Expanded(
                  child: SynapTextField(
                    controller: reviseCtrl,
                    autofocus: true,
                    hintText: '在这份草稿上补充修改意见…',
                    onSubmitted: (_) => onSubmitRevise(),
                  ),
                ),
                const SizedBox(width: 6),
                SynapButton(
                  label: '取消',
                  kind: SynapButtonKind.ghost,
                  compact: true,
                  onPressed: onCancelRevise,
                ),
                const SizedBox(width: 4),
                SynapButton(
                  label: '重算草稿',
                  kind: SynapButtonKind.primary,
                  compact: true,
                  onPressed: onSubmitRevise,
                ),
              ],
            )
          else
            Row(
              children: [
                SynapButton(
                  label: '应用到场景',
                  icon: Icons.check_rounded,
                  kind: SynapButtonKind.primary,
                  compact: true,
                  onPressed: onApply,
                ),
                const SizedBox(width: 6),
                SynapButton(
                  label: '追加修正',
                  icon: Icons.edit_note_rounded,
                  kind: SynapButtonKind.secondary,
                  compact: true,
                  onPressed: onStartRevise,
                ),
                const Spacer(),
                SynapButton(
                  label: '丢弃',
                  kind: SynapButtonKind.ghost,
                  compact: true,
                  onPressed: onDismiss,
                ),
              ],
            ),
        ],
      ),
    );
  }
}
