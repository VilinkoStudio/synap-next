import 'dart:convert';

import 'package:flutter/material.dart';

import '../backend/synap_backend.dart';

/// 默认视图：没有专用视图时，按元数据渲染，不猜插件。
///
/// 证据只有四样：`catalog`、`schemas?id=`、`traits?id=`、`entities/{id}`。
/// 界面只解码展示不跑插件逻辑；写操作只走宿主认识的标准动作。

String _pretty(Object? value) =>
    const JsonEncoder.withIndent('  ').convert(value);

bool isTypedRef(dynamic value) =>
    value is Map && value[r'$ref'] is String;

String? refIdOf(dynamic value) =>
    isTypedRef(value) ? value[r'$ref'] as String : null;

bool isHlc(dynamic value) =>
    value is Map &&
    value[r'$hlc'] is List &&
    (value[r'$hlc'] as List).length == 3;

int? _hlcMs(dynamic value) {
  if (!isHlc(value)) return null;
  final parts = value[r'$hlc'] as List;
  return parts[0] is int ? parts[0] as int : null;
}

String formatTime(int ms) {
  final at =
      DateTime.fromMillisecondsSinceEpoch(ms, isUtc: true).toLocal();
  final date =
      '${at.year}-${at.month.toString().padLeft(2, '0')}-${at.day.toString().padLeft(2, '0')} '
      '${at.hour.toString().padLeft(2, '0')}:${at.minute.toString().padLeft(2, '0')}';
  final ago = DateTime.now().difference(at);
  final rel = ago.isNegative
      ? '未来'
      : ago.inMinutes < 1
          ? '刚刚'
          : ago.inHours < 1
              ? '${ago.inMinutes} 分钟前'
              : ago.inDays < 1
                  ? '${ago.inHours} 小时前'
                  : ago.inDays < 30
                      ? '${ago.inDays} 天前'
                      : date;
  return '$date（$rel）';
}

String shortId(String id) => id.length <= 8 ? id : id.substring(0, 8);

String prettify(String name) => name.replaceAll('_', ' ');

/// 标准词汇表的字段标签，以 (Trait ID, 字段) 为键；未知组合显示原名。
String fieldLabel(String traitId, String field) {
  const labels = <String, String>{
    'std/Titled@1.title': '标题',
    'std/HasText@1.body': '正文',
    'std/Checkable@1.done': '完成',
    'std/Tagged@1.tags': '标签',
    'std/Temporal@1.at': '时间',
    'std/Temporal@1.due': '截止',
    'std/Context@1.members': '成员',
    'std/Tree@1.children': '子项',
    'std/Attention@1.reason': '原因',
    'std/Attention@1.since': '自',
    'std/Attention@1.due': '截止',
  };
  return labels['$traitId.$field'] ?? prettify(field);
}

/// 可打开的记录引用：名字解析出来之前保留短 ID，不断链。
class RefChip extends StatelessWidget {
  const RefChip({super.key, required this.backend, required this.id});

  final SynapBackend backend;
  final String id;

  @override
  Widget build(BuildContext context) {
    return FutureBuilder<Map<String, dynamic>>(
      future: backend.getEntity(id),
      builder: (ctx, snap) {
        final label = _titleOf(snap.data) ?? '记录 ${shortId(id)}…';
        final deleted = snap.data?['deleted'] == true;
        return ActionChip(
          label: Text(
            deleted ? '$label（已删除）' : label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
          visualDensity: VisualDensity.compact,
          onPressed: snap.hasError
              ? null
              : () => Navigator.of(context).push(
                    MaterialPageRoute(
                      builder: (_) =>
                          EntityPage(backend: backend, id: id),
                    ),
                  ),
        );
      },
    );
  }
}

/// 按形状展示一个值；只读不猜语义。
class ValueView extends StatelessWidget {
  const ValueView(
      {super.key,
      required this.backend,
      required this.value,
      this.traitId,
      this.field});

