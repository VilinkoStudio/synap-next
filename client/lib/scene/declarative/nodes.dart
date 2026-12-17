part of '../declarative_view.dart';

class _DeclarativeViewRendererState extends State<DeclarativeViewRenderer> {
  bool _busy = false;

  /// 分片里的扩展方法共用：扩展不在 `State` 子类内，不能直接调用 `setState`。
  void _update(VoidCallback fn) => setState(fn);

  @override
  Widget build(BuildContext context) {
    return _buildNode(widget.ast, _Scope(widget.data, widget.density));
  }
}

extension _RendererNodes on _DeclarativeViewRendererState {
  // ---------------------------------------------------------------------------
  // 组件解释
  // ---------------------------------------------------------------------------

  Widget _buildNode(Object? node, _Scope scope) {
    try {
      return _buildNodeInner(node, scope);
    } catch (_) {
      // 单节点失败只影响自身，绝不白屏。
      return _hint('此部分视图暂不可用');
    }
  }

  Widget _buildNodeInner(Object? node, _Scope scope) {
    final t = SynapTokens.of(context);
    if (node == null) return const SizedBox.shrink();
    if (node is num || node is bool || node is String) {
      final text = _textOf(node);
      if (text.isEmpty) return const SizedBox.shrink();
      return Text(text, style: t.textStyle(SynapTextRole.body));
    }
    if (node is List) {
      return _column(
        [for (final item in node) _buildNode(item, scope)],
        SynapGap.sm,
        CrossAxisAlignment.start,
      );
    }
    if (node is! Map) return _hint('视图节点格式不可识别');

    final map = <String, dynamic>{
      for (final entry in node.entries) '${entry.key}': entry.value,
    };
    final kind = map[r'$node'];
    if (kind is! String || kind.isEmpty) {
      return _hint('视图节点缺少 \$node 标记');
    }

    switch (kind) {
      case 'col':
        final children = _childNodes(map['children']);
        return _column(
          [for (final child in children) _buildNode(child, scope)],
          _gapOf(map['gap']),
          _crossAlign(map['align']),
        );
      case 'row':
        return _row(map, scope);
      case 'section':
        return _section(map, scope);
      case 'text':
        final value = _textOf(_eval(map['value'], scope));
        if (value.isEmpty) return const SizedBox.shrink();
        final maxLines = _asInt(map['max_lines']);
        return Text(
          value,
          maxLines: maxLines,
          overflow: maxLines == null ? null : TextOverflow.ellipsis,
          style: t.textStyle(_roleOf(map['role'])),
        );
      case 'markdown':
        final value = _textOf(_eval(map['value'], scope));
        if (value.isEmpty) return const SizedBox.shrink();
        return Text(
          value,
          style: t.textStyle(SynapTextRole.body).copyWith(height: 1.75),
        );
      case 'badge':
        final value = _textOf(_eval(map['value'], scope));
        if (value.isEmpty) return const SizedBox.shrink();
        return SynapBadge(label: value, tone: _toneOf(map['tone']));
      case 'tag_list':
        return _tagList(map, scope);
      case 'metric':
        return SynapMetric(
          label: _textOf(_eval(map['label'], scope)),
          value: _textOf(_eval(map['value'], scope)),
          unit: map['unit'] == null ? null : _textOf(_eval(map['unit'], scope)),
        );
      case 'progress':
        return _progress(map, scope);
      case 'bar_chart':
        return _barChart(map, scope);
      case 'sparkline':
        return _sparkline(map, scope);
      case 'media':
        return _media(map, scope);
      case 'button':
        return _button(map, scope);
      case 'toggle':
        return _toggle(map, scope);
      case 'stars':
        return _stars(map, scope);
      case 'select':
        return _select(map, scope);
      case 'when':
        final cond = _truthy(_eval(map['cond'], scope));
        if (cond) return _buildNode(map['then'], scope);
        final otherwise = map['else'];
        return otherwise == null
            ? const SizedBox.shrink()
            : _buildNode(otherwise, scope);
      case 'switch':
        return _switch(map, scope);
      case 'each':
        return _each(map, scope);
      case 'embed':
        return _embed(map, scope);
      case 'container':
        return _container(map, scope);
      case 'call':
      case 'construct':
      case 'open':
        // 动作节点只作为 `on_tap` / `on_change` 子节点出现；误当内容渲染时克制提示。
        return _hint('动作节点不能直接渲染');
      default:
        return _hint('暂不支持的组件：$kind');
    }
  }

