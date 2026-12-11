import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/scene_model.dart';
import '../views/create_form.dart';

/// 013 场景底部悬浮终端（桌面端统一输入与新建入口，支持真实后端与离线演示双模式）。
///
/// - 所有新建统一收敛在这里：支持 `/` 确定性命令，或直接点输入条内的「表单新建」按钮；
/// - 顶栏右上角保持极简干净，不再重复放置 `+` 按钮；
/// - 演示模式下完整呈现异步队列状态条与原位草稿审阅卡；
/// - 真实库模式下提供 `/` 命令菜单与一键调起 Schema 构造表单。
class SceneTerminalDock extends StatefulWidget {
  const SceneTerminalDock({
    super.key,
    required this.state,
    required this.liveSession,
  });

  final WorkspaceState state;
  final LiveSessionController liveSession;

  @override
  State<SceneTerminalDock> createState() => _SceneTerminalDockState();
}

class _SceneTerminalDockState extends State<SceneTerminalDock> {
  final TextEditingController _inputCtrl = TextEditingController();
  final TextEditingController _reviseCtrl = TextEditingController();
  String? _revisingEntryId;
  bool _queueCollapsed = false;

  @override
  void dispose() {
    _inputCtrl.dispose();
    _reviseCtrl.dispose();
    super.dispose();
  }

  bool get _isLive => widget.liveSession.isLive;
  String get _sceneId => widget.state.activeSceneId;
  bool get _isSlashMode => _inputCtrl.text.trimLeft().startsWith('/');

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
      // 真实后端下暂未挂载 013 AI Worker：提示使用 /new 或表单新建按钮直达构造
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(
            behavior: SnackBarBehavior.floating,
            width: 420,
            content: Text('真实库终端 AI 队列尚未接入，可输入 /new 或点左侧「新建」按钮打开构造表单。'),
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
    final queue = _isLive ? const <TerminalEntry>[] : widget.state.queueForScene(scene.id);
    final reviewCount =
        queue.where((e) => e.status == TerminalStatus.awaitingReview).length;

    final liveViewLabel = widget.liveSession.activeView ?? '当前库';

    final hint = _isLive
        ? '在「$liveViewLabel」输入 /new 构造记录，或点左侧按钮新建…'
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
              // 1. 当前场景的异步队列状态条（为空时零噪音完全隐藏）
              if (queue.isNotEmpty) ...[
                _QueueHeaderRow(
                  queueCount: queue.length,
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
                          for (var i = 0; i < queue.length; i++) ...[
                            if (i > 0) const SizedBox(height: 6),
                            _QueueEntryCard(
                              entry: queue[i],
                              revising: _revisingEntryId == queue[i].id,
                              reviseCtrl: _reviseCtrl,
                              onApply: () =>
                                  widget.state.applyTerminalDraft(queue[i].id),
                              onDismiss: () {
                                if (_revisingEntryId == queue[i].id) {
                                  _revisingEntryId = null;
                                }
                                widget.state.dismissTerminalEntry(queue[i].id);
                              },
                              onStartRevise: () {
                                _reviseCtrl.clear();
                                setState(() => _revisingEntryId = queue[i].id);
                              },
                              onCancelRevise: () =>
                                  setState(() => _revisingEntryId = null),
                              onSubmitRevise: () {
                                final text = _reviseCtrl.text.trim();
                                if (text.isEmpty) return;
                                widget.state.reviseTerminalDraft(
                                  queue[i].id,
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

              // 2. `/` 确定性直达构造提示条
              if (_isSlashMode) ...[
                Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text('命令', style: t.textStyle(SynapTextRole.caption)),
                      if (_isLive)
                        SynapBadge(
                          label: '/new 打开表单新建',
                          tone: SynapTone.accent,
                          onTap: () {
                            _inputCtrl.clear();
                            setState(() {});
                            _openLiveCreateForm();
                          },
                        )
                      else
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

              // 3. 悬浮底部终端卡片（唯一的新建与输入入口）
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
                    const SizedBox(width: 6),
                    SynapButton(
                      label: _isSlashMode ? '直达写入' : (_isLive ? '执行' : '入队'),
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

class _QueueHeaderRow extends StatelessWidget {
  const _QueueHeaderRow({
    required this.queueCount,
    required this.reviewCount,
    required this.collapsed,
    required this.onToggle,
  });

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
            Text('本场景终端队列', style: t.sectionLabelStyle),
            const SizedBox(width: 8),
            if (reviewCount > 0)
              SynapBadge(
                label: '$reviewCount 份草稿待审阅',
                tone: SynapTone.warn,
              )
            else
              SynapBadge(
                label: '$queueCount 条异步处理中',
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
