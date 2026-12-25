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
import '../design/markdown/markdown_controller.dart';
import '../design/markdown/markdown_editor.dart' show MarkdownUndo;
import '../design/markdown/markdown_view.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import '../store/range_store.dart';
import '../views/create_form.dart';
import '../writing/writing.dart';
import '../writing/writing_view.dart';
import 'capture_destination.dart';
import 'scene_actions.dart';

part 'terminal_activity.dart';
part 'terminal_composer.dart';
part 'terminal_review.dart';

class LiveSceneTerminal extends StatefulWidget {
  const LiveSceneTerminal({
    super.key,
    required this.session,
    required this.viewport,
    required this.ai,
    this.stage,
    required this.onSettings,
  });

  final LiveSessionController session;
  final WorkspaceViewport viewport;
  final AiController ai;
  final Widget? stage;
  final VoidCallback onSettings;

  @override
  State<LiveSceneTerminal> createState() => _LiveSceneTerminalState();
}

enum _Panel { history, tasks, entry }

/// What was just saved, per viewport binding, page and drill-down.
final _composerSaved =
    Expando<Map<String, ({String id, String text, String? into})>>();

Map<String, ({String id, String text, String? into})> _savedOf(
  Object binding,
) => _composerSaved[binding] ??=
    <String, ({String id, String text, String? into})>{};

class _LiveSceneTerminalState extends State<LiveSceneTerminal> {
  final focus = FocusNode();

  /// 正在写的这一份。文字、草稿和保存都归它，这里只是它的界面。
  Writing? _writing;
  WritingShelf? _shelf;

  /// 没有连接时也能打字，只是没地方存。
  final _unbound = MarkdownController();
  MarkdownController get _input => _writing?.text ?? _unbound;
  bool _expanded = false;
  _Panel? panel;
  String? selectedId, replyTo, completionId;
  ({String id, String text, String? into})? saved;
  bool collapsed = false;
  Timer? completionTimer;
  late Map<String, String> statuses;
  Object? _binding;
  String _slot = '';
  int _scope = 0;
  String? _rootContextId;

  String get scene => widget.viewport.currentPage?.id ?? 'workspace';
  LiveAiEntry? entry(String? id) =>
      widget.ai.entries.where((e) => e.id == id).firstOrNull;

  /// 人特意选过的去处；没选就跟着页面走。
  NewRecord? get _chosen => switch (_writing?.target) {
    NewRecord(chosen: true) && final target => target,
    _ => null,
  };

  String? get _effectiveContextId {
    final chosen = _chosen;
    return chosen == null ? _rootContextId : chosen.context;
  }

  String _contextLabel(String id) {
    final viewport = widget.viewport;
    final page = viewport.currentPage;
    final chosen = _chosen;
    return viewport.workspace.contextTitle(id) ??
        (chosen?.context == id ? chosen?.into : null) ??
        (page?.entityId == id ? page?.title : null) ??
        id;
  }

  String get _effectiveContextLabel {
    final id = _effectiveContextId;
    return id == null ? captureLibraryLabel : _contextLabel(id);
  }

  String get hint {
    if (replyTo != null) return '继续追问…';
    if (_effectiveContextId != null) {
      return '在「$_effectiveContextLabel」里记下一点什么…';
    }
    return '记下此刻的想法…';
  }

  @override
  void initState() {
    super.initState();
    statuses = {for (final e in widget.ai.entries) e.id: e.status};
    widget.ai.addListener(updated);
    widget.session.addListener(sessionChanged);
    widget.viewport.addListener(viewportChanged);
    _adoptScope(notify: false);
  }

  @override
  void didUpdateWidget(LiveSceneTerminal old) {
    super.didUpdateWidget(old);
    if (old.ai != widget.ai) {
      old.ai.removeListener(updated);
      widget.ai.addListener(updated);
      statuses = {for (final e in widget.ai.entries) e.id: e.status};
    }
    if (old.session != widget.session) {
      old.session.removeListener(sessionChanged);
      widget.session.addListener(sessionChanged);
    }
    if (old.viewport != widget.viewport) {
      old.viewport.removeListener(viewportChanged);
      widget.viewport.addListener(viewportChanged);
    }
    if (old.session != widget.session || old.viewport != widget.viewport) {
      _adoptScope();
    }
  }

  void sessionChanged() => _adoptScope();

  void _shelfChanged() {
    if (mounted) _adoptScope();
  }

  void viewportChanged() => _adoptScope();

