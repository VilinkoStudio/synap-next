import 'package:flutter/material.dart';

import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../store/range_store.dart';
import '../views/generic_trait_view.dart' show isHlc;
import 'view_types.dart';

enum HostLens {
  row('列表', Icons.view_agenda_outlined, Density.row),
  card('卡片', Icons.dashboard_outlined, Density.card),
  timeline('时间线', Icons.timeline, Density.row),
  kanban('看板', Icons.view_kanban_outlined, Density.card);

  const HostLens(this.label, this.icon, this.density);
  final String label;
  final IconData icon;
  final Density density;

  static HostLens parse(String? name) => switch (name) {
    'card' || 'waterfall' => card,
    'timeline' => timeline,
    'kanban' => kanban,
    _ => row,
  };
}

/// Compact selector shared by projection toolbars on desktop and mobile.
class HostLensMenu extends StatelessWidget {
  const HostLensMenu({super.key, required this.value, required this.onChanged});

  final String? value;
  final ValueChanged<String> onChanged;

  @override
  Widget build(BuildContext context) {
    final current = HostLens.parse(value);
    return PopupMenuButton<String>(
      tooltip: '切换视角',
      initialValue: current.name,
      icon: Icon(current.icon, color: SynapTokens.of(context).textSecondary),
      onSelected: onChanged,
      itemBuilder: (_) => [
        for (final lens in HostLens.values)
          CheckedPopupMenuItem(
            value: lens.name,
            checked: lens == current,
            child: Text(lens.label),
          ),
      ],
    );
  }
}

typedef HostRowAction = ({
  String entityId,
  String? quickLabel,
  Future<void> Function(Object) moveTo,
});

/// Milliseconds accepted by Dart DateTime, including on the web.
int? coveredTimestampMs(Map row) {
  final at = row['at'];
  for (final ms in [
    row['at_ms'],
    if (isHlc(at)) at[r'$hlc'][0],
    row['created_at_ms'],
  ]) {
    if (ms is int && ms >= -8640000000000000 && ms <= 8640000000000000) {
      return ms;
    }
  }
  return null;
}

/// Both projection pages and bounded, nested previews use this layout. The
/// caller owns the window, navigation, and matching of each individual item.
class HostContainer extends StatelessWidget {
  const HostContainer({
    super.key,
    required this.lens,
    required this.rows,
    required this.buildRow,
    this.controller,
    this.embedded = false,
    this.itemDensity,
    this.onLoadMore,
    this.onLensChanged,
    this.rowAction,
  });

  final HostLens lens;
  final List<WindowRow> rows;
  final Widget Function(WindowRow, Density) buildRow;
  final ScrollController? controller;
  final bool embedded;
  final Density? itemDensity;
  final VoidCallback? onLoadMore;
  final ValueChanged<HostLens>? onLensChanged;
  final HostRowAction? Function(WindowRow, String)? rowAction;

