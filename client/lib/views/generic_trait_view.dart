import 'package:flutter/material.dart';

import '../backend/synap_backend.dart';
import '../scene/entity_format.dart';

export '../scene/entity_format.dart';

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
