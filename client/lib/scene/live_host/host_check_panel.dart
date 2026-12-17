part of '../live_host_views.dart';

extension _HostCheckPanel on _LiveEntityPageViewState {
  Widget _buildHostCheckPanel(Map<String, dynamic> entity) {
    final t = SynapTokens.of(context);
    final fields = entity['fields'];
    final history = entity['history'];

    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          MouseRegion(
            cursor: SystemMouseCursors.click,
            child: GestureDetector(
              onTap: () => _update(() => _showHostPanel = !_showHostPanel),
              child: Row(
                children: [
                  Icon(
                    _showHostPanel
                        ? Icons.keyboard_arrow_down_rounded
                        : Icons.keyboard_arrow_right_rounded,
                    size: 18,
                    color: t.textMuted,
                  ),
                  const SizedBox(width: 6),
                  Expanded(child: Text('版本与原始数据', style: t.textStyle(SynapTextRole.subtitle))),
                ],
              ),
            ),
          ),
          if (_showHostPanel) ...[
            if (entity['schema'] case final String schema)
              SelectableText(schema, style: t.textStyle(SynapTextRole.code)),
            const SizedBox(height: 12),
            if (fields is Map && fields.isNotEmpty) ...[
              Text('FIELDS', style: t.sectionLabelStyle),
              const SizedBox(height: 6),
              for (final k in fields.keys.map((e) => '$e').toList()..sort())
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      SizedBox(
                        width: 112,
                        child: Text(
                          k,
                          style: t
                              .textStyle(SynapTextRole.code)
                              .copyWith(color: t.textMuted),
                        ),
                      ),
                      Expanded(
                        child: _SynapValueWidget(
                          value: fields[k],
                          onOpenEntity: widget.onOpenEntity,
                        ),
                      ),
                    ],
                  ),
                ),
            ],
            if (history is List && history.isNotEmpty) ...[
              const SizedBox(height: 10),
              Text('HISTORY (${history.length})', style: t.sectionLabelStyle),
              const SizedBox(height: 6),
              for (final h in history.whereType<Map>())
                Padding(
                  padding: const EdgeInsets.only(bottom: 4),
                  child: Text(
                    '${'${h['block']}'.substring(0, '${h['block']}'.length.clamp(0, 12))} · '
                    '${h['at_ms'] is int ? formatTime(h['at_ms'] as int) : ''}'
                    '${h['deleted'] == true ? ' · 已删除' : ''}',
                    style: t
                        .textStyle(SynapTextRole.code)
                        .copyWith(fontSize: 11.5, color: t.textSecondary),
                  ),
                ),
            ],
            const SizedBox(height: 10),
            Text('RAW JSON', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            SelectableText(
              const JsonEncoder.withIndent('  ').convert(entity),
              style: t.textStyle(SynapTextRole.code).copyWith(fontSize: 11.5),
            ),
          ],
        ],
      ),
    );
  }
}
