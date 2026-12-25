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
import '../design/markdown/markdown_editor.dart';
import '../design/markdown/markdown_view.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import '../store/range_store.dart';
import '../views/create_form.dart';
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

/// Drafts survive remounts keyed by viewport binding, page and drill-down.
final _composerDrafts = Expando<Map<String, String>>();
final _composerSaved =
    Expando<Map<String, ({String id, String text, String? into})>>();

String _composerSlot(WorkspaceViewport viewport) =>
    '${viewport.currentPage?.id ?? ''}\u0000${viewport.currentEntityId ?? ''}';

Map<String, String> _draftsOf(Object binding) =>
    _composerDrafts[binding] ??= <String, String>{};

Map<String, ({String id, String text, String? into})> _savedOf(Object binding) =>
    _composerSaved[binding] ??=
    <String, ({String id, String text, String? into})>{};

class _LiveSceneTerminalState extends State<LiveSceneTerminal> {
  final focus = FocusNode();
  final _expandedCtrl = TextEditingController();
  bool _expandedComposer = false;
  bool _expandedSending = false;
  String? _expandedError;
  _Panel? panel;
  String? selectedId, replyTo, completionId;
  ({String id, String text, String? into})? saved;
  bool collapsed = false;
  Timer? completionTimer;
  late Map<String, String> statuses;
  Object? _binding;
  String _slot = '';
  String draft = '';
  int _scope = 0;
  String? _rootContextId;
  // null follows the page. A selected null ID explicitly saves to the library.
  ({String? id, String? label})? _destination;

  String get scene => widget.viewport.currentPage?.id ?? 'workspace';
  LiveAiEntry? entry(String? id) =>
      widget.ai.entries.where((e) => e.id == id).firstOrNull;

  String? get _effectiveContextId =>
      _destination == null ? _rootContextId : _destination!.id;

  String _contextLabel(String id) {
    final viewport = widget.viewport;
    final page = viewport.currentPage;
    return viewport.workspace.contextTitle(id) ??
        (_destination?.id == id ? _destination?.label : null) ??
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

  void viewportChanged() => _adoptScope();

  void _adoptScope({bool notify = true}) {
    final backend = widget.session.backend;
    final binding = widget.viewport.binding;
    final slot = _composerSlot(widget.viewport);
    final bindingChanged = !identical(_binding, binding);
    final slotChanged = slot != _slot;
    if (!bindingChanged && !slotChanged) {
      if (notify && mounted) setState(() {});
      return;
    }
    _binding = binding;
    _slot = slot;
    draft = backend == null ? '' : (_draftsOf(binding)[slot] ?? '');
    saved = backend == null ? null : _savedOf(binding)[slot];
    _expandedError = null;
    if (_expandedCtrl.text != draft) {
      _expandedCtrl.value = TextEditingValue(
        text: draft,
        selection: TextSelection.collapsed(offset: draft.length),
      );
    }
    _scope++;
    _rootContextId = null;
    _destination = null;
    if (notify && mounted) setState(() {});
    _refreshContext();
  }

  void rememberDraft(String text) {
    draft = text;
    final binding = _binding;
    if (binding == null || widget.session.backend == null) return;
    _draftsOf(binding)[_slot] = text;
  }

  void _clearSubmittedDraft(
    Object binding,
    String slot,
    String submitted, {
    required bool live,
  }) {
    final drafts = _draftsOf(binding);
    if (drafts[slot] == submitted) drafts.remove(slot);
    if (live &&
        identical(_binding, binding) &&
        _slot == slot &&
        draft == submitted) {
      draft = '';
    }
  }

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
      _rootContextId = page.entityId;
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
      setState(() => _rootContextId = id);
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
    setState(() {
      final id = chosen.isEmpty ? null : chosen;
      _destination = (id: id, label: choices[chosen]);
    });
  }

  Future<String?> _resolveWriteTarget(WorkspaceViewport viewport) {
    final destination = _destination;
    return destination == null
        ? viewport.resolveCaptureContext()
        : Future.value(destination.id);
  }

  String? _savedInto(String? target) =>
      target == null ? null : _contextLabel(target);

  void _restoreDestination(Object binding, String slot) {
    if (identical(_binding, binding) && _slot == slot) _destination = null;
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
    widget.viewport.removeListener(viewportChanged);
    widget.session.removeListener(sessionChanged);
    widget.ai.removeListener(updated);
    completionTimer?.cancel();
    _expandedCtrl.dispose();
    focus.dispose();
    super.dispose();
  }