  Widget _item(WindowRow row) => KeyedSubtree(
    key: ValueKey(row.key),
    // Delay dispatch until the lens has laid out this item's column/row.
    child: LayoutBuilder(
      builder: (_, _) => buildRow(row, itemDensity ?? lens.density),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final gap = t.gap(SynapGap.sm);
    final padding = embedded
        ? EdgeInsets.zero
        : EdgeInsets.symmetric(horizontal: t.gap(SynapGap.md), vertical: gap);
    final more = onLoadMore == null
        ? null
        : Center(
            child: Padding(
              padding: EdgeInsets.all(gap),
              child: IconButton(
                tooltip: '加载更多',
                onPressed: onLoadMore,
                icon: CircularProgressIndicator(
                  strokeWidth: 2,
                  color: t.accent,
                ),
              ),
            ),
          );
    switch (lens) {
      case HostLens.row:
        return ListView.builder(
          controller: controller,
          primary: false,
          shrinkWrap: embedded,
          physics: embedded ? const NeverScrollableScrollPhysics() : null,
          padding: padding,
          itemCount: rows.length + (more == null ? 0 : 1),
          findChildIndexCallback: (key) {
            if (key is! ValueKey<String>) return null;
            final i = rows.indexWhere((row) => row.key == key.value);
            return i < 0 ? null : i;
          },
          itemBuilder: (_, i) => i == rows.length
              ? more!
              : Padding(
                  key: ValueKey(rows[i].key),
                  padding: EdgeInsets.only(bottom: gap),
                  child: _item(rows[i]),
                ),
        );
      case HostLens.timeline:
        return _Timeline(
          rows: rows,
          item: _item,
          controller: controller,
          embedded: embedded,
          padding: padding,
          footer: more,
        );
      case HostLens.card:
        return LayoutBuilder(
          builder: (_, constraints) {
            final cols = constraints.maxWidth >= SynapBreakpoints.canvasWide
                ? 3
                : constraints.maxWidth >= SynapBreakpoints.dialogNarrow
                ? 2
                : 1;
            final wall = Column(
              children: [
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: gap,
                  children: [
                    for (var col = 0; col < cols; col++)
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          spacing: gap,
                          children: [
                            for (var i = col; i < rows.length; i += cols)
                              _item(rows[i]),
                          ],
                        ),
                      ),
                  ],
                ),
                ?more,
              ],
            );
            return embedded
                ? wall
                : NotificationListener<ScrollMetricsNotification>(
                    onNotification: (notice) {
                      // A wide wall can fit an entire page without a scroll event.
                      if (notice.depth == 0 &&
                          notice.metrics.extentAfter == 0) {
                        onLoadMore?.call();
                      }
                      return false;
                    },
                    child: SingleChildScrollView(
                      controller: controller,
                      padding: padding,
                      child: wall,
                    ),
                  );
          },
        );
      case HostLens.kanban:
        final board = _Kanban(
          rows: rows,
          item: _item,
          action: rowAction,
          onLensChanged: onLensChanged,
          onLoadMore: onLoadMore,
        );
        return Padding(
          padding: padding,
          child: embedded
              ? ConstrainedBox(
                  constraints: const BoxConstraints(maxHeight: 360),
                  child: board,
                )
              : board,
        );
    }
  }
}

String _period(WindowRow row, DateTime today) {
  final map = row.value;
  final ms = map is Map ? coveredTimestampMs(map) : null;
  if (ms == null) return '未标注时间';
  final stamp = DateTime.fromMillisecondsSinceEpoch(ms);
  final day = DateTime(stamp.year, stamp.month, stamp.day);
  DateTime offset(int days) =>
      DateTime(today.year, today.month, today.day + days);
  if (day == today) return '今天';
  if (day == offset(-1)) return '昨天';
  if (!day.isBefore(offset(1 - today.weekday)) &&
      day.isBefore(offset(8 - today.weekday))) {
    return '本周';
  }
  if (day.year == today.year && day.month == today.month) return '本月';
  return '${day.year} 年 ${day.month.toString().padLeft(2, '0')} 月';
}

(String, Object)? _shortClass(WindowRow row) {
  final value = row.value;
  if (value is! Map) return null;
  for (final key in const ['body', 'text', 'excerpt', 'summary']) {
    final body = value[key];
    if (body != null &&
        (body is! String || body.runes.length > 120 || body.contains('\n'))) {
      return null;
    }
  }
  for (final key in const ['schema', 'kind']) {
    final v = value[key];
    if (v is String && v.trim().isNotEmpty || v is num || v is bool) {
      return (key, v as Object);
    }
  }
  return null;
}

class _Timeline extends StatefulWidget {
  const _Timeline({
    required this.rows,
    required this.item,
    required this.controller,
    required this.embedded,
    required this.padding,
    required this.footer,
  });
  final List<WindowRow> rows;
  final Widget Function(WindowRow) item;
  final ScrollController? controller;
  final bool embedded;
  final EdgeInsets padding;
  final Widget? footer;

  @override
  State<_Timeline> createState() => _TimelineState();
}