  final SynapBackend backend;
  final dynamic value;
  final String? traitId;
  final String? field;

  @override
  Widget build(BuildContext context) {
    final v = value;
    if (v == null) return const SizedBox.shrink();
    if (v is bool) {
      var label = v ? '是' : '否';
      if (traitId == 'std/Checkable@1' && field == 'done') {
        label = v ? '已完成' : '未完成';
      }
      return Text(label);
    }
    if (v is num) {
      return Text('$v',
          style: const TextStyle(fontFeatures: [FontFeature.tabularFigures()]));
    }
    if (v is String) return SelectableText(v);
    final ref = refIdOf(v);
    if (ref != null) return RefChip(backend: backend, id: ref);
    final ms = _hlcMs(v);
    if (ms != null) {
      return Tooltip(
        message: 'hlc $v',
        child: Text(formatTime(ms)),
      );
    }
    if (v is List) {
      if (v.isEmpty) return const Text('空列表');
      final refs = [for (final e in v) refIdOf(e)];
      if (refs.every((e) => e != null)) {
        return Wrap(
          spacing: 6,
          runSpacing: 4,
          children: [
            for (final e in refs.cast<String>())
              RefChip(backend: backend, id: e),
          ],
        );
      }
      if (v.every((e) => e is String)) {
        return Wrap(
          spacing: 6,
          runSpacing: 4,
          children: [for (final e in v.cast<String>()) Chip(label: Text(e))],
        );
      }
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('${v.length} 项'),
          for (var i = 0; i < v.length && i < 5; i++)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: ValueView(backend: backend, value: v[i]),
            ),
          if (v.length > 5) Text('…还有 ${v.length - 5} 项'),
        ],
      );
    }
    if (v is Map) {
      final entries = v.entries.toList()..sort((a, b) => a.key.compareTo(b.key));
      return ExpansionTile(
        tilePadding: EdgeInsets.zero,
        dense: true,
        title: Text('${entries.length} 个字段'),
        children: [
          for (final e in entries)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SizedBox(
                    width: 96,
                    child: Text(prettify('${e.key}'),
                        textAlign: TextAlign.right,
                        style: TextStyle(color: Colors.grey.shade700)),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: ValueView(backend: backend, value: e.value),
                  ),
                ],
              ),
            ),
        ],
      );
    }
    return Text('$v');
  }
}

/// 投影行：覆盖值就是显示模型，标量按稳定字段名排列。
class FallbackRowTile extends StatefulWidget {
  const FallbackRowTile(
      {super.key,
      required this.backend,
      required this.rowKey,
      required this.value});

  final SynapBackend backend;
  final String rowKey;
  final dynamic value;

  @override
  State<FallbackRowTile> createState() => _FallbackRowTileState();
}

class _FallbackRowTileState extends State<FallbackRowTile> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) {
    final value = widget.value;
    if (value is! Map) {
      return ListTile(
        key: ValueKey<String>(widget.rowKey),
        dense: true,
        title: SelectableText('$value'),
      );
    }
    final scalars = <MapEntry<String, dynamic>>[];
    final nested = <MapEntry<String, dynamic>>[];
    final keys = value.keys.map((e) => '$e').toList()..sort();
    for (final k in keys) {
      final v = value[k];
      if (v == null) continue;
      if (v is String || v is num || v is bool) {
        scalars.add(MapEntry(k, v));
      } else {
        nested.add(MapEntry(k, v));
      }
    }
    final openId = refIdOf(value['id']);
    String line(Iterable<MapEntry<String, dynamic>> entries) => entries
        .map((e) => '${prettify(e.key)} ${e.value}')
        .join(' · ');
    final head = scalars.take(2).toList();
    final tail = scalars.skip(2).take(3).toList();
    return ListTile(
      key: ValueKey<String>(widget.rowKey),
      dense: true,
      title: head.isEmpty
          ? Text(widget.rowKey,
              style: const TextStyle(
                  fontFamily: 'monospace', fontSize: 12))
          : Text(line(head),
              maxLines: 1, overflow: TextOverflow.ellipsis),
      subtitle: tail.isEmpty && nested.isEmpty
          ? null
          : Text(
              [
                if (tail.isNotEmpty) line(tail),
                if (nested.isNotEmpty)
                  nested.map((e) => '${prettify(e.key)} …').join(' · '),
              ].join(' · '),
              maxLines: 1,
              overflow: TextOverflow.ellipsis),
      trailing: openId == null
          ? null
          : IconButton(
              tooltip: '打开记录',
              icon: const Icon(Icons.chevron_right, size: 18),
              onPressed: () => Navigator.of(context).push(
                MaterialPageRoute(
                  builder: (_) =>
                      EntityPage(backend: widget.backend, id: openId),
                ),
              ),
            ),
      onTap: () {
        if (openId != null) {
          Navigator.of(context).push(
            MaterialPageRoute(
              builder: (_) =>
                  EntityPage(backend: widget.backend, id: openId),
            ),
          );
        } else {
          setState(() => _expanded = !_expanded);
        }
      },
    );
  }
}

