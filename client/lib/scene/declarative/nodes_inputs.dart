part of '../declarative_view.dart';

extension _RendererInputs on _DeclarativeViewRendererState {
  Widget _button(Map<String, dynamic> map, _Scope scope) {
    final label = _textOf(_eval(map['label'], scope));
    final action = map['on_tap'];
    return SynapButton(
      label: label.isEmpty ? '操作' : label,
      icon: _iconOf(map['icon']),
      kind: _buttonKindOf(map['kind']),
      compact: true,
      onPressed: _busy || action == null
          ? null
          : () => _runAction(action, scope),
    );
  }

  Widget _toggle(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final value = _truthy(_eval(map['value'], scope));
    final action = map['on_change'];
    final label = _textOf(_eval(map['label'], scope));
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        SynapSwitch(
          value: value,
          onChanged: _busy || action == null
              ? null
              : (next) => _runAction(action, scope, args: {'value': next}),
        ),
        if (label.isNotEmpty) ...[
          const SizedBox(width: 8),
          Flexible(
            child: Text(label, style: t.textStyle(SynapTextRole.caption)),
          ),
        ],
      ],
    );
  }

  Widget _stars(Map<String, dynamic> map, _Scope scope) {
    final max = (_asInt(map['max']) ?? 5).clamp(1, 10).toInt();
    final value = (_num(_eval(map['value'], scope)) ?? 0)
        .toInt()
        .clamp(0, max)
        .toInt();
    final action = map['on_change'];
    return SynapStarRating(
      value: value,
      max: max,
      onChanged: _busy || action == null
          ? null
          : (next) => _runAction(action, scope, args: {'value': next}),
    );
  }

  Widget _select(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final options = <(String, String)>[];
    final raw = _eval(map['options'], scope);
    if (raw is List) {
      for (final item in raw) {
        if (item is Map) {
          final value = _textOf(item['value'] ?? item['id'] ?? '');
          if (value.isEmpty) continue;
          final label = _textOf(item['label'] ?? item['name'] ?? value);
          options.add((value, label));
        } else {
          final value = _textOf(item);
          if (value.isNotEmpty) options.add((value, value));
        }
      }
    }
    if (options.isEmpty) return _hint('下拉选项为空');

    final current = _textOf(_eval(map['value'], scope));
    final selected = options.any((o) => o.$1 == current)
        ? current
        : options.first.$1;
    final selectedLabel = options.firstWhere((o) => o.$1 == selected).$2;
    final action = map['on_change'];

    return PopupMenuButton<String>(
      enabled: !_busy && action != null,
      tooltip: '选择',
      onSelected: action == null
          ? null
          : (value) => _runAction(action, scope, args: {'value': value}),
      itemBuilder: (context) => [
        for (final option in options)
          PopupMenuItem<String>(
            value: option.$1,
            child: Text(
              option.$2,
              style: t.textStyle(
                option.$1 == selected
                    ? SynapTextRole.subtitle
                    : SynapTextRole.body,
              ),
            ),
          ),
      ],
      child: SynapSurface(
        subtle: true,
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: Text(
                selectedLabel,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: t.textStyle(SynapTextRole.caption),
              ),
            ),
            const SizedBox(width: 4),
            Icon(Icons.expand_more_rounded, size: 16, color: t.textMuted),
          ],
        ),
      ),
    );
  }

  Widget _switch(Map<String, dynamic> map, _Scope scope) {
    final value = _eval(map['expr'], scope);
    final cases = map['cases'];
    final key = _caseKey(value);
    Object? chosen;
    var found = false;
    if (cases is Map) {
      final normalized = <String, dynamic>{
        for (final entry in cases.entries) '${entry.key}': entry.value,
      };
      if (normalized.containsKey(key)) {
        chosen = normalized[key];
        found = true;
      }
    }
    if (!found) {
      chosen = map['default'];
      if (chosen == null) return const SizedBox.shrink();
    }
    return _buildNode(chosen, scope);
  }
}
