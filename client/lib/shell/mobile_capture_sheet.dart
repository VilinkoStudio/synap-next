import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/record_actions.dart';
import '../backend/workspace_pages.dart';
import '../store/projection_rows.dart';
import '../views/create_form.dart';
import 'scene_actions.dart';

/// 记一条之后要露出当前页面的场景终端，可选先打开某个情景页。
class MobileTerminalRequest {
  const MobileTerminalRequest(this.contextId);
  final String? contextId;
}

/// 移动端统一录入：直写当前真实库。
///
/// 默认情景只来自 [initialContext]（实体页根上的 Context）。
/// 其它情景在打开时按需读 `synap.workspace/contexts`，不走会话里的情景目录。
class MobileCaptureSheet extends StatefulWidget {
  const MobileCaptureSheet({
    super.key,
    required this.controller,
    required this.session,
    required this.workspace,
    this.initialContext,
    this.initialLabel,
  });
  final TextEditingController controller;
  final LiveSessionController session;
  final WorkspaceController workspace;
  final String? initialContext;
  final String? initialLabel;
  @override
  State<MobileCaptureSheet> createState() => _MobileCaptureSheetState();
}

class _MobileCaptureSheetState extends State<MobileCaptureSheet> {
  late String target = widget.initialContext ?? '';
  final contexts = <String, String>{};
  final focus = FocusNode();
  bool saving = false;
  bool loading = false;
  String? error;
  QuickRecord? get writer => QuickRecord.fromCatalog(widget.session.catalog);
  String? get contextId => target.isEmpty ? null : target;
  bool get _composing => widget.controller.value.composing.isValid;

  @override
  void initState() {
    super.initState();
    final id = widget.initialContext;
    final label = widget.initialLabel;
    if (id != null && id.isNotEmpty) {
      contexts[id] = (label == null || label.trim().isEmpty)
          ? id
          : label.trim();
    }
    _loadContexts();
  }

  @override
  void dispose() {
    focus.dispose();
    super.dispose();
  }

  Future<void> _loadContexts() async {
    final session = widget.session;
    final backend = session.backend;
    if (backend == null || !session.projections.contains(workspaceContexts)) {
      return;
    }
    setState(() => loading = true);
    try {
      final rows = await readProjectionRows<({String id, String title})>(
        backend,
        projection: workspaceContexts,
        fromRow: (row) {
          final raw = row['id'];
          final id = raw is Map
              ? raw[r'$ref'] as String?
              : raw is String
              ? raw
              : null;
          final title = row['title'];
          final label = title is String && title.trim().isNotEmpty
              ? title.trim()
              : (id ?? '');
          return (id: id ?? '', title: label);
        },
      );
      if (!mounted || !identical(backend, widget.session.backend)) return;
      setState(() {
        for (final row in rows) {
          if (row.id.isNotEmpty) contexts[row.id] = row.title;
        }
      });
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

  Future<void> submit({bool form = false}) async {
    if (_composing) return;
    final raw = widget.controller.text;
    final backend = widget.session.backend;
    if (saving || (!form && raw.trim().isEmpty) || backend == null) {
      return;
    }
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final String? id;
      if (form) {
        id = await openCreateForm(
          context,
          backend,
          widget.session.catalog,
          create: (schema, args) =>
              createInScene(backend, schema, args, contextId),
        );
        if (id == null) return;
      } else {
        id = await writer!.save(backend, raw, contextId: contextId);
      }
      if (!mounted || !identical(backend, widget.session.backend)) return;
      if (!form && widget.controller.text == raw) widget.controller.clear();
      await _finish(id);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  Future<void> _moreCreate() async {
    if (_composing) return;
    final backend = widget.session.backend;
    if (saving || backend == null) return;
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final id = await showSceneCreateMenu(
        context,
        backend: backend,
        workspace: widget.workspace,
        destination: (id: contextId),
        initialText: widget.controller.text,
      );
      if (id == null) return;
      if (!mounted || !identical(backend, widget.session.backend)) return;
      widget.controller.clear();
      await _finish(id);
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

  Future<void> _dismiss() async {
    if (saving) return;
    await _finish(null);
  }

  String? get _scopeHint {
    final id = contextId;
    if (id == null) return null;
    final label = contexts[id];
    final name = (label == null || label.trim().isEmpty) ? id : label.trim();
    return '将记入「$name」';
  }

  @override
  Widget build(BuildContext context) {
    final choices = contexts.entries.toList();
    final hint = _scopeHint;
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
                  IconButton(
                    tooltip: '关闭',
                    onPressed: saving ? null : _dismiss,
                    icon: const Icon(Icons.close),
                  ),
                ],
              ),
              if (hint != null) ...[
                Text(hint, style: Theme.of(context).textTheme.bodyMedium),
                const SizedBox(height: 8),
              ],
              if (loading) const LinearProgressIndicator(),
              if (choices.isNotEmpty)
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
                      : (id) => setState(() => target = id ?? ''),
                ),
              if (writer != null) ...[
                const SizedBox(height: 12),
                TextField(
                  controller: widget.controller,
                  focusNode: focus,
                  autofocus: true,
                  enabled: !saving,
                  keyboardType: TextInputType.multiline,
                  textInputAction: TextInputAction.newline,
                  minLines: 2,
                  maxLines: 5,
                  decoration: const InputDecoration(hintText: '记下此刻的想法…'),
                ),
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
                    : () => submit(form: true),
                child: const Text('按类型新建'),
              ),
              if (widget.session.mode == BackendMode.localFfi &&
                  widget.session.backend != null)
                TextButton.icon(
                  icon: const Icon(Icons.chat_outlined),
                  onPressed: saving ? null : _openTerminal,
                  label: const Text('打开场景终端'),
                ),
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
