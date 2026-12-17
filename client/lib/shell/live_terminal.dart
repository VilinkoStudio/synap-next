import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/ai_controller.dart';
import '../backend/live_session.dart';
import '../backend/record_actions.dart';
import '../backend/synap_backend.dart';
import '../backend/workspace_pages.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import '../store/range_store.dart';
import '../views/create_form.dart';

part 'terminal_activity.dart';
part 'terminal_composer.dart';
part 'terminal_review.dart';

class LiveSceneTerminal extends StatefulWidget {
  const LiveSceneTerminal({
    super.key,
    required this.session,
    required this.ai,
    this.sceneId,
    this.captureContext,
    this.onOpenEntity,
    this.stage,
    this.sceneTitle,
    required this.onSettings,
  });

  final LiveSessionController session;
  final AiController ai;
  final String? sceneId;

  /// Only a context can accept members. A projection or AI scene ID cannot.
  final String? captureContext;
  final ValueChanged<String>? onOpenEntity;
  final Widget? stage;
  final String? sceneTitle;
  final VoidCallback onSettings;

  @override
  State<LiveSceneTerminal> createState() => _LiveSceneTerminalState();
}

enum _Panel { history, tasks, entry }

class _LiveSceneTerminalState extends State<LiveSceneTerminal> {
  final focus = FocusNode();
  _Panel? panel;
  String? selectedId, replyTo, completionId;
  ({String id, String text})? saved;
  bool collapsed = false;
  Timer? completionTimer;
  late Map<String, String> statuses;

  String get scene =>
      widget.sceneId ??
      widget.session.currentEntityId ??
      widget.session.activeView ??
      'sys/timeline';
  LiveAiEntry? entry(String? id) =>
      widget.ai.entries.where((e) => e.id == id).firstOrNull;

  @override
  void initState() {
    super.initState();
    statuses = {for (final e in widget.ai.entries) e.id: e.status};
    widget.ai.addListener(updated);
  }

  @override
  void didUpdateWidget(LiveSceneTerminal old) {
    super.didUpdateWidget(old);
    if (old.ai != widget.ai) {
      old.ai.removeListener(updated);
      widget.ai.addListener(updated);
      statuses = {for (final e in widget.ai.entries) e.id: e.status};
    }
  }

  void updated() {
    final entries = widget.ai.entries;
    final finished = entries
        .where(
          (e) =>
              statuses.containsKey(e.id) &&
              statuses[e.id] != e.status &&
              (e.status == 'applied' || e.status == 'answered'),
        )
        .toList();
    statuses = {for (final e in entries) e.id: e.status};
    if (finished.isNotEmpty) {
      final answer = finished
          .where((e) => e.status == 'answered' && e.sceneId == scene)
          .lastOrNull;
      if (answer != null) {
        panel = _Panel.entry;
        selectedId = answer.id;
        collapsed = false;
      } else if (panel == _Panel.entry &&
          finished.any((e) => e.id == selectedId)) {
        panel = null;
      }
      completionId = finished.last.id;
      completionTimer?.cancel();
      completionTimer = Timer(const Duration(seconds: 3), () {
        if (mounted) setState(() => completionId = null);
      });
    }
    if (panel == _Panel.tasks &&
        !entries.any((e) => e.isRunning || e.needsAttention)) {
      panel = null;
    }
    setState(() {});
  }

  @override
  void dispose() {
    widget.ai.removeListener(updated);
    completionTimer?.cancel();
    focus.dispose();
    super.dispose();
  }

  void openEntity(String id) {
    setState(() => panel = null);
    (widget.onOpenEntity ?? widget.session.openEntity)(id);
  }

