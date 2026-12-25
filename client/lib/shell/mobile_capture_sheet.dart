import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/record_actions.dart';
import '../backend/writing_host.dart';
import '../design/markdown/markdown_editor.dart' show MarkdownUndo;
import '../design/synap_tokens.dart';
import '../views/create_form.dart';
import '../writing/writing.dart';
import '../writing/writing_view.dart';
import 'capture_destination.dart';
import 'scene_actions.dart';

/// 记一条之后要露出当前页面的场景终端，可选先打开某个情景页。
class MobileTerminalRequest {
  const MobileTerminalRequest(this.contextId);
  final String? contextId;
}

/// 录入成功后带回写入的实体和当时的归属，供保存提示展示。
class MobileCaptureSaved {
  const MobileCaptureSaved(this.id, {this.into});
  final String id;
  final String? into;
}

/// 移动端统一录入：直写当前真实库。
///
/// 默认情景只来自 [initialContext]（实体页根上的 Context）。
/// 其它情景在打开时按需读 `synap.workspace/contexts`，不走会话里的情景目录。
class MobileCaptureSheet extends StatefulWidget {
  const MobileCaptureSheet({
    super.key,
    required this.writing,
    required this.session,
    required this.viewport,
    this.initialContext,
    this.initialLabel,
  });
  final Writing writing;
  final LiveSessionController session;
  final WorkspaceViewport viewport;
  final String? initialContext;
  final String? initialLabel;
  @override
  State<MobileCaptureSheet> createState() => _MobileCaptureSheetState();
}

class _MobileCaptureSheetState extends State<MobileCaptureSheet> {
  late final WorkspaceOrigin _openedAt;
  bool _stillCurrent() {
    if (_openedAt.isCurrent) return true;
    setState(() => error = '当前页面已变化，请重新打开录入');
    return false;
  }

  Writing get writing => widget.writing;

  /// 人特意选过的去处，没选就是打开时所在的情景。空串是不指定。
  String get target => switch (writing.target) {
    NewRecord(chosen: true, :final context) => context ?? '',
    _ => widget.initialContext ?? '',
  };
  final contexts = <String, String>{};
  final focus = FocusNode();
  bool saving = false;
  bool loading = false;
  String? error;
  QuickRecord? get writer => QuickRecord.fromCatalog(widget.session.catalog);
  String? get contextId => target.isEmpty ? null : target;

  @override
  void initState() {
    super.initState();
    _openedAt = widget.viewport.origin;
    final id = widget.initialContext;
    final label = widget.initialLabel;
    if (id != null && id.isNotEmpty) {
      contexts[id] = (label == null || label.trim().isEmpty)
          ? id
          : label.trim();
    }
    if (writing.target case NewRecord(
      chosen: true,
      :final context?,
      :final into,
    )) {
      contexts.putIfAbsent(context, () => into ?? context);
    }
    _aim();
    writing.addListener(_changed);
    _loadContexts();
  }

  @override
  void dispose() {
    writing.removeListener(_changed);
    focus.dispose();
    super.dispose();
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  NewRecord _record({required bool chosen, required String id}) => NewRecord(
    place: switch (writing.target) {
      NewRecord(:final place) => place,
      BodyEdit() => '',
    },
    context: id.isEmpty ? null : id,
    into: id.isEmpty ? null : captureDestinationLabel(id, contexts),
    chosen: chosen,
  );

  /// 没特意选过去处时，草稿跟着记下打开时所在的情景。
  void _aim() {
    if (writing.target case NewRecord(chosen: false)) {
      writing.aim(_record(chosen: false, id: target));
    }
  }

  Future<void> _loadContexts() async {
    final session = widget.session;
    final backend = session.backend;
    if (backend == null) {
      return;
    }
    setState(() => loading = true);
    try {
      final loaded = await loadCaptureContexts(session);
      if (!mounted || !identical(backend, widget.session.backend)) return;
      setState(() => contexts.addAll(loaded));
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => loading = false);
    }
  }

  Future<void> _releaseIme() async {
    focus.unfocus();
    FocusManager.instance.primaryFocus?.unfocus();
    await Future<void>.delayed(Duration.zero);
  }

  Future<void> _finish(Object? result) async {
    await _releaseIme();
    if (!mounted) return;
    Navigator.pop(context, result);
  }

  Future<WritingReceipt?> _submit() => writing.submit(
    to: writing.isEdit
        ? null
        : () async {
            if (!_openedAt.isCurrent) {
              throw StateError('当前页面已变化，请重新保存');
            }
            return switch (writing.target) {
              NewRecord(:final chosen) => _record(chosen: chosen, id: target),
              final other => other,
            };
          },
  );

  Future<void> submit() async {
    if (saving || writing.isBlank || !_stillCurrent()) return;
    final into = _into;
    setState(() => saving = true);
    final receipt = await _submit();
    if (!mounted) return;
    setState(() => saving = false);
    // 保存期间又写了字的，留在这里接着写。
    if (receipt != null && writing.isOver) {
      await _finish(MobileCaptureSaved(receipt.entity, into: into));
    }
  }

  String? get _into =>
      contextId == null ? null : captureDestinationLabel(contextId, contexts);