  void _adoptScope({bool notify = true}) {
    final backend = widget.session.backend;
    final binding = widget.viewport.binding;
    final slot = writingPlace(widget.viewport);
    final moved = !identical(_binding, binding) || slot != _slot;
    _binding = binding;
    _slot = slot;
    final shelf = widget.session.writings;
    if (!identical(shelf, _shelf)) {
      _shelf?.removeListener(_shelfChanged);
      _shelf = shelf?..addListener(_shelfChanged);
    }
    final writing = shelf?.at(widget.viewport, slot);
    final other = !identical(writing, _writing);
    _writing = writing;
    if (moved || other) {
      _scope++;
      _classify();
    }
    if (moved) {
      saved = backend == null ? null : _savedOf(binding)[slot];
      _rootContextId = null;
    }
    if (notify && mounted) setState(() {});
    if (moved) {
      _refreshContext();
    } else if (other) {
      _follow(_rootContextId);
    }
  }

  /// 命令和给 AI 的追问不是正文，不存成草稿，也不会被当成一篇写作列出来。
  void _classify() =>
      _writing?.paused = replyTo != null || _Command.parse(_input.text) != null;

  void _replyTo(String? id) {
    setState(() => replyTo = id);
    _classify();
  }

  /// 页面自己的情景。人没特意选去处时，草稿跟着记下它。
  void _follow(String? contextId) {
    _rootContextId = contextId;
    final target = _writing?.target;
    if (target is NewRecord && !target.chosen) {
      _writing!.aim(_recordIn(contextId));
    }
  }

  NewRecord _recordIn(String? contextId, {bool chosen = false}) => NewRecord(
    place: _slot,
    context: contextId,
    into: contextId == null ? null : _contextLabel(contextId),
    chosen: chosen,
  );

  void _storeSaved(
    Object binding,
    String slot,
    ({String id, String text, String? into}) record, {
    required bool live,
  }) {
    _savedOf(binding)[slot] = record;
    if (live && identical(_binding, binding) && _slot == slot) saved = record;
  }

  bool _stillHere(WorkspaceOrigin origin, SynapBackend backend) =>
      mounted &&
      origin.isCurrentFor(widget.viewport) &&
      identical(backend, widget.session.backend);

