import 'package:flutter/material.dart';

import '../backend/synap_backend.dart';

/// 默认视图公共工具：规范值解码、标签美化与调试投影行。

bool isTypedRef(dynamic value) =>
    value is Map && value[r'$ref'] is String;

String? refIdOf(dynamic value) =>
    isTypedRef(value) ? value[r'$ref'] as String : null;

bool isHlc(dynamic value) =>
    value is Map &&
    value[r'$hlc'] is List &&
    (value[r'$hlc'] as List).length == 3;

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

/// 投影行（调试页使用）：覆盖值就是显示模型，标量按稳定字段名排列。
class FallbackRowTile extends StatefulWidget {
  const FallbackRowTile({
    super.key,
    required this.backend,
    required this.rowKey,
    required this.value,
    this.onOpen,
  });

  final SynapBackend backend;
  final String rowKey;
  final dynamic value;
  final ValueChanged<String>? onOpen;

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
      trailing: openId == null || widget.onOpen == null
          ? null
          : IconButton(
              tooltip: '打开记录',
              icon: const Icon(Icons.chevron_right, size: 18),
              onPressed: () => widget.onOpen!(openId),
            ),
      onTap: () {
        if (openId != null && widget.onOpen != null) {
          widget.onOpen!(openId);
        } else {
          setState(() => _expanded = !_expanded);
        }
      },
    );
  }
}