  Future<bool> submit(_Command? command, String text) async {
    if (command == _Command.createRecord) {
      final backend = widget.session.backend;
      if (backend == null) throw StateError('请先连接一个库');
      final id = await openCreateForm(
        context,
        backend,
        widget.session.catalog,
        initialText: text,
        create: (schema, args) =>
            createInScene(backend, schema, args, widget.captureContext),
      );
      if (id != null && mounted && identical(backend, widget.session.backend)) {
        openEntity(id);
      }
      return id != null;
    }
    final parent = entry(replyTo)?.id;
    if (command == null && parent == null) {
      final backend = widget.session.backend;
      if (backend == null) throw StateError('请先连接一个库');
      final writer = QuickRecord.fromCatalog(widget.session.catalog);
      if (writer == null) throw StateError('当前库不支持随手记，请用「按类型新建」');
      final id = await writer.save(
        backend,
        text,
        contextId: widget.captureContext,
      );
      if (mounted && identical(backend, widget.session.backend)) {
        setState(() => saved = (id: id, text: text.trim()));
      }
      return true;
    }
    if (!widget.ai.isConfigured) {
      throw StateError(widget.ai.supported ? '请先设置 AI' : '当前连接不支持 AI');
    }
    if (parent != null && command == null) {
      await widget.ai.draftAction(
        itemId: parent,
        action: 'follow_up',
        followUp: text,
      );
    } else {
      await widget.ai.enqueue(
        sceneId: scene,
        sceneTitle:
            widget.sceneTitle ?? widget.session.pageById(scene)?.title ?? scene,
        text: text,
        intentHint: command?.hint,
      );
    }
    if (mounted && replyTo == parent && parent != null) {
      setState(() => replyTo = null);
    }
    return true;
  }

  void showEntry(LiveAiEntry e) {
    setState(() {
      panel = _Panel.entry;
      selectedId = e.id;
      collapsed = false;
    });
  }

  Future<void> review(LiveAiEntry e) {
    final session = widget.session, ai = widget.ai;
    final owner = session.backend;
    return showDialog<void>(
      context: context,
      useRootNavigator: false,
      builder: (_) => _Review(entry: e, ai: ai, session: session, owner: owner),
    );
  }

  bool escape() {
    if (replyTo != null) {
      setState(() => replyTo = null);
    } else if (panel != null) {
      setState(() => panel = null);
    } else if (saved != null) {
      setState(() => saved = null);
    } else {
      return false;
    }
    return true;
  }