  Future<void> _form() async {
    final backend = widget.session.backend;
    if (saving || backend == null || !_stillCurrent()) return;
    final target = contextId;
    final into = _into;
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final id = await openCreateForm(
        context,
        backend,
        widget.session.catalog,
        create: (schema, args) {
          if (!mounted || !_openedAt.isCurrent) {
            throw StateError('当前页面已变化，请重新保存');
          }
          return createInScene(backend, schema, args, target);
        },
      );
      if (id == null ||
          !mounted ||
          !identical(backend, widget.session.backend) ||
          !_openedAt.isCurrent) {
        return;
      }
      await _finish(MobileCaptureSaved(id, into: into));
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  Future<void> _moreCreate() async {
    if (!_stillCurrent()) return;
    final backend = widget.session.backend;
    if (saving || backend == null) return;
    final target = contextId;
    final into = _into;
    final text = writing.text.text;
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final id = await showSceneCreateMenu(
        context,
        backend: backend,
        viewport: widget.viewport,
        destination: (id: target),
        initialText: text,
        writing: writing,
      );
      if (id == null) return;
      await writing.consumed(text);
      if (!mounted ||
          !identical(backend, widget.session.backend) ||
          !_openedAt.isCurrent) {
        return;
      }
      await _finish(MobileCaptureSaved(id, into: into));
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  Future<void> _openTerminal() async {
    if (saving) return;
    await _finish(MobileTerminalRequest(contextId));
  }

  Future<void> _openExpandedEditor() async {
    if (saving || writer == null) return;
    await _releaseIme();
    if (!mounted) return;
    final into = _into;
    final receipt = await openWritingPage(
      context,
      writing,
      title: _scopeHint,
      onSubmit: _submit,
    );
    if (receipt != null && mounted) {
      await _finish(MobileCaptureSaved(receipt.entity, into: into));
    }
  }

  Future<void> _dismiss() async {
    if (saving) return;
    await _finish(null);
  }

  String get _scopeHint {
    if (writing.isEdit) return '接着改刚保存的那条';
    final id = contextId;
    if (id == null) return '将记入$captureLibraryLabel';
    return '将记入「${captureDestinationLabel(id, contexts)}」';
  }

  @override
  Widget build(BuildContext context) {
    final choices = contexts.entries.toList();
    return PopScope(
      canPop: !saving,
      child: SafeArea(
        child: SingleChildScrollView(
          padding: EdgeInsets.fromLTRB(
            20,
            16,
            20,
            16 + MediaQuery.viewInsetsOf(context).bottom,
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      '记一条',
                      style: Theme.of(context).textTheme.titleLarge,
                    ),
                  ),
                  if (writer != null)
                    IconButton(
                      tooltip: '展开写作',
                      onPressed: saving ? null : _openExpandedEditor,
                      icon: const Icon(Icons.open_in_full_rounded, size: 19),
                    ),
                  IconButton(
                    tooltip: '关闭',
                    onPressed: saving ? null : _dismiss,
                    icon: const Icon(Icons.close),
                  ),
                ],
              ),
              Text(
                _scopeHint,
                style: SynapTokens.of(context).textStyle(SynapTextRole.caption),
              ),
              const SizedBox(height: 16),
              if (loading) const LinearProgressIndicator(),
              if (choices.isNotEmpty && !writing.isEdit)
                DropdownButtonFormField<String>(
                  isExpanded: true,
                  initialValue: choices.any((e) => e.key == target)
                      ? target
                      : '',
                  decoration: const InputDecoration(labelText: '记入情景'),
                  items: [
                    const DropdownMenuItem(value: '', child: Text('不指定情景')),
                    for (final e in choices)
                      DropdownMenuItem(
                        value: e.key,
                        child: Text(e.value, overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: saving
                      ? null
                      : (id) =>
                            writing.aim(_record(chosen: true, id: id ?? '')),
                ),
              if (writer != null) ...[
                const SizedBox(height: 12),
                MarkdownUndo(
                  controller: writing.text,
                  child: TextField(
                    controller: writing.text,
                    focusNode: focus,
                    autofocus: true,
                    enabled: !saving,
                    keyboardType: TextInputType.multiline,
                    textInputAction: TextInputAction.newline,
                    minLines: 2,
                    maxLines: 5,
                    decoration: const InputDecoration(hintText: '记下此刻的想法…'),
                  ),
                ),
                const SizedBox(height: 4),
                WritingStatus(writing: writing),
                WritingTrouble(writing: writing),
                const SizedBox(height: 12),
                FilledButton(
                  onPressed: saving ? null : () => submit(),
                  child: Text(saving ? '保存中…' : '保存'),
                ),
              ],
              TextButton(
                onPressed: saving || widget.session.backend == null
                    ? null
                    : _moreCreate,
                child: const Text('更多创建'),
              ),
              TextButton(
                onPressed: saving || widget.session.backend == null
                    ? null
                    : _form,
                child: const Text('按类型新建'),
              ),
              if (widget.session.mode == BackendMode.localFfi &&
                  widget.session.backend != null)
                TextButton.icon(
                  icon: const Icon(Icons.chat_outlined),
                  onPressed: saving ? null : _openTerminal,
                  label: const Text('打开场景终端'),
                ),
              if (widget.session.writings case final shelf?)
                UnfinishedWritings(shelf: shelf, here: writing),
              if (error != null)
                Text(
                  error!,
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