  Future<void> _refreshContext() async {
    final scope = _scope;
    final viewport = widget.viewport;
    final origin = viewport.origin;
    final page = viewport.currentPage;
    if (viewport.currentEntityId != null ||
        page == null ||
        page.entityId == null) {
      return;
    }
    if (viewport.workspace.groupOf(page) == PageGroup.contexts) {
      _follow(page.entityId);
      return;
    }
    // A page can arrive before the capability projection's first frame.
    try {
      final id = await viewport.resolveCaptureContext();
      if (!mounted ||
          scope != _scope ||
          !origin.isCurrent ||
          id == _rootContextId) {
        return;
      }
      setState(() => _follow(id));
    } catch (error) {
      // Saving always resolves the target again; never retry as unscoped.
      if (mounted && scope == _scope && origin.isCurrent) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('读取记录归属失败：$error')));
      }
    }
  }

  Future<void> _pickCaptureDestination() async {
    final scope = _scope;
    final origin = widget.viewport.origin;
    final Map<String, String> choices;
    try {
      choices = await loadCaptureContexts(widget.session);
    } catch (error) {
      if (mounted && scope == _scope && origin.isCurrent) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('读取情景失败：$error')));
      }
      return;
    }
    if (!mounted || scope != _scope || !origin.isCurrent) return;
    final root = _rootContextId;
    if (root != null) choices.putIfAbsent(root, () => _contextLabel(root));
    final chosen = await showCaptureDestinationSheet(
      context,
      selected: _effectiveContextId,
      contexts: choices,
    );
    if (!mounted || scope != _scope || !origin.isCurrent || chosen == null) {
      return;
    }
    final id = chosen.isEmpty ? null : chosen;
    setState(
      () => _writing?.aim(
        NewRecord(
          place: _slot,
          context: id,
          into: choices[chosen],
          chosen: true,
        ),
      ),
    );
  }

  Future<String?> _resolveWriteTarget(WorkspaceViewport viewport) {
    final chosen = _chosen;
    return chosen == null
        ? viewport.resolveCaptureContext()
        : Future.value(chosen.context);
  }

  String? _savedInto(String? target) =>
      target == null ? null : _contextLabel(target);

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
    widget.viewport.removeListener(viewportChanged);
    widget.session.removeListener(sessionChanged);
    widget.ai.removeListener(updated);
    completionTimer?.cancel();
    _shelf?.removeListener(_shelfChanged);
    _unbound.dispose();
    focus.dispose();
    super.dispose();
  }

  void openEntity(String id) {
    setState(() => panel = null);
    widget.viewport.openEntity(id);
  }

  Future<String?> moreCreate() async {
    final backend = widget.session.backend;
    final writing = _writing;
    if (backend == null || writing == null) throw StateError('请先连接一个库');
    final viewport = widget.viewport;
    final origin = viewport.origin;
    final binding = viewport.binding;
    final slot = writingPlace(viewport);
    final text = writing.text.text;
    final target = await _resolveWriteTarget(viewport);
    if (!mounted) return null;
    if (!_stillHere(origin, backend)) {
      throw StateError('当前页面已变化，请重新保存');
    }
    final into = _savedInto(target);
    final id = await showSceneCreateMenu(
      context,
      backend: backend,
      viewport: viewport,
      initialText: text,
      destination: (id: target),
      writing: writing,
    );
    if (id == null) return null;
    await writing.consumed(text);
    final live = _stillHere(origin, backend);
    _storeSaved(binding, slot, (
      id: id,
      text: text.trim(),
      into: into,
    ), live: live);
    if (live) setState(() {});
    return id;
  }

  /// 把正在写的这份正式保存一次。没成时原因在写作自己身上。
  Future<bool> _save() async {
    final backend = widget.session.backend;
    final writing = _writing;
    if (backend == null || writing == null) throw StateError('请先连接一个库');
    final viewport = widget.viewport;
    final origin = viewport.origin;
    final binding = viewport.binding;
    final slot = writingPlace(viewport);
    final text = writing.text.text;
    // 接着改刚保存的那条时，去处还是原来的。
    var into = writing.isEdit ? _savedOf(binding)[slot]?.into : null;
    final receipt = await writing.submit(
      // 去处在保存前重新核对，核对时页面不能已经换掉。
      to: writing.isEdit
          ? null
          : () async {
              final chosen = _chosen != null;
              final target = await _resolveWriteTarget(viewport);
              if (!_stillHere(origin, backend)) {
                throw StateError('当前页面已变化，请重新保存');
              }
              into = _savedInto(target);
              return _recordIn(target, chosen: chosen);
            },
    );
    if (receipt == null) return false;
    final live = _stillHere(origin, backend);
    _storeSaved(binding, slot, (
      id: receipt.entity,
      text: text.trim(),
      into: into,
    ), live: live);
    if (mounted) {
      setState(() {
        if (writing.isOver) _expanded = false;
      });
    }
    return true;
  }

  Future<bool> submit(_Command? command, String text) async {
    final used = _input.text;
    final writing = _writing;
    if (command == _Command.createRecord) {
      final backend = widget.session.backend;
      if (backend == null) throw StateError('请先连接一个库');
      final viewport = widget.viewport;
      final origin = viewport.origin;
      final target = await _resolveWriteTarget(viewport);
      if (!mounted) return false;
      if (!_stillHere(origin, backend)) {
        throw StateError('当前页面已变化，请重新保存');
      }
      final id = await openCreateForm(
        context,
        backend,
        widget.session.catalog,
        initialText: text,
        create: (schema, args) {
          if (!_stillHere(origin, backend)) {
            throw StateError('当前页面已变化，请重新保存');
          }
          return createInScene(backend, schema, args, target);
        },
      );
      if (id == null) return false;
      await writing?.consumed(used);
      if (_stillHere(origin, backend)) openEntity(id);
      return true;
    }
    final parent = entry(replyTo)?.id;
    if (command == null && parent == null) return _save();
    if (!widget.ai.isConfigured) {
      throw StateError(widget.ai.supported ? '请先设置 AI' : '当前连接不支持 AI');
    }
    final viewport = widget.viewport;
    if (parent != null && command == null) {
      await widget.ai.draftAction(
        itemId: parent,
        action: 'follow_up',
        followUp: text,
      );
    } else {
      await widget.ai.enqueue(
        sceneId: scene,
        sceneTitle: viewport.currentPage?.title ?? '工作区',
        text: text,
        intentHint: command?.hint,
      );
    }
    if (writing == null) {
      _unbound.clear();
    } else {
      await writing.consumed(used);
    }
    if (mounted && replyTo == parent && parent != null) _replyTo(null);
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

  void _expand() => setState(() => _expanded = true);

  void _collapse() {
    setState(() => _expanded = false);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) focus.requestFocus();
    });
  }

  Future<void> _attempt(Future<void> Function() run) async {
    try {
      await run();
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('提交失败 · $error')));
      }
    }
  }

  /// 写到哪里。接着改刚保存的那条时没有选择，只说明一下。
  Widget _destinationOf(Writing writing) => writing.isEdit
      ? Text(
          '接着改刚保存的那条',
          style: SynapTokens.of(context).textStyle(SynapTextRole.caption),
        )
      : CaptureDestinationButton(
          label: _effectiveContextLabel,
          enabled: writing.state != WritingState.publishing,
          onPressed: _pickCaptureDestination,
        );

  Widget _buildExpanded(SynapTokens t, Writing writing) => Positioned.fill(
    child: ColoredBox(
      color: t.canvasBg.withValues(alpha: 0.72),
      child: Padding(
        padding: EdgeInsets.all(t.gap(SynapGap.md)),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 860),
            child: SynapSurface(
              padding: EdgeInsets.all(t.gap(SynapGap.md)),
              child: WritingSurface(
                writing: writing,
                header: _destinationOf(writing),
                submitLabel: '记下',
                hintText: hint,
                onSubmit: () => _attempt(_save),
                onClose: _collapse,
                onFocus: () => _attempt(() async {
                  await openWritingPage(
                    context,
                    writing,
                    title: _effectiveContextLabel,
                    submitLabel: '记下',
                    onSubmit: () async =>
                        await _save() ? writing.receipt : null,
                  );
                }),
                tools: [
                  SynapButton(
                    label: '更多创建',
                    icon: Icons.add,
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: () => _attempt(() async {
                      if (await moreCreate() != null && mounted) _collapse();
                    }),
                  ),
                  const SizedBox(width: 8),
                ],
              ),
            ),
          ),
        ),
      ),
    ),
  );

  bool escape() {
    if (_expanded) {
      _collapse();
    } else if (replyTo != null) {
      _replyTo(null);
    } else if (panel != null) {
      setState(() => panel = null);
    } else if (saved != null) {
      final binding = _binding;
      if (binding != null) _savedOf(binding).remove(_slot);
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
            _replyTo(selected.id);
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
    final writing = _writing;
    final expanded = _expanded && writing != null;
    Widget bounded(Widget child) => Center(
      heightFactor: 1,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: SynapLayout.column + 40),
        child: LayoutBuilder(
          builder: (context, constraints) => Padding(
            padding: EdgeInsets.symmetric(
              horizontal: constraints.maxWidth < SynapBreakpoints.padding
                  ? 8
                  : SynapLayout.margin(constraints.maxWidth),
            ),
            child: child,
          ),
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
                // 内容滚到输入框上沿时淡出，不被硬切一刀。
                Positioned(
                  left: 0,
                  right: 0,
                  bottom: 0,
                  height: 24,
                  child: IgnorePointer(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        gradient: LinearGradient(
                          begin: Alignment.topCenter,
                          end: Alignment.bottomCenter,
                          colors: [t.canvasBg.withValues(alpha: 0), t.canvasBg],
                        ),
                      ),
                    ),
                  ),
                ),
                if (floating != null && !expanded)
                  Align(
                    alignment: Alignment.bottomCenter,
                    child: bounded(
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxHeight: 350),
                        child: floating,
                      ),
                    ),
                  ),
                if (expanded) _buildExpanded(t, writing),
              ],
            ),
          ),
          bounded(
            Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (saved case final record?)
                  _SavedNotice(
                    record: record,
                    onOpen: () {
                      final binding = _binding;
                      if (binding != null) _savedOf(binding).remove(_slot);
                      setState(() => saved = null);
                      openEntity(record.id);
                    },
                    onDismiss: () {
                      final binding = _binding;
                      if (binding != null) _savedOf(binding).remove(_slot);
                      setState(() => saved = null);
                    },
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
                if (!expanded)
                  Padding(
                    padding: const EdgeInsets.only(top: 2, bottom: 14),
                    child: _TerminalComposer(
                      focus: focus,
                      reply: entry(replyTo),
                      configured: widget.ai.isConfigured,
                      supported: widget.ai.supported,
                      hint: hint,
                      input: _input,
                      writing: writing,
                      scope: _scope,
                      onChanged: _classify,
                      onSubmit: submit,
                      onMoreCreate: moreCreate,
                      onSettings: widget.onSettings,
                      onCancelReply: () => _replyTo(null),
                      onExpand: writing == null ? null : _expand,
                      onHistory: entries.isEmpty
                          ? null
                          : () => setState(
                              () => panel = panel == _Panel.history
                                  ? null
                                  : _Panel.history,
                            ),
                      destination: writing == null
                          ? null
                          : _destinationOf(writing),
                      unfinished: _shelf == null
                          ? null
                          : UnfinishedWritings(shelf: _shelf!, here: writing),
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