  Widget _row(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final gap = t.gap(_gapOf(map['gap']));
    final align = _crossAlign(map['align']);
    final children = _childNodes(map['children']);
    final wrap = map['wrap'] == true;

    if (wrap) {
      return Wrap(
        spacing: gap,
        runSpacing: gap,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [for (final child in children) _buildNode(child, scope)],
      );
    }

    final rowChildren = <Widget>[];
    for (var i = 0; i < children.length; i++) {
      if (i > 0) rowChildren.add(SizedBox(width: gap));
      rowChildren.add(
        Flexible(fit: FlexFit.loose, child: _buildNode(children[i], scope)),
      );
    }
    return Row(
      crossAxisAlignment: align,
      mainAxisAlignment: _mainAlign(map['align']),
      children: rowChildren,
    );
  }

  Widget _section(Map<String, dynamic> map, _Scope scope) {
    final title = _textOf(_eval(map['title'], scope));
    final child = _buildNode(map['child'], scope);
    return _SectionBlock(
      title: title,
      collapsible: map['collapsible'] == true,
      child: child,
    );
  }

  Widget _tagList(Map<String, dynamic> map, _Scope scope) {
    final raw = _eval(map['value'], scope);
    final tags = <String>[];
    if (raw is List) {
      for (final item in raw) {
        final text = _textOf(item).trim();
        if (text.isNotEmpty) tags.add(text);
      }
    } else if (raw is String) {
      for (final part in raw.split(RegExp(r'[,，、]'))) {
        final text = part.trim();
        if (text.isNotEmpty) tags.add(text);
      }
    }
    if (tags.isEmpty) return const SizedBox.shrink();
    final t = SynapTokens.of(context);
    return Wrap(
      spacing: t.gap(SynapGap.xs),
      runSpacing: t.gap(SynapGap.xs),
      children: [
        for (final tag in tags) SynapBadge(label: tag, tone: SynapTone.neutral),
      ],
    );
  }

  Widget _progress(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final value = _num(_eval(map['value'], scope)) ?? 0;
    final max = _num(_eval(map['max'], scope)) ?? 1;
    final fraction = max == 0 ? 0.0 : (value / max).clamp(0.0, 1.0);
    return ClipRRect(
      borderRadius: BorderRadius.circular(t.controlRadius),
      child: LinearProgressIndicator(
        value: fraction.toDouble(),
        minHeight: 6,
        backgroundColor: t.surfaceSubtleBg,
        color: t.accent,
      ),
    );
  }

  Widget _barChart(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final raw = _eval(map['items'], scope);
    final valueField = map['value'] is String
        ? map['value'] as String
        : 'value';
    final values = <double>[];
    if (raw is List) {
      for (final item in raw) {
        if (item is Map) {
          values.add(_num(item[valueField])?.toDouble() ?? 0);
        } else {
          values.add(_num(item)?.toDouble() ?? 0);
        }
      }
    }
    if (values.isEmpty) {
      return _hint('图表暂无数据');
    }
    return SizedBox(
      height: 72,
      width: double.infinity,
      child: CustomPaint(
        painter: _BarChartPainter(values, t.accent),
        // 标签字段仅用于选择数据列；v1 不额外渲染图例。
        child: const SizedBox.expand(),
      ),
    );
  }

  Widget _sparkline(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final raw = _eval(map['points'], scope);
    final points = <double>[];
    if (raw is List) {
      for (final item in raw) {
        final value = _num(item);
        if (value != null) points.add(value.toDouble());
      }
    }
    if (points.length < 2) {
      return _hint('趋势数据不足');
    }
    return SizedBox(
      height: 42,
      width: double.infinity,
      child: CustomPaint(
        painter: _SparklinePainter(points, t.accent),
        child: const SizedBox.expand(),
      ),
    );
  }

  Widget _media(Map<String, dynamic> map, _Scope scope) {
    final t = SynapTokens.of(context);
    final blob = _eval(map['blob'], scope);
    final text = _textOf(blob);
    final uri = Uri.tryParse(text);
    if (uri != null && (uri.scheme == 'http' || uri.scheme == 'https')) {
      return ClipRRect(
        borderRadius: BorderRadius.circular(t.controlRadius),
        child: Image.network(
          text,
          height: 160,
          width: double.infinity,
          fit: BoxFit.cover,
          errorBuilder: (context, error, stack) => _mediaPlaceholder(text),
        ),
      );
    }
    return _mediaPlaceholder(text);
  }