  Widget? floatingPanel(List<LiveAiEntry> entries, List<LiveAiEntry> tasks) {
    final selected = entry(selectedId);
    switch (panel) {
      case null:
        return null;
      case _Panel.history:
      case _Panel.tasks:
        final history = panel == _Panel.history;
        return _EntryList(
          title: history ? 'AI 对话记录' : '全部后台任务',
          entries: history ? entries.reversed.toList() : tasks,
          onClose: () => setState(() => panel = null),
          onOpen: (e) =>
              e.status == 'awaiting_review' ? review(e) : showEntry(e),
        );
      case _Panel.entry:
        if (selected == null) return null;
        return _EntryDetail(
          key: ValueKey(selected.id),
          entry: selected,
          collapsed: collapsed,
          onCollapse: () => setState(() => collapsed = !collapsed),
          onClose: () => setState(() => panel = null),
          onOpenEntity: openEntity,
          onReview: () => review(selected),
          onRetry: () =>
              widget.ai.draftAction(itemId: selected.id, action: 'retry'),
          onFollow: () {
            setState(() => replyTo = selected.id);
            focus.requestFocus();
          },
          onParent: entry(selected.parentId) == null
              ? null
              : () => showEntry(entry(selected.parentId)!),
        );
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final entries = widget.ai.entries
        .where((e) => e.isVisibleInTerminal)
        .toList();
    final tasks = entries
        .where((e) => e.isRunning || e.needsAttention)
        .toList();
    // Prefer active work in this scene, then work still running elsewhere.
    final active =
        tasks
            .where((e) => e.sceneId == scene && e.status == 'processing')
            .firstOrNull ??
        tasks.where((e) => e.status == 'processing').firstOrNull ??
        tasks.where((e) => e.isRunning).firstOrNull ??
        tasks.firstOrNull;
    final done = entry(completionId);
    final floating = floatingPanel(entries, tasks);
    Widget bounded(Widget child) => Center(
      heightFactor: 1,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 780),
        child: Padding(
          padding: EdgeInsets.symmetric(horizontal: t.gap(SynapGap.sm)),
          child: child,
        ),
      ),
    );
    return Focus(
      canRequestFocus: false,
      onKeyEvent: (_, event) =>
          event is KeyDownEvent &&
              event.logicalKey == LogicalKeyboardKey.escape &&
              escape()
          ? KeyEventResult.handled
          : KeyEventResult.ignored,
      child: Column(
        children: [
          Expanded(
            child: Stack(
              fit: StackFit.expand,
              children: [
                widget.stage ?? const SizedBox.shrink(),
                if (floating != null)
                  Align(
                    alignment: Alignment.bottomCenter,
                    child: bounded(
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxHeight: 350),
                        child: floating,
                      ),
                    ),
                  ),
              ],
            ),
          ),
          bounded(
            Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (saved case final record?)
                  Row(
                    children: [
                      Icon(Icons.check_circle_outline, size: 16, color: t.ok),
                      SizedBox(width: t.gap(SynapGap.xs)),
                      Text('已记下', style: t.textStyle(SynapTextRole.caption)),
                      Expanded(
                        child: TextButton(
                          onPressed: () {
                            setState(() => saved = null);
                            openEntity(record.id);
                          },
                          child: Row(
                            children: [
                              Expanded(
                                child: Text(
                                  record.text,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              const Text('查看'),
                              const Icon(Icons.chevron_right, size: 16),
                            ],
                          ),
                        ),
                      ),
                      IconButton(
                        tooltip: '收起保存提示',
                        onPressed: () => setState(() => saved = null),
                        icon: const Icon(Icons.close, size: 16),
                      ),
                    ],
                  ),
                if (done != null)
                  _CompletionNotice(
                    entry: done,
                    onOpen: () {
                      if (done.outputs.isEmpty) {
                        showEntry(done);
                      } else {
                        openEntity(done.outputs.first);
                      }
                    },
                  ),
                if (active != null)
                  Row(
                    children: [
                      Expanded(
                        child: _TaskCapsule(
                          entry: active,
                          configured: widget.ai.isConfigured,
                          onTap: () {
                            if (active.status == 'awaiting_review') {
                              review(active);
                              return;
                            }
                            if (panel == _Panel.entry &&
                                selectedId == active.id) {
                              setState(() => panel = null);
                            } else {
                              showEntry(active);
                            }
                          },
                        ),
                      ),
                      Tooltip(
                        message: '全部后台任务（${tasks.length}）',
                        child: SynapButton(
                          icon: Icons.view_list_outlined,
                          label: '后台任务 · ${tasks.length}',
                          compact: true,
                          kind: panel == _Panel.tasks
                              ? SynapButtonKind.secondary
                              : SynapButtonKind.ghost,
                          onPressed: () => setState(
                            () => panel = panel == _Panel.tasks
                                ? null
                                : _Panel.tasks,
                          ),
                        ),
                      ),
                    ],
                  ),
                Padding(
                  padding: EdgeInsets.symmetric(vertical: t.gap(SynapGap.xs)),
                  child: _TerminalComposer(
                    focus: focus,
                    reply: entry(replyTo),
                    configured: widget.ai.isConfigured,
                    supported: widget.ai.supported,
                    onSubmit: submit,
                    onSettings: widget.onSettings,
                    onCancelReply: () => setState(() => replyTo = null),
                    onHistory: entries.isEmpty
                        ? null
                        : () => setState(
                            () => panel = panel == _Panel.history
                                ? null
                                : _Panel.history,
                          ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
