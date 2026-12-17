import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../backend/synap_backend.dart';
import '../design/synap_kit.dart';

/// Keep the same draft from preview to apply. Re-preview starts at the new main.
class PluginReviewDialog extends StatefulWidget {
  const PluginReviewDialog({
    super.key,
    required this.management,
    required this.vault,
    required this.title,
    required this.stage,
  });

  final PluginManagement management;
  final String vault;
  final String title;
  final Future<Map<String, dynamic>> Function(String draft) stage;

  @override
  State<PluginReviewDialog> createState() => _PluginReviewDialogState();
}

class _PluginReviewDialogState extends State<PluginReviewDialog> {
  late final _management = widget.management;
  String? _draft;
  Map<String, dynamic>? _report;
  String? _error;
  bool _busy = false;
  bool _needsPreview = false;

  @override
  void initState() {
    super.initState();
    _preview();
  }

  Future<void> _discard() async {
    final id = _draft;
    if (id == null) return;
    await _management.captureDraft('discard', id);
    _draft = null;
  }

  @override
  void dispose() {
    // An external route change can also dismiss the review during staging.
    if (!_busy) unawaited(_discard().catchError((Object _) {}));
    super.dispose();
  }

  Future<void> _run(Future<void> Function() action) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await action();
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    } finally {
      if (mounted) {
        setState(() => _busy = false);
      } else {
        await _discard().catchError((Object _) {});
      }
    }
  }

  Future<void> _preview() => _run(() async {
    _report = null;
    _needsPreview = false;
    await _discard();
    if (!mounted) return;
    final id = (await _management.captureDraft('open'))['id'] as String;
    _draft = id;
    if (!mounted) return;
    final result = await widget.stage(id);
    if (result['draft'] != id) throw StateError('节点返回的草稿与本次预览不一致');
    // The root is the review token: it must come from this same response.
    if (result['root'] is! String) {
      throw StateError('节点返回的预览缺少草稿根，无法安全应用');
    }
    _report = result;
    _needsPreview = result['main_moved'] == true;
  });

  Future<void> _apply() => _run(() async {
    final root = _report?['root'];
    if (root is! String) {
      _needsPreview = true;
      throw StateError('预览缺少草稿根，请重新预览');
    }
    try {
      final result = await _management.applyReviewedDraft(_draft!, root);
      if (result['applied'] != true) {
        _needsPreview = true;
        return;
      }
      _draft = null;
      if (mounted) Navigator.of(context).pop(true);
    } catch (error) {
      // A conflict means the review is stale. Keep the draft, show the fresh
      // base on the next preview, and never publish the current contents.
      _needsPreview = true;
      if (mounted) setState(() => _error = error.toString());
    }
  });

  @override
  Widget build(BuildContext context) {
    final report = _report;
    final failed = report?['migration']?['failed'] as List? ?? const [];
    return PopScope(
      canPop: !_busy,
      child: AlertDialog(
        title: Text(widget.title),
        scrollable: true,
        content: SizedBox(
          width: 480,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('目标库 · ${widget.vault}'),
              const SizedBox(height: 16),
              if (_busy) const LinearProgressIndicator(),
              if (report != null) ...[
                for (final step in (report['steps'] as List? ?? []))
                  if (step['reload_on_open'] == true)
                    Text("${step['plugin']} 会在开库时从启动源码重新加载。要保留这次修改，请同步更新该源码。"),

                for (final group in const [
                  ('removed', '将撤下'),
                  ('major', '大版本更新'),
                  ('revision', '修订更新'),
                  ('added', '新增'),
                ])
                  ..._changes(report, group.$1, group.$2),
                if ((report['definitions'] as List).isEmpty)
                  const Text('定义与当前库一致。'),
                Text(
                  '迁移 ${report['migration']?['migrated'] ?? 0} 条记录 · 失败 ${failed.length} 条',
                ),
                for (final failure in failed)
                  ExpansionTile(
                    title: Text('${failure['error']}'),
                    subtitle: Text('${failure['entity']}'),
                    children: [
                      SelectableText(
                        const JsonEncoder.withIndent(
                          '  ',
                        ).convert(failure['record']),
                      ),
                    ],
                  ),
                if (failed.isNotEmpty) const Text('确认应用后，迁移失败的记录会留在旧修订。'),
              ],
              if (_needsPreview) const Text('请基于当前库重新预览，再确认应用。'),
              if (_error != null) SelectableText(_error!),
            ],
          ),
        ),
        actions: [
          SynapButton(
            label: _draft == null ? '关闭' : '丢弃草稿',
            onPressed: _busy
                ? null
                : () => _run(() async {
                    await _discard();
                    if (context.mounted) Navigator.of(context).pop(false);
                  }),
          ),
          if (report == null || _needsPreview)
            SynapButton(label: '重新预览', onPressed: _busy ? null : _preview)
          else
            SynapButton(
              label: '确认应用',
              kind: SynapButtonKind.primary,
              onPressed: _busy ? null : _apply,
            ),
        ],
      ),
    );
  }

  List<Widget> _changes(
    Map<String, dynamic> report,
    String kind,
    String title,
  ) {
    final rows = (report['definitions'] as List)
        .where((row) => row['kind'] == kind)
        .toList();
    if (rows.isEmpty) return const [];
    return [
      Text(
        '$title · ${rows.length}',
        style: Theme.of(context).textTheme.titleSmall,
      ),
      for (final row in rows)
        SelectableText(
          kind == 'major'
              ? "${row['key']}  ${row['from']} → ${row['to']}"
              : row['key'] as String,
        ),
      if (kind == 'removed' &&
          rows.any((r) => (r['key'] as String).startsWith('schema ')))
        const Text('撤下数据类型可能影响已有记录的读取。'),
      const SizedBox(height: 12),
    ];
  }
}