String? _titleOf(Map<String, dynamic>? entity) {
  if (entity == null) return null;
  final traits = entity['traits'];
  if (traits is Map) {
    final titled = traits['std/Titled@1'];
    if (titled is Map && titled['title'] is String) {
      final t = (titled['title'] as String).trim();
      if (t.isNotEmpty) return t;
    }
    final text = traits['std/HasText@1'];
    if (text is Map && text['body'] is String) {
      final first = (text['body'] as String)
          .split('\n')
          .map((e) => e.trim())
          .firstWhere((e) => e.isNotEmpty, orElse: () => '');
      if (first.isNotEmpty) return first;
    }
  }
  return null;
}

/// 实体详情：按实际返回的 Trait 组织阅读与宿主认识的标准动作。
class EntityPage extends StatefulWidget {
  const EntityPage({super.key, required this.backend, required this.id});

  final SynapBackend backend;
  final String id;

  @override
  State<EntityPage> createState() => _EntityPageState();
}

class _EntityPageState extends State<EntityPage> {
  Map<String, dynamic>? _entity;
  Map<String, dynamic>? _schema;
  final _traitDefs = <String, Map<String, dynamic>>{};
  String? _error;
  bool _saving = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final entity = await widget.backend.getEntity(widget.id);
      Map<String, dynamic>? schema;
      if (entity['schema'] is String) {
        try {
          schema = await widget.backend
              .schemaInfo(entity['schema'] as String);
        } catch (_) {
          schema = null;
        }
      }
      final traits = entity['traits'];
      if (traits is Map) {
        for (final id in traits.keys.map((e) => '$e')) {
          if (_traitDefs.containsKey(id)) continue;
          try {
            _traitDefs[id] = await widget.backend.traitInfo(id);
          } catch (_) {
            // 元数据未到不阻断整页：按形状只读展示。
          }
        }
      }
      if (mounted) {
        setState(() {
          _entity = entity;
          _schema = schema;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _call(String trait, String method,
      Map<String, dynamic> args, String ok) async {
    setState(() => _saving = true);
    try {
      await widget.backend.callEntity(widget.id, trait, method, args);
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(ok)));
      await _load();
    } catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('写入失败：$e')));
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  bool get _writable {
    final e = _entity;
    if (e == null) return false;
    if (e['deleted'] == true) return false;
    if ((e['heads'] as int? ?? 1) != 1) return false;
    return true;
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: Text('记录 ${shortId(widget.id)}…')),
      body: _error != null
          ? Center(child: Text('读取失败：$_error'))
          : _entity == null
              ? const Center(child: CircularProgressIndicator())
              : _body(_entity!),
    );
  }

  Widget _body(Map<String, dynamic> entity) {
    if (entity['deleted'] == true) {
      return ListView(
        padding: const EdgeInsets.all(16),
        children: [
          const Text('这条记录已删除。引用仍然成立指向墓碑。'),
          const SizedBox(height: 12),
          _checkPanel(entity),
        ],
      );
    }
    if (entity['error'] is String) {
      return ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Text('所属插件未加载：${entity['error']}'),
          const SizedBox(height: 12),
          _checkPanel(entity),
        ],
      );
    }
    final traits = (entity['traits'] as Map? ?? {}).map(
        (k, v) => MapEntry('$k', v));
    final title = _titleOf(entity) ?? '未命名';
    final doneEntry = traits['std/Checkable@1'];
    final done = doneEntry is Map && doneEntry['done'] is bool
        ? doneEntry['done'] as bool
        : null;
    final shown = Map.of(traits)
      ..remove('std/Titled@1')
      ..remove('std/Checkable@1');
    HasTextRef? bodyRef;
    final body = traits['std/HasText@1'];
    if (body is Map && body['body'] is String) {
      bodyRef = HasTextRef(body['body'] as String);
      shown.remove('std/HasText@1');
    }
    final unknownPlugin =
        (entity['schema'] is String) && _schema == null;
    final heads = entity['heads'] as int? ?? 1;
    return ListView(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 24),
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(
              child: SelectableText(title,
                  style: Theme.of(context).textTheme.headlineSmall),
            ),
            if (done != null)
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Checkbox(
                    value: done,
                    onChanged: !_writable || _saving
                        ? null
                        : (next) => _call(
                            'std/Checkable@1',
                            'set_done',
                            {'done': next ?? false},
                            '已提交，等订阅更新'),
                  ),
                  Text(done ? '已完成' : '未完成'),
                ],
              ),
          ],
        ),
        const SizedBox(height: 4),
        Wrap(
          spacing: 8,
          runSpacing: 4,
          children: [
            if (entity['schema'] is String) Chip(label: Text('${entity['schema']}')),
            if (heads != 1)
              const Chip(label: Text('多 Head：当前为预览已停止编辑')),
            if (unknownPlugin) const Chip(label: Text('定义未加载：只读')),
          ],
        ),
        if (bodyRef != null) ...[
          const SizedBox(height: 12),
          _editableBlock(
            '正文',
            SelectableText(bodyRef.text),
            _writable &&
                !_saving &&
                (traits['std/HasText@1'] is Map),
            () => _editText(
              '编辑正文',
              bodyRef!.text,
              (v) => _call('std/HasText@1', 'set_body',
                  {'body': v}, '已提交，等订阅更新'),
            ),
          ),
        ],
        const SizedBox(height: 8),
        for (final id in shown.keys.toList()..sort())
          _traitGroup(id, shown[id]),
        const SizedBox(height: 8),
        _checkPanel(entity),
        const SizedBox(height: 8),
        ExpansionTile(
          tilePadding: EdgeInsets.zero,
          title: const Text('原始数据'),
          children: [
            SelectableText(_pretty(entity),
                style:
                    const TextStyle(fontFamily: 'monospace', fontSize: 12)),
          ],
        ),
      ],
    );
  }

  Widget _editableBlock(
      String label, Widget child, bool canEdit, VoidCallback onEdit) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Text(label,
                style: TextStyle(color: Colors.grey.shade700)),
            const Spacer(),
            if (canEdit)
              TextButton(onPressed: onEdit, child: const Text('编辑')),
          ],
        ),
        child,
      ],
    );
  }

  Future<void> _editText(String title, String initial,
      Future<void> Function(String) save) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (_) => _TraitTextEditDialog(
        title: title,
        initial: initial,
        onSave: save,
      ),
    );
    if (ok == true && mounted) setState(() {});
  }

  Widget _traitGroup(String traitId, dynamic value) {
    final def = _traitDefs[traitId];
    final doc = def?['doc'];
    final title = Text(doc is String && doc.isNotEmpty
        ? doc
        : traitId.split('/').last);
    if (value is Map && value.containsKey('error')) {
      return ListTile(
        dense: true,
        title: title,
        subtitle:
            Text('抽取失败：${value['error']}，其余能力照常展示'),
      );
    }
    if (value is! Map) {
      return ListTile(dense: true, title: title);
    }
    final names = value.keys.map((e) => '$e').toList()..sort();
    final canTag = _writable &&
        !_saving &&
        traitId == 'std/Tagged@1' &&
        value['tags'] is List;
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(child: title),
                if (canTag)
                  TextButton(
                    onPressed: () => _editText(
                      '编辑标签（逗号分隔）',
                      (value['tags'] as List).join('，'),
                      (v) => _call(
                          'std/Tagged@1',
                          'set_tags',
                          {
                            'tags': v
                                .split(RegExp(r'[,，]'))
                                .map((e) => e.trim())
                                .where((e) => e.isNotEmpty)
                                .toList(),
                          },
                          '已提交，等订阅更新'),
                    ),
                    child: const Text('编辑'),
                  ),
              ],
            ),
            for (final name in names)
              Padding(
                padding: const EdgeInsets.only(top: 6),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SizedBox(
                      width: 96,
                      child: Text(fieldLabel(traitId, name),
                          textAlign: TextAlign.right,
                          style: TextStyle(
                              color: Colors.grey.shade700)),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: ValueView(
                        backend: widget.backend,
                        value: value[name],
                        traitId: traitId,
                        field: name,
                      ),
                    ),
                  ],
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _checkPanel(Map<String, dynamic> entity) {
    final fields = entity['fields'];
    final history = entity['history'];
    return ExpansionTile(
      tilePadding: EdgeInsets.zero,
      title: const Text('记录字段／版本'),
      subtitle: const Text('宿主检查区：只读不传给插件'),
      children: [
        if (fields is Map)
          for (final k in fields.keys.map((e) => '$e').toList()
            ..sort())
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SizedBox(
                    width: 120,
                    child: Text(k,
                        textAlign: TextAlign.right,
                        style: const TextStyle(
                            fontFamily: 'monospace',
                            fontSize: 12)),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: ValueView(
                        backend: widget.backend,
                        value: fields[k]),
                  ),
                ],
              ),
            ),
        if (history is List)
          for (final h in history)
            if (h is Map)
              ListTile(
                dense: true,
                title: Text('${h['block']}'.substring(
                    0,
                    '${h['block']}'.length.clamp(0, 12))),
                subtitle: Text(
                    '${h['at_ms'] is int ? formatTime(h['at_ms'] as int) : ''}'
                    '${h['deleted'] == true ? ' · 已删除' : ''}'),
              ),
      ],
    );
  }
}

class HasTextRef {
  HasTextRef(this.text);
  final String text;
}

class _TraitTextEditDialog extends StatefulWidget {
  const _TraitTextEditDialog({
    required this.title,
    required this.initial,
    required this.onSave,
  });

  final String title;
  final String initial;
  final Future<void> Function(String) onSave;

  @override
  State<_TraitTextEditDialog> createState() => _TraitTextEditDialogState();
}

class _TraitTextEditDialogState extends State<_TraitTextEditDialog> {
  late final TextEditingController _ctrl =
      TextEditingController(text: widget.initial);
  String? _error;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(widget.title),
      content: SizedBox(
        width: 560,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: _ctrl,
              maxLines: 8,
              decoration: const InputDecoration(border: OutlineInputBorder()),
            ),
            if (_error != null) ...[
              const SizedBox(height: 8),
              Text(_error!, style: const TextStyle(color: Colors.red)),
            ],
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context, false),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () async {
            try {
              await widget.onSave(_ctrl.text);
              if (mounted) Navigator.pop(context, true);
            } catch (e) {
              if (mounted) setState(() => _error = '$e');
            }
          },
          child: const Text('保存'),
        ),
      ],
    );
  }
}
