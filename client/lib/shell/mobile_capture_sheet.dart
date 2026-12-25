import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/record_actions.dart';
import '../design/markdown/markdown_editor.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../views/create_form.dart';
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
    required this.controller,
    required this.session,
    required this.viewport,
    this.initialContext,
    this.initialLabel,
  });
  final TextEditingController controller;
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
    _openedAt = widget.viewport.origin;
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

  Future<void> submit({bool form = false}) async {
    if (_composing || !_stillCurrent()) return;
    final raw = widget.controller.text;
    final backend = widget.session.backend;
    if (saving || (!form && raw.trim().isEmpty) || backend == null) {
      return;
    }
    final target = contextId;
    final into = target == null
        ? null
        : captureDestinationLabel(target, contexts);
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
          create: (schema, args) {
            if (!mounted || !_openedAt.isCurrent) {
              throw StateError('当前页面已变化，请重新保存');
            }
            return createInScene(backend, schema, args, target);
          },
        );
        if (id == null) return;
      } else {
        if (!_openedAt.isCurrent) {
          throw StateError('当前页面已变化，请重新保存');
        }
        id = await writer!.save(backend, raw, contextId: target);
      }
      if (!mounted ||
          !identical(backend, widget.session.backend) ||
          !_openedAt.isCurrent) {
        return;
      }
      if (!form && widget.controller.text == raw) widget.controller.clear();
      await _finish(MobileCaptureSaved(id, into: into));
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  Future<void> _moreCreate() async {
    if (_composing || !_stillCurrent()) return;
    final backend = widget.session.backend;
    if (saving || backend == null) return;
    final target = contextId;
    final into = target == null
        ? null
        : captureDestinationLabel(target, contexts);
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
        initialText: widget.controller.text,
      );
      if (id == null) return;
      if (!mounted ||
          !identical(backend, widget.session.backend) ||
          !_openedAt.isCurrent) {
        return;
      }
      widget.controller.clear();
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
    final saveNow = await Navigator.of(context).push<bool>(
      MaterialPageRoute<bool>(
        fullscreenDialog: true,
        builder: (ctx) {
          final t = SynapTokens.of(ctx);
          return Scaffold(
            backgroundColor: t.canvasBg,
            appBar: AppBar(
              title: Text(_scopeHint, style: t.textStyle(SynapTextRole.title)),
              leading: IconButton(
                tooltip: '收起',
                icon: const Icon(Icons.close_fullscreen_rounded),
                onPressed: () => Navigator.pop(ctx, false),
              ),
              actions: [
                Padding(
                  padding: const EdgeInsets.only(right: 12),
                  child: SynapButton(
                    label: '保存',
                    kind: SynapButtonKind.primary,
                    compact: true,
                    onPressed: () => Navigator.pop(ctx, true),
                  ),
                ),
              ],
            ),
            body: Padding(
              padding: const EdgeInsets.all(12),
              child: SynapMarkdownEditor(
                controller: widget.controller,
                expand: true,
                autofocus: true,
                hintText: '记下此刻的想法，支持 Markdown…',
                onSubmit: () => Navigator.pop(ctx, true),
                onCancel: () => Navigator.pop(ctx, false),
              ),
            ),
          );
        },
      ),
    );
    if (saveNow == true && mounted) {
      await submit();
    }
  }

  Future<void> _dismiss() async {
    if (saving) return;
    await _finish(null);
  }

  String get _scopeHint {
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