class _TimelineState extends State<_Timeline> {
  final _expanded = <String>{};

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final gap = t.gap(SynapGap.sm);
    final rows = widget.rows;
    final today = DateUtils.dateOnly(DateTime.now());
    final periods = [for (final row in rows) _period(row, today)];
    final entries = <Widget>[];
    for (var start = 0; start < rows.length;) {
      var end = start + 1;
      while (end < rows.length && periods[end] == periods[start]) {
        end++;
      }
      entries.add(
        Padding(
          padding: EdgeInsets.symmetric(vertical: gap),
          child: Row(
            spacing: gap,
            children: [
              Flexible(
                child: Text(
                  periods[start],
                  style: t.textStyle(SynapTextRole.subtitle),
                ),
              ),
              SynapBadge(label: '${end - start}'),
            ],
          ),
        ),
      );
      for (var i = start; i < end;) {
        final category = _shortClass(rows[i]);
        var next = i + 1;
        while (category != null &&
            next < end &&
            _shortClass(rows[next]) == category) {
          next++;
        }
        final count = next - i;
        final key = rows[i].key;
        final expanded = _expanded.contains(key);
        final visibleEnd = count >= 3 && !expanded ? i + 2 : next;
        for (final row in rows.getRange(i, visibleEnd)) {
          entries.add(
            Container(
              key: ValueKey(row.key),
              decoration: BoxDecoration(
                border: Border(
                  left: BorderSide(color: t.borderStrong, width: t.borderWidth),
                ),
              ),
              padding: EdgeInsets.only(left: gap, bottom: gap),
              child: Builder(builder: (_) => widget.item(row)),
            ),
          );
        }
        if (count >= 3) {
          entries.add(
            Align(
              alignment: Alignment.centerLeft,
              child: SynapBadge(
                tone: SynapTone.accent,
                label: expanded ? '收起同类记录' : '+${count - 2} 条同类记录 · 展开',
                onTap: () => setState(() {
                  if (expanded) {
                    _expanded.remove(key);
                  } else {
                    _expanded.add(key);
                  }
                }),
              ),
            ),
          );
        }
        i = next;
      }
      start = end;
    }
    return ListView(
      controller: widget.controller,
      primary: false,
      padding: widget.padding,
      shrinkWrap: widget.embedded,
      physics: widget.embedded ? const NeverScrollableScrollPhysics() : null,
      children: [...entries, ?widget.footer],
    );
  }
}

const _preferred = ['status', 'done', 'kind', 'subject', 'category', 'stage'];

List<String> _groupFields(List<WindowRow> rows) {
  final values = <String, Set<Object>>{};
  final unsuitable = <String>{};
  for (final row in rows) {
    final map = row.value;
    if (map is! Map) continue;
    for (final entry in map.entries) {
      final key = entry.key, v = entry.value;
      if (key is! String || unsuitable.contains(key) || v == null) continue;
      if (v is! String &&
          v is! bool &&
          !(v is num && _preferred.contains(key))) {
        unsuitable.add(key);
        continue;
      }
      final distinct = values.putIfAbsent(key, () => {});
      if (distinct.isNotEmpty &&
          ((distinct.first is String) != (v is String) ||
              (distinct.first is bool) != (v is bool))) {
        unsuitable.add(key);
        continue;
      }
      distinct.add(v);
      if (distinct.length > 8) unsuitable.add(key);
    }
  }
  final keys = values.keys
      .where((k) => !unsuitable.contains(k) && values[k]!.length >= 2)
      .toSet();
  return [
    for (final k in _preferred)
      if (keys.contains(k)) k,
    ...(keys.difference(_preferred.toSet()).toList()..sort()),
  ];
}

class _Kanban extends StatefulWidget {
  const _Kanban({
    required this.rows,
    required this.item,
    this.action,
    this.onLensChanged,
    this.onLoadMore,
  });
  final List<WindowRow> rows;
  final Widget Function(WindowRow) item;
  final HostRowAction? Function(WindowRow, String)? action;
  final ValueChanged<HostLens>? onLensChanged;
  final VoidCallback? onLoadMore;
  @override
  State<_Kanban> createState() => _KanbanState();
}

class _KanbanState extends State<_Kanban> {
  String? _field;
  final _saving = <String>{};
  final _errors = <String, String>{};

  Future<void> _move(HostRowAction action, Object target) async {
    final id = action.entityId;
    if (!_saving.add(id)) return;
    setState(() => _errors.remove(id));
    try {
      await action.moveTo(target);
    } catch (e) {
      _errors[id] = '写入失败：$e';
    } finally {
      if (mounted) setState(() => _saving.remove(id));
    }
  }