  Widget _mediaPlaceholder(String label) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 16),
      child: Row(
        children: [
          Icon(Icons.attachment_outlined, size: 18, color: t.textMuted),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              label.isEmpty ? '媒体附件' : label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: t.textStyle(SynapTextRole.caption),
            ),
          ),
        ],
      ),
    );
  }

  Widget _each(Map<String, dynamic> map, _Scope scope) {
    final raw = _eval(map['list'], scope);
    final varName = map['var'] is String ? map['var'] as String : 'item';
    final body = map['item'];
    if (raw is! List || raw.isEmpty) return const SizedBox.shrink();
    final children = <Widget>[];
    for (final item in raw) {
      children.add(_buildNode(body, scope.withVars({varName: item})));
    }
    final t = SynapTokens.of(context);
    // `ui.each` 没有 `gap` 选项（见 012 §六.4 词表），固定用小间距，
    // 不再读一个校验期必被拒绝的字段。
    return _column(children, SynapGap.sm, CrossAxisAlignment.start, t);
  }

  Widget _embed(Map<String, dynamic> map, _Scope scope) {
    final ref = _textOf(_eval(map['ref'], scope));
    final density = _densityOf(map['density']) ?? Density.card;
    if (widget.depth >= widget.maxDepth) {
      return _hint('嵌套层级过深，已停止继续嵌入');
    }
    if (ref.isEmpty) return _hint('嵌入目标为空');
    final builder = widget.onEmbed;
    if (builder == null) return _hint('宿主未提供嵌入入口');
    return builder(ref, density);
  }

  Widget _container(Map<String, dynamic> map, _Scope scope) {
    final projection = _textOf(_eval(map['projection'], scope));
    if (widget.depth >= widget.maxDepth) {
      return _hint('嵌套层级过深，已停止继续嵌入');
    }
    if (projection.isEmpty) return _hint('容器缺少投影');
    final builder = widget.onContainer;
    if (builder == null) return _hint('宿主未提供容器入口');
    final lens = map['lens'] == null
        ? null
        : _textOf(_eval(map['lens'], scope));
    final itemDensity =
        _densityOf(map['item_density']) ?? HostLens.parse(lens).density;
    // `key_prefix` 决定这条容器订阅的排序键窗口：必须一路传到查询，
    // 不能只在校验期承认它。`null`/空列表 = 整条投影（原语义）。
    final rawPrefix = map['key_prefix'] == null
        ? null
        : _eval(map['key_prefix'], scope);
    final prefix = _keyPrefixOf(rawPrefix);
    if (rawPrefix != null && prefix == null) {
      return _hint('容器前缀只支持标量或标量列表');
    }
    return builder(projection, lens, itemDensity, prefix);
  }

  /// `key_prefix` 的值 → 查询前缀分量；不支持的形状返回 `null`（由调用方提示）。
  List<Object?>? _keyPrefixOf(Object? raw) {
    if (raw == null) return null;
    final items = raw is List ? raw : <Object?>[raw];
    if (items.isEmpty) return null;
    final parts = <Object?>[];
    for (final item in items) {
      if (!_isPrefixPart(item)) return null;
      parts.add(item);
    }
    return parts;
  }

  /// 服务端只接受标量或 `{"$ref": "<uuid>"}` 作为键分量。
  bool _isPrefixPart(Object? value) =>
      value == null ||
      value is String ||
      value is bool ||
      value is int ||
      isTypedRef(value);

  // ---------------------------------------------------------------------------
  // 小工具
  // ---------------------------------------------------------------------------

  List<Object?> _childNodes(Object? raw) =>
      raw is List ? List<Object?>.of(raw) : const <Object?>[];

  Widget _column(
    List<Widget> children,
    SynapGap gap,
    CrossAxisAlignment align, [
    SynapTokens? tokens,
  ]) {
    final t = tokens ?? SynapTokens.of(context);
    final spacing = t.gap(gap);
    final laid = <Widget>[];
    for (final child in children) {
      // Only empty branches disappear. Charts also use SizedBox for sizing.
      if (child is SizedBox && child.child == null) continue;
      if (laid.isNotEmpty) laid.add(SizedBox(height: spacing));
      laid.add(child);
    }
    if (laid.isEmpty) return const SizedBox.shrink();
    return Column(
      crossAxisAlignment: align,
      mainAxisSize: MainAxisSize.min,
      children: laid,
    );
  }

  Widget _hint(String message) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.info_outline_rounded, size: 13, color: t.textMuted),
          const SizedBox(width: 5),
          Flexible(
            child: Text(
              message,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: t.textMuted),
            ),
          ),
        ],
      ),
    );
  }
}
