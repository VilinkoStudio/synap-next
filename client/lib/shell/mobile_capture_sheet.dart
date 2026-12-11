import 'package:flutter/material.dart';
import '../backend/live_session.dart';
import '../backend/synap_backend.dart';
import '../scene/scene_model.dart';
import '../views/create_form.dart';
import 'workspace_directory.dart';

class MobileCaptureSheet extends StatefulWidget {
  const MobileCaptureSheet({
    super.key,
    required this.controller,
    required this.session,
    required this.demo,
    required this.contexts,
    required this.initialContext,
  });
  final TextEditingController controller;
  final LiveSessionController session;
  final WorkspaceState demo;
  final Map<String, String> contexts;
  final String initialContext;
  @override
  State<MobileCaptureSheet> createState() => _MobileCaptureSheetState();
}

class _MobileCaptureSheetState extends State<MobileCaptureSheet> {
  late String target = widget.initialContext;
  bool saving = false;
  String? error;
  bool get supportsNote =>
      widget.session.schemas.any((s) => s['id'] == noteSchema);
  Future<String> create(String schema, Map<String, dynamic> args) async {
    final backend = widget.session.backend!;
    return target.isEmpty
        ? backend.createEntity(schema, args)
        : (backend as ContextCapture).captureInContext(schema, args, target);
  }

  Future<void> submit({bool form = false}) async {
    final raw = widget.controller.text.trim();
    if (saving || (!form && raw.isEmpty)) return;
    setState(() {
      saving = true;
      error = null;
    });
    try {
      if (!widget.session.isLive) {
        final command = RegExp(
          r'^/(todo|expense|coffee|note)\s+',
        ).firstMatch(raw);
        widget.demo.quickCapture(
          rawText: raw.substring(command?.end ?? 0),
          kind: command?.group(1) ?? 'note',
          attachActiveContext: false,
          explicitContextId: target.isEmpty ? null : target,
        );
      } else if (form) {
        final id = await openCreateForm(
          context,
          widget.session.backend!,
          widget.session.catalog,
          create: create,
        );
        if (id == null) return;
      } else {
        await create(noteSchema, {'title': raw.split('\n').first, 'text': raw});
      }
      if (!form) widget.controller.clear();
      if (mounted) Navigator.pop(context);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final canWrite = !widget.session.isLive || supportsNote;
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
              if (widget.contexts.isNotEmpty)
                DropdownButtonFormField<String>(
                  initialValue: target,
                  decoration: const InputDecoration(labelText: '记入情景'),
                  items: [
                    const DropdownMenuItem(value: '', child: Text('不指定情景')),
                    for (final e in widget.contexts.entries)
                      DropdownMenuItem(
                        value: e.key,
                        child: Text(e.value, overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: saving
                      ? null
                      : (id) => setState(() => target = id ?? ''),
                ),
              if (canWrite) ...[
                const SizedBox(height: 12),
                TextField(
                  controller: widget.controller,
                  autofocus: true,
                  enabled: !saving,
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
              if (widget.session.isLive)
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
                  onPressed: saving
                      ? null
                      : () => Navigator.pop(
                          context,
                          target.isEmpty ? 'sys/timeline' : target,
                        ),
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