  Widget _card(WindowRow row, String field, List<Object> destinations) {
    final item = widget.item(row);
    final action = widget.action?.call(row, field);
    if (action == null || destinations.isEmpty) return item;
    final id = action.entityId;
    final busy = _saving.contains(id);
    final quick = action.quickLabel;
    final control = destinations.length == 1 && quick != null
        ? SynapButton(
            compact: true,
            label: quick,
            onPressed: busy ? null : () => _move(action, destinations.single),
          )
        : PopupMenuButton<Object>(
            enabled: !busy,
            tooltip: '移至其他列',
            icon: const Icon(Icons.drive_file_move_outline),
            onSelected: (target) => _move(action, target),
            itemBuilder: (_) => [
              for (final value in destinations)
                PopupMenuItem(
                  value: value,
                  child: Text(
                    '$value',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
            ],
          );
    final t = SynapTokens.of(context);
    return Column(
      key: ValueKey(row.key),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        item,
        Align(alignment: Alignment.centerRight, child: control),
        if (_errors[id] case final error?)
          Text(
            error,
            style: t.textStyle(SynapTextRole.caption).copyWith(color: t.danger),
          ),
      ],
    );
  }

  Widget _column(
    String field,
    MapEntry<Object?, List<WindowRow>> group,
    Iterable<Object?> values,
    double width,
  ) {
    final t = SynapTokens.of(context);
    final gap = t.gap(SynapGap.sm);
    final destinations = values
        .whereType<Object>()
        .where((v) => v != group.key)
        .toList();
    return SizedBox(
      key: ValueKey((field, group.key)),
      width: width,
      child: SynapSurface(
        subtle: true,
        padding: EdgeInsets.all(gap),
        child: Column(
          spacing: gap,
          children: [
            Row(
              spacing: gap,
              children: [
                Expanded(
                  child: Text(
                    group.key?.toString() ?? '未设置',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: t.textStyle(SynapTextRole.subtitle),
                  ),
                ),
                SynapBadge(label: '${group.value.length}'),
              ],
            ),
            Expanded(
              child: ListView.separated(
                primary: false,
                key: PageStorageKey((field, group.key)),
                itemCount: group.value.length,
                separatorBuilder: (_, _) => SizedBox(height: gap),
                itemBuilder: (_, i) =>
                    _card(group.value[i], field, destinations),
              ),
            ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final gap = t.gap(SynapGap.sm);
    final fields = _groupFields(widget.rows);
    if (fields.isEmpty) {
      return Center(
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            spacing: gap,
            children: [
              Text('当前窗口没有适合分列的字段', style: t.textStyle(SynapTextRole.subtitle)),
              Wrap(
                spacing: gap,
                children: [
                  if (widget.onLensChanged != null)
                    for (final lens in [HostLens.row, HostLens.card])
                      SynapButton(
                        compact: true,
                        label: lens.label,
                        onPressed: () => widget.onLensChanged!(lens),
                      ),
                  if (widget.onLoadMore != null)
                    SynapButton(
                      compact: true,
                      label: '加载更多',
                      onPressed: widget.onLoadMore,
                    ),
                ],
              ),
            ],
          ),
        ),
      );
    }
    final field = fields.contains(_field) ? _field! : fields.first;
    final groups = <Object?, List<WindowRow>>{};
    for (final row in widget.rows) {
      final v = row.value;
      groups.putIfAbsent(v is Map ? v[field] : null, () => []).add(row);
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: gap,
      children: [
        Row(
          spacing: gap,
          children: [
            Expanded(
              child: PopupMenuButton<String>(
                tooltip: '按字段分列',
                initialValue: field,
                onSelected: (value) => setState(() => _field = value),
                itemBuilder: (_) => [
                  for (final k in fields)
                    CheckedPopupMenuItem(
                      value: k,
                      checked: k == field,
                      child: Text(
                        k,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                ],
                child: SynapSurface(
                  subtle: true,
                  padding: EdgeInsets.all(gap),
                  child: Row(
                    spacing: gap,
                    children: [
                      Expanded(
                        child: Text(
                          '按字段分列 · $field',
                          style: t.textStyle(SynapTextRole.subtitle),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      Icon(Icons.expand_more, color: t.textSecondary),
                    ],
                  ),
                ),
              ),
            ),
            if (widget.onLoadMore != null)
              SynapIconButton(
                icon: Icons.expand_more,
                tooltip: '加载更多',
                onPressed: widget.onLoadMore,
              ),
          ],
        ),
        Expanded(
          child: LayoutBuilder(
            builder: (_, box) => ListView.separated(
              primary: false,
              scrollDirection: Axis.horizontal,
              itemCount: groups.length,
              separatorBuilder: (_, _) => SizedBox(width: gap),
              itemBuilder: (_, i) => _column(
                field,
                groups.entries.elementAt(i),
                groups.keys,
                (box.maxWidth - gap).clamp(0, 300).toDouble(),
              ),
            ),
          ),
        ),
      ],
    );
  }
}
