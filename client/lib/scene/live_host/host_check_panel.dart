part of '../live_host_views.dart';

extension _HostCheckPanel on _LiveEntityPageViewState {
  Widget _buildHostCheckPanel(Map<String, dynamic> entity) {
    final t = SynapTokens.of(context);
    final fields = entity['fields'];
    final history = entity['history'];

    // 收起时只是页尾的一行小字，展开才成为一块面板。
    return SynapSurface(
      subtle: _showHostPanel,
      embedded: !_showHostPanel,
      padding: EdgeInsets.fromLTRB(
        SynapLayout.inset - 4,
        _showHostPanel ? 14 : 8,
        SynapLayout.inset,
        _showHostPanel ? 14 : 8,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Semantics(
            button: true,
            expanded: _showHostPanel,
            child: Material(
              type: MaterialType.transparency,
              child: InkWell(
                onTap: () => _update(() => _showHostPanel = !_showHostPanel),
                mouseCursor: SystemMouseCursors.click,
                borderRadius: BorderRadius.circular(t.controlRadius),
                hoverColor: t.hoverBg,
                focusColor: t.hoverBg,
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 4),
                  child: Row(
                    children: [
                      Icon(
                        _showHostPanel
                            ? Icons.keyboard_arrow_down_rounded
                            : Icons.keyboard_arrow_right_rounded,
                        size: 16,
                        color: t.textMuted,
                      ),
                      const SizedBox(width: 4),
                      Expanded(
                        child: Text(
                          '版本与原始数据',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      ),
                    ],
                  ),
                ),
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
