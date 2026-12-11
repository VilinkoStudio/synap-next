import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/scene_model.dart';
import '../views/create_form.dart';

/// 远端构造入口与离线演示终端。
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
    final reviewCount = demoQueue.where((e) => e.status == TerminalStatus.awaitingReview).length;
    final totalCount = demoQueue.length;
    final hint = _isLive ? '输入 /new 新建记录…'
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
              if (demoQueue.isNotEmpty) ...[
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