  void openEntity(String id) {
    setState(() => panel = null);
    widget.viewport.openEntity(id);
  }

  Future<String?> moreCreate(String text) async {
    final backend = widget.session.backend;
    if (backend == null) throw StateError('请先连接一个库');
    final viewport = widget.viewport;
    final origin = viewport.origin;
    final binding = viewport.binding;
    final slot = _composerSlot(viewport);
    final submittedDraft = draft;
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
    );
    if (id == null) return null;
    final live = _stillHere(origin, backend);
    _clearSubmittedDraft(binding, slot, submittedDraft, live: live);
    if (live) _restoreDestination(binding, slot);
    _storeSaved(
      binding,
      slot,
      (id: id, text: text.trim(), into: into),
      live: live,
    );
    if (live) setState(() {});
    return id;
  }

  Future<bool> submit(_Command? command, String text) async {
    if (command == _Command.createRecord) {
      final backend = widget.session.backend;
      if (backend == null) throw StateError('请先连接一个库');
      final viewport = widget.viewport;
      final origin = viewport.origin;
      final binding = viewport.binding;
      final slot = _composerSlot(viewport);
      final submittedDraft = draft;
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
      if (id != null) {
        final live = _stillHere(origin, backend);
        _clearSubmittedDraft(binding, slot, submittedDraft, live: live);
        if (live) {
          _restoreDestination(binding, slot);
          openEntity(id);
        }
      }
      return id != null;
    }
    final parent = entry(replyTo)?.id;
    if (command == null && parent == null) {
      final backend = widget.session.backend;
      if (backend == null) throw StateError('请先连接一个库');
      final writer = QuickRecord.fromCatalog(widget.session.catalog);
      if (writer == null) throw StateError('当前库不支持随手记，请用「更多创建」');
      final viewport = widget.viewport;
      final origin = viewport.origin;
      final binding = viewport.binding;
      final slot = _composerSlot(viewport);
      final submittedDraft = draft;
      final target = await _resolveWriteTarget(viewport);
      if (!_stillHere(origin, backend)) {
        throw StateError('当前页面已变化，请重新保存');
      }
      final into = _savedInto(target);
      final id = await writer.save(backend, text, contextId: target);
      final live = _stillHere(origin, backend);
      _clearSubmittedDraft(binding, slot, submittedDraft, live: live);
      if (live) _restoreDestination(binding, slot);
      _storeSaved(
        binding,
        slot,
        (id: id, text: text.trim(), into: into),
        live: live,
      );
      if (live) setState(() {});
      return true;
    }
    if (!widget.ai.isConfigured) {
      throw StateError(widget.ai.supported ? '请先设置 AI' : '当前连接不支持 AI');
    }
    final backend = widget.session.backend;
    final viewport = widget.viewport;
    final origin = viewport.origin;
    final binding = viewport.binding;
    final slot = _composerSlot(viewport);
    final submittedDraft = draft;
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
    final live = backend == null
        ? mounted && origin.isCurrentFor(widget.viewport)
        : _stillHere(origin, backend);
    if (backend != null) {
      _clearSubmittedDraft(binding, slot, submittedDraft, live: live);
    }
    if (live && replyTo == parent && parent != null) {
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

  void _openExpandedComposer() {
    setState(() {
      _expandedError = null;
      _expandedCtrl.value = TextEditingValue(
        text: draft,
        selection: TextSelection.collapsed(offset: draft.length),
      );
      _expandedComposer = true;
    });
  }

  void _collapseExpandedComposer() {
    if (_expandedSending) return;
    setState(() {
      _expandedError = null;
      _expandedComposer = false;
      _scope++;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) focus.requestFocus();
    });
  }

  Future<void> _submitExpanded() async {
    if (_expandedSending) return;
    final text = _expandedCtrl.text;
    if (text.trim().isEmpty) return;
    final scope = _scope;
    setState(() {
      _expandedSending = true;
      _expandedError = null;
    });
    try {
      final accepted = await submit(null, text);
      if (!mounted || scope != _scope) return;
      if (accepted && _expandedCtrl.text == text) {
        _expandedCtrl.clear();
        setState(() {
          _expandedComposer = false;
          _scope++;
        });
      }
    } catch (e) {
      if (mounted && scope == _scope) {
        setState(() => _expandedError = '提交失败 · $e');
      }
    } finally {
      if (mounted) setState(() => _expandedSending = false);
    }
  }

  Future<void> _moreCreateExpanded() async {
    if (_expandedSending) return;
    final text = _expandedCtrl.text;
    final scope = _scope;
    setState(() {
      _expandedSending = true;
      _expandedError = null;
    });
    try {
      final id = await moreCreate(text);
      if (!mounted || scope != _scope) return;
      if (id != null && _expandedCtrl.text == text) {
        _expandedCtrl.clear();
        setState(() {
          _expandedComposer = false;
          _scope++;
        });
      }
    } catch (e) {
      if (mounted && scope == _scope) {
        setState(() => _expandedError = '提交失败 · $e');
      }
    } finally {
      if (mounted) setState(() => _expandedSending = false);
    }
  }

  Widget _buildExpandedComposer(SynapTokens t) {
    final canSubmit = _expandedCtrl.text.trim().isNotEmpty && !_expandedSending;
    return Positioned.fill(
      child: ColoredBox(
        color: t.canvasBg.withValues(alpha: 0.72),
        child: Padding(
          padding: EdgeInsets.all(t.gap(SynapGap.md)),
          child: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 860),
              child: SynapSurface(
                padding: EdgeInsets.all(t.gap(SynapGap.md)),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Row(
                      children: [
                        if (widget.session.backend != null)
                          CaptureDestinationButton(
                            label: _effectiveContextLabel,
                            enabled: !_expandedSending,
                            onPressed: _pickCaptureDestination,
                          ),
                        const Spacer(),
                        SynapButton(
                          label: '收起',
                          icon: Icons.close_fullscreen_rounded,
                          kind: SynapButtonKind.ghost,
                          compact: true,
                          onPressed: _expandedSending
                              ? null
                              : _collapseExpandedComposer,
                        ),
                      ],
                    ),
                    const SizedBox(height: 10),
                    Expanded(
                      child: SynapMarkdownEditor(
                        controller: _expandedCtrl,
                        expand: true,
                        autofocus: true,
                        hintText: hint,
                        onChanged: (text) {
                          rememberDraft(text);
                          setState(() {});
                        },
                        onSubmit: _submitExpanded,
                        onCancel: _collapseExpandedComposer,
                      ),
                    ),
                    if (_expandedError != null) ...[
                      const SizedBox(height: 8),
                      Text(
                        _expandedError!,
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(color: t.danger),
                      ),
                    ],
                    const SizedBox(height: 10),
                    Row(
                      children: [
                        SynapButton(
                          label: '更多创建',
                          icon: Icons.add,
                          kind: SynapButtonKind.ghost,
                          compact: true,
                          onPressed: _expandedSending
                              ? null
                              : _moreCreateExpanded,
                        ),
                        const SizedBox(width: 8),
                        Expanded(
                          child: Text(
                            'Ctrl+Enter 记下 · Esc 收起',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: t.textStyle(SynapTextRole.caption),
                          ),
                        ),
                        SynapButton(
                          label: _expandedSending ? '提交中…' : '记下',
                          kind: SynapButtonKind.primary,
                          compact: true,
                          onPressed: canSubmit ? _submitExpanded : null,
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  bool escape() {
    if (_expandedComposer) {
      _collapseExpandedComposer();
    } else if (replyTo != null) {
      setState(() => replyTo = null);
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
                if (floating != null && !_expandedComposer)
                  Align(
                    alignment: Alignment.bottomCenter,
                    child: bounded(
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxHeight: 350),
                        child: floating,
                      ),
                    ),
                  ),
                if (_expandedComposer) _buildExpandedComposer(t),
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
                if (!_expandedComposer)
                  Padding(
                    padding: const EdgeInsets.only(top: 2, bottom: 14),
                    child: _TerminalComposer(
                      focus: focus,
                      reply: entry(replyTo),
                      configured: widget.ai.isConfigured,
                      supported: widget.ai.supported,
                      hint: hint,
                      draft: draft,
                      scope: _scope,
                      onDraft: rememberDraft,
                      onSubmit: submit,
                      onMoreCreate: moreCreate,
                      onSettings: widget.onSettings,
                      onCancelReply: () => setState(() => replyTo = null),
                      onExpand: _openExpandedComposer,
                      onHistory: entries.isEmpty
                          ? null
                          : () => setState(
                              () => panel = panel == _Panel.history
                                  ? null
                                  : _Panel.history,
                            ),
                      captureLabel: _effectiveContextLabel,
                      onCaptureTarget: widget.session.backend == null
                          ? null
                          : _pickCaptureDestination,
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
