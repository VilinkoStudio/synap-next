import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/record_actions.dart';
import '../backend/workspace_pages.dart';
import '../store/projection_rows.dart';
import '../views/create_form.dart';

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
    this.initialContext,
    this.initialLabel,
  });
  final TextEditingController controller;
  final LiveSessionController session;
  final String? initialContext;
  final String? initialLabel;
  @override
  State<MobileCaptureSheet> createState() => _MobileCaptureSheetState();
}

class _MobileCaptureSheetState extends State<MobileCaptureSheet> {
  late String target = widget.initialContext ?? '';
  final contexts = <String, String>{};
  bool saving = false;
  bool loading = false;
  String? error;
  QuickRecord? get writer => QuickRecord.fromCatalog(widget.session.catalog);
  String? get contextId => target.isEmpty ? null : target;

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

  Future<void> submit({bool form = false}) async {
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
      if (form) {
        final id = await openCreateForm(
          context,
          backend,
          widget.session.catalog,
          create: (schema, args) =>
              createInScene(backend, schema, args, contextId),
        );
        if (id == null) return;
      } else {
        await writer!.save(backend, raw, contextId: contextId);
      }
      if (!mounted || !identical(backend, widget.session.backend)) return;
      if (!form && widget.controller.text == raw) widget.controller.clear();
      Navigator.pop(context);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  void _openTerminal() =>
      Navigator.pop(context, MobileTerminalRequest(contextId));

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
                  IconButton(
                    tooltip: '关闭',
                    onPressed: saving ? null : () => Navigator.pop(context),
                    icon: const Icon(Icons.close),
                  ),
                ],
              ),
              if (loading) const LinearProgressIndicator(),
              if (choices.isNotEmpty)
                DropdownButtonFormField<String>(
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
                  autofocus: true,
                  enabled: !saving,
                  textInputAction: TextInputAction.done,
                  onSubmitted: (_) => submit(),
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
