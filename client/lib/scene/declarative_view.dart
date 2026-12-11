import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../backend/synap_backend.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart'
    show formatTime, isHlc, isTypedRef, refIdOf;
import 'scene_model.dart';
import 'host_containers.dart';
import 'view_matcher.dart';

/// 解释器运行期绑定的数据：实体 Trait 值 + 投影覆盖行 + 视图参数。
class ViewData {
  const ViewData({
    this.entityId,
    this.row,
    this.traits = const <String, dynamic>{},
    this.params = const <String, dynamic>{},
  });

  final String? entityId;
  final Map<String, dynamic>? row;

  /// 完整 Trait ID → 该 Trait 当前值（`getEntity` 的 `traits` 子表）。
  final Map<String, dynamic> traits;
  final Map<String, dynamic> params;
}

/// 012 §六 声明式 `view` 的纯 Flutter 薄解释器。
///
/// 只认冻结契约里的 `ui.*` 节点，不执行任何脚本；所有视觉都走
/// [SynapKit] + [SynapTokens]，因此天然适配五套 [PlatformStyle]，
/// 不出现裸像素、裸色值与平台分支。
class DeclarativeViewRenderer extends StatefulWidget {
  const DeclarativeViewRenderer({
    super.key,
    required this.backend,
    required this.ast,
    required this.data,
    required this.density,
    this.catalog,
    this.onOpenEntity,
    this.onEmbed,
    this.onContainer,
    this.depth = 0,
    this.maxDepth = 6,
  });

  final SynapBackend backend;
  final Map<String, dynamic> ast;
  final ViewData data;
  final Density density;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String>? onOpenEntity;
  final Widget Function(String ref, Density density)? onEmbed;
  final Widget Function(
    String projection,
    String? lens,
    Density itemDensity,
  )? onContainer;

  /// 当前递归深度（`embed` / `container` 每进入一层 +1）。
  final int depth;

  /// 最大递归深度：防循环引用把渲染线程拖死。
  final int maxDepth;

  @override
  State<DeclarativeViewRenderer> createState() =>
      _DeclarativeViewRendererState();
}

class _DeclarativeViewRendererState extends State<DeclarativeViewRenderer> {
  bool _busy = false;

  BuildContext get _context => context;

  @override
  Widget build(BuildContext context) {
    return _buildNode(widget.ast, _Scope(widget.data, widget.density));
  }

  // ---------------------------------------------------------------------------
  // 动作：窄腰写入、构造、打开、错误回显
  // ---------------------------------------------------------------------------

  void _snack(String message) {
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.showSnackBar(
      SnackBar(
        behavior: SnackBarBehavior.floating,
        content: Text(message),
      ),
    );
  }

  String _shortError(Object error) {
    final text = '$error';
    return text.length > 180 ? '${text.substring(0, 180)}…' : text;
  }

  Future<void> _runAction(
    Object? action,
    _Scope scope, {
    Map<String, Object?> args = const <String, Object?>{},
  }) async {
    if (_busy) return;
    if (action is! Map) {
      _snack('该控件暂未绑定可执行动作');
      return;
    }
    final map = <String, dynamic>{
      for (final entry in action.entries) '${entry.key}': entry.value,
    };
    final kind = map[r'$node'];
    final actionScope = scope.withArgs(args);

    switch (kind) {
      case 'call':
        await _runCall(map, actionScope);
      case 'construct':
        await _runConstruct(map, actionScope);
      case 'open':
        final ref = _textOf(_eval(map['ref'], actionScope));
        if (ref.isEmpty) {
          _snack('目标引用为空，无法打开');
          return;
        }
        widget.onOpenEntity?.call(ref);
      default:
        _snack('不支持的视图操作：${kind ?? '未知'}');
    }
  }

  Future<void> _runCall(Map<String, dynamic> action, _Scope scope) async {
    final entityId = widget.data.entityId;
    final trait = action['trait'];
    final method = action['method'];
    if (entityId == null || entityId.isEmpty) {
      _snack('缺少实体上下文，无法写入');
      return;
    }
    if (trait is! String || method is! String) {
      _snack('写入动作缺少 trait / method');
      return;
    }
    final args = _evalArgs(action['args'], scope);

    setState(() => _busy = true);
    try {
      await widget.backend.callEntity(entityId, trait, method, args);
      if (!mounted) return;
      _snack('已更新');
    } catch (error) {
      if (!mounted) return;
      _snack('写入失败：${_shortError(error)}');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _runConstruct(Map<String, dynamic> action, _Scope scope) async {
    final schema = action['schema'];
    if (schema is! String || schema.isEmpty) {
      _snack('新建动作缺少 schema');
      return;
    }
    final prefill = _evalArgs(action['args'], scope);

    setState(() => _busy = true);
    try {
      Map<String, dynamic>? info;
      try {
        info = await widget.backend.schemaInfo(schema);
      } catch (_) {
        info = null;
      }
      if (!mounted) return;

      final required = _requiredConstructArgs(info);
      final complete = required == null
          ? prefill.values.every((value) => value != null)
          : required.every(
              (name) => prefill[name] != null && '${prefill[name]}'.isNotEmpty,
            );

      if (!complete) {
        // 缺必填项：交给宿主新建表单，带当前 schema 与目录。
        final id = await openCreateForm(_context, widget.backend, widget.catalog);
        if (!mounted || id == null) return;
        _snack('已新建记录');
        widget.onOpenEntity?.call(id);
        return;
      }

      final id = await widget.backend.createEntity(schema, prefill);
      if (!mounted) return;
      _snack('已新建记录');
      widget.onOpenEntity?.call(id);
    } catch (error) {
      if (!mounted) return;
      _snack('新建失败：${_shortError(error)}');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// 兼容 `construct.args` 的两种形状：`[{name, optional?}]` 列表或名称映射。
  List<String>? _requiredConstructArgs(Map<String, dynamic>? info) {
    final construct = info?['construct'];
    if (construct is! Map) return null;
    final args = construct['args'];
    if (args is List) {
      final required = <String>[];
      for (final item in args) {
        if (item is Map && item['name'] is String) {
          if (item['optional'] != true) required.add(item['name'] as String);
        }
      }
      return required;
    }
    if (args is Map) {
      final required = <String>[];
      for (final entry in args.entries) {
        final value = entry.value;
        final optional = value is Map && value['optional'] == true;
        if (!optional) required.add('${entry.key}');
      }
      return required;
    }
    return null;
  }

  // ---------------------------------------------------------------------------
  // 表达式求值（冻结契约 §二.3）
  // ---------------------------------------------------------------------------

  Object? _eval(Object? node, _Scope scope) {
    if (node == null) return null;
    if (node is num || node is bool || node is String) return node;
    if (node is List) {
      return <Object?>[for (final item in node) _eval(item, scope)];
    }
    if (node is! Map) return null;

    final map = <String, dynamic>{
      for (final entry in node.entries) '${entry.key}': entry.value,
    };
    final kind = map[r'$node'];
    if (kind is! String) return map;

    switch (kind) {
      case 'get':
        final path = map['path'];
        return path is String ? _getPath(path, scope) : null;
      case 'arg':
        return scope.args[map['name']];
      case 'param':
        return widget.data.params[map['name']];
      case 'density':
        return widget.density.name;
      case 'coalesce':
        final items = map['items'];
        if (items is List) {
          for (final item in items) {
            final value = _eval(item, scope);
            if (value != null) return value;
          }
        }
        return null;
      case 'fmt':
        final tpl = map['tpl'];
        final args = map['args'];
        final values = <Object?>[];
        if (args is List) {
          for (final item in args) {
            values.add(_eval(item, scope));
          }
        }
        return _formatTemplate(tpl is String ? tpl : '', values);
      case 'eq':
        return _equals(_eval(map['left'], scope), _eval(map['right'], scope));
      case 'ne':
        return !_equals(_eval(map['left'], scope), _eval(map['right'], scope));
      case 'gt':
        return _compare(map, scope) > 0;
      case 'gte':
        return _compare(map, scope) >= 0;
      case 'lt':
        return _compare(map, scope) < 0;
      case 'lte':
        return _compare(map, scope) <= 0;
      case 'and':
        return _all(_evalList(map['items'], scope));
      case 'or':
        return _any(_evalList(map['items'], scope));
      case 'not':
        return !_truthy(_eval(map['expr'], scope));
      default:
        // 位置表达式/未知表达式：安全降级为 null，绝不抛到渲染层。
        return null;
    }
  }

  List<Object?> _evalList(Object? items, _Scope scope) {
    if (items is! List) return const <Object?>[];
    return <Object?>[for (final item in items) _eval(item, scope)];
  }

  int _compare(Map<String, dynamic> map, _Scope scope) {
    final left = _num(_eval(map['left'], scope));
    final right = _num(_eval(map['right'], scope));
    if (left == null || right == null) return 0;
    return left.compareTo(right);
  }

  Object? _getPath(String path, _Scope scope) {
    final segments = path.split('.').where((e) => e.isNotEmpty).toList();
    if (segments.isEmpty) return null;

    final head = segments.first;
    Object? current;
    var rest = segments.skip(1).toList();

    if (scope.vars.containsKey(head)) {
      current = scope.vars[head];
    } else if (head == 'id') {
      current = widget.data.entityId;
    } else if (head == 'row') {
      current = widget.data.row;
    } else {
      final trait = _traitValue(head);
      if (trait.found) {
        current = trait.value;
      } else if (widget.data.row?.containsKey(head) ?? false) {
        current = widget.data.row;
        rest = segments;
      } else {
        return null;
      }
    }

    for (final segment in rest) {
      current = _step(current, segment);
      if (current == null) return null;
    }
    return current;
  }

  ({bool found, Object? value}) _traitValue(String head) {
    for (final entry in widget.data.traits.entries) {
      final id = entry.key;
      final slash = id.lastIndexOf('/');
      final at = id.lastIndexOf('@');
      final short = id.substring(
        slash + 1,
        at > slash ? at : id.length,
      );
      if (short == head || id == head) {
        return (found: true, value: entry.value);
      }
    }
    return (found: false, value: null);
  }

  Object? _step(Object? current, String segment) {
    if (current is Map) {
      if (current.containsKey(segment)) return current[segment];
      final wrapped = current[r'$map'];
      if (wrapped is Map && wrapped.containsKey(segment)) {
        return wrapped[segment];
      }
      return null;
    }
    if (current is List) {
      final index = int.tryParse(segment);
      if (index != null && index >= 0 && index < current.length) {
        return current[index];
      }
    }
    return null;
  }

  Map<String, dynamic> _evalArgs(Object? args, _Scope scope) {
    if (args is! Map) return <String, dynamic>{};
    return <String, dynamic>{
      for (final entry in args.entries)
        '${entry.key}': _eval(entry.value, scope),
    };
  }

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
        Flexible(
          fit: FlexFit.loose,
          child: _buildNode(children[i], scope),
        ),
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
    final valueField = map['value'] is String ? map['value'] as String : 'value';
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
    if (uri != null &&
        (uri.scheme == 'http' || uri.scheme == 'https')) {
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
    final value =
        (_num(_eval(map['value'], scope)) ?? 0).toInt().clamp(0, max).toInt();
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
    final selectedLabel =
        options.firstWhere((o) => o.$1 == selected).$2;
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
    return _column(
      children,
      _gapOf(map['gap']),
      CrossAxisAlignment.start,
      t,
    );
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
    final lens = map['lens'] == null ? null : _textOf(_eval(map['lens'], scope));
    final itemDensity = _densityOf(map['item_density']) ?? HostLens.parse(lens).density;
    return builder(projection, lens, itemDensity);
  }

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
    final visible = children.where((child) => child is! SizedBox).toList();
    if (visible.isEmpty) return const SizedBox.shrink();
    final laid = <Widget>[];
    for (var i = 0; i < visible.length; i++) {
      if (i > 0) laid.add(SizedBox(height: spacing));
      laid.add(visible[i]);
    }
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
              style: t.textStyle(SynapTextRole.caption)
                  .copyWith(color: t.textMuted),
            ),
          ),
        ],
      ),
    );
  }
}

/// 槽位接管：先按匹配器取最高特异性候选，再按需加载 AST；没有候选、
/// 加载中或拉取失败时无缝渲染调用方的 011 默认兜底。
class DeclarativeViewSlot extends StatefulWidget {
  const DeclarativeViewSlot({
    super.key,
    required this.backend,
    required this.matcher,
    required this.slot,
    required this.density,
    required this.target,
    required this.data,
    required this.fallback,
    this.pinnedViewId,
    this.catalog,
    this.onOpenEntity,
    this.onEmbed,
    this.onContainer,
    this.depth = 0,
  });

  final SynapBackend backend;
  final ViewMatcher matcher;
  final String slot;
  final Density density;
  final ViewTarget target;
  final ViewData data;
  final Widget fallback;
  final String? pinnedViewId;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String>? onOpenEntity;
  final Widget Function(String ref, Density density)? onEmbed;
  final Widget Function(String projection, String? lens, Density itemDensity)?
      onContainer;
  final int depth;

  @override
  State<DeclarativeViewSlot> createState() => _DeclarativeViewSlotState();
}

class _DeclarativeViewSlotState extends State<DeclarativeViewSlot> {
  ViewMatch? _match;
  Map<String, dynamic>? _ast;
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _resolve();
  }

  @override
  void didUpdateWidget(DeclarativeViewSlot oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.matcher != widget.matcher ||
        oldWidget.slot != widget.slot ||
        oldWidget.density != widget.density ||
        oldWidget.target != widget.target ||
        oldWidget.pinnedViewId != widget.pinnedViewId) {
      _resolve();
    }
  }

  Future<void> _resolve() async {
    final generation = ++_generation;
    final matches = widget.matcher.match(
      slot: widget.slot,
      density: widget.density,
      schema: widget.target.schema,
      projection: widget.target.projection,
      traits: widget.target.traits,
      pinnedViewId: widget.pinnedViewId,
    );
    if (matches.isEmpty) {
      if (!mounted || generation != _generation) return;
      setState(() {
        _match = null;
        _ast = null;
      });
      return;
    }
    final match = matches.first;
    final ast = await widget.matcher.loadAst(widget.backend, match.meta);
    if (!mounted || generation != _generation) return;
    setState(() {
      _match = match;
      _ast = ast;
    });
  }

  @override
  Widget build(BuildContext context) {
    final ast = _ast;
    final match = _match;
    if (ast == null || match == null) return widget.fallback;
    return DeclarativeViewRenderer(
      backend: widget.backend,
      ast: ast,
      data: widget.data,
      density: widget.density,
      catalog: widget.catalog,
      onOpenEntity: widget.onOpenEntity,
      onEmbed: widget.onEmbed,
      onContainer: widget.onContainer,
      depth: widget.depth,
    );
  }
}

// -----------------------------------------------------------------------------
// 内部辅助：作用域 / 文案 / 枚举解析 / 轻量图元
// -----------------------------------------------------------------------------

class _Scope {
  const _Scope(
    this.data,
    this.density, {
    this.vars = const <String, Object?>{},
    this.args = const <String, Object?>{},
  });

  final ViewData data;
  final Density density;
  final Map<String, Object?> vars;
  final Map<String, Object?> args;

  _Scope withVars(Map<String, Object?> next) => _Scope(
        data,
        density,
        vars: <String, Object?>{...vars, ...next},
        args: args,
      );

  _Scope withArgs(Map<String, Object?> next) => _Scope(
        data,
        density,
        vars: vars,
        args: next,
      );
}

class _SectionBlock extends StatefulWidget {
  const _SectionBlock({
    required this.title,
    required this.collapsible,
    required this.child,
  });

  final String title;
  final bool collapsible;
  final Widget child;

  @override
  State<_SectionBlock> createState() => _SectionBlockState();
}

class _SectionBlockState extends State<_SectionBlock> {
  bool _expanded = true;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final header = Row(
      children: [
        if (widget.title.isNotEmpty) ...[
          Expanded(
            child: Text(
              widget.title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: t.sectionLabelStyle,
            ),
          ),
          if (widget.collapsible)
            Icon(
              _expanded
                  ? Icons.keyboard_arrow_down_rounded
                  : Icons.keyboard_arrow_right_rounded,
              size: 17,
              color: t.textMuted,
            ),
        ],
      ],
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (widget.title.isNotEmpty)
          widget.collapsible
              ? MouseRegion(
                  cursor: SystemMouseCursors.click,
                  child: GestureDetector(
                    onTap: () => setState(() => _expanded = !_expanded),
                    child: header,
                  ),
                )
              : header,
        if (widget.title.isNotEmpty && (_expanded || !widget.collapsible))
          SizedBox(height: t.gap(SynapGap.xs)),
        if (_expanded || !widget.collapsible) widget.child,
      ],
    );
  }
}

class _SparklinePainter extends CustomPainter {
  _SparklinePainter(this.points, this.color);

  final List<double> points;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (points.length < 2 || size.width <= 0 || size.height <= 0) return;
    var minV = points.first;
    var maxV = points.first;
    for (final value in points) {
      minV = math.min(minV, value);
      maxV = math.max(maxV, value);
    }
    final span = maxV - minV == 0 ? 1.0 : maxV - minV;
    final path = Path();
    for (var i = 0; i < points.length; i++) {
      final x = size.width * i / (points.length - 1);
      final y = size.height -
          (points[i] - minV) / span * (size.height * 0.86) -
          size.height * 0.07;
      if (i == 0) {
        path.moveTo(x, y);
      } else {
        path.lineTo(x, y);
      }
    }
    canvas.drawPath(
      path,
      Paint()
        ..color = color
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.8
        ..strokeCap = StrokeCap.round
        ..strokeJoin = StrokeJoin.round
        ..isAntiAlias = true,
    );
  }

  @override
  bool shouldRepaint(covariant _SparklinePainter oldDelegate) => true;
}

class _BarChartPainter extends CustomPainter {
  _BarChartPainter(this.values, this.color);

  final List<double> values;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (values.isEmpty || size.width <= 0 || size.height <= 0) return;
    var peak = 0.0;
    for (final value in values) {
      peak = math.max(peak, value.abs());
    }
    if (peak == 0) peak = 1;
    final slot = size.width / values.length;
    final barWidth = math.min(slot * 0.62, 18.0);
    final paint = Paint()..color = color.withValues(alpha: 0.85);
    for (var i = 0; i < values.length; i++) {
      final height = values[i].abs() / peak * (size.height * 0.88);
      final left = slot * i + (slot - barWidth) / 2;
      final rect = Rect.fromLTWH(
        left,
        size.height - height,
        barWidth,
        math.max(height, 1.5),
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(2)),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(covariant _BarChartPainter oldDelegate) => true;
}

// -----------------------------------------------------------------------------
// 值求值小工具
// -----------------------------------------------------------------------------

String _textOf(Object? value) {
  if (value == null) return '';
  if (value is String) return value;
  if (value is num) {
    if (value is double) {
      if (!value.isFinite) return '$value';
      if (value == value.roundToDouble() && value.abs() < 1e15) {
        return value.toInt().toString();
      }
      final text = value.toStringAsFixed(3);
      return text
          .replaceFirst(RegExp(r'0+$'), '')
          .replaceFirst(RegExp(r'\.$'), '');
    }
    return '$value';
  }
  if (value is bool) return value ? '是' : '否';
  if (isTypedRef(value)) {
    return refIdOf(value) ?? '';
  }
  if (value is Map) {
    if (isHlc(value)) {
      final parts = value[r'$hlc'];
      if (parts is List && parts.isNotEmpty && parts.first is int) {
        return formatTime(parts.first as int);
      }
    }
    if (value[r'$map'] is Map) {
      return _textOf(value[r'$map']);
    }
    for (final key in const ['label', 'title', 'name', 'id', 'value']) {
      if (value[key] != null) return _textOf(value[key]);
    }
    return '${value.length} 个字段';
  }
  if (value is List) {
    return value.map(_textOf).where((e) => e.isNotEmpty).join('，');
  }
  return '$value';
}

num? _num(Object? value) {
  if (value is num) return value;
  if (value is String) return num.tryParse(value.trim());
  return null;
}

int? _asInt(Object? value) {
  if (value is int) return value;
  if (value is num) return value.toInt();
  if (value is String) return int.tryParse(value.trim());
  return null;
}

bool _truthy(Object? value) {
  if (value == null) return false;
  if (value is bool) return value;
  if (value is num) return value != 0;
  if (value is String) return value.isNotEmpty;
  if (value is List) return value.isNotEmpty;
  if (value is Map) return value.isNotEmpty;
  return true;
}

bool _all(List<Object?> values) =>
    values.isNotEmpty && values.every(_truthy);

bool _any(List<Object?> values) => values.any(_truthy);

bool _equals(Object? left, Object? right) {
  if (identical(left, right)) return true;
  final a = _num(left);
  final b = _num(right);
  if (a != null && b != null) return a == b;
  return _textOf(left) == _textOf(right);
}

String _formatTemplate(String template, List<Object?> args) {
  var result = template;
  for (var i = 0; i < args.length; i++) {
    result = result.replaceAll('{$i}', _textOf(args[i]));
  }
  return result.replaceAllMapped(RegExp(r'\{\d+\}'), (_) => '');
}

String _caseKey(Object? value) {
  if (value == null) return '';
  if (value is String) return value;
  if (value is bool) return value ? 'true' : 'false';
  if (value is num) {
    if (value is double && value == value.roundToDouble()) {
      return value.toInt().toString();
    }
    return '$value';
  }
  return _textOf(value);
}

SynapGap _gapOf(Object? raw) => switch ('$raw') {
      'xs' => SynapGap.xs,
      'sm' => SynapGap.sm,
      'md' => SynapGap.md,
      'lg' => SynapGap.lg,
      _ => SynapGap.sm,
    };

CrossAxisAlignment _crossAlign(Object? raw) => switch ('$raw') {
      'center' => CrossAxisAlignment.center,
      'end' => CrossAxisAlignment.end,
      'stretch' => CrossAxisAlignment.stretch,
      _ => CrossAxisAlignment.start,
    };

MainAxisAlignment _mainAlign(Object? raw) => switch ('$raw') {
      'center' => MainAxisAlignment.center,
      'end' => MainAxisAlignment.end,
      _ => MainAxisAlignment.start,
    };

SynapTextRole _roleOf(Object? raw) => switch ('$raw') {
      'title' => SynapTextRole.title,
      'subtitle' => SynapTextRole.subtitle,
      'caption' => SynapTextRole.caption,
      'code' => SynapTextRole.code,
      _ => SynapTextRole.body,
    };

SynapTone _toneOf(Object? raw) => switch ('$raw') {
      'accent' => SynapTone.accent,
      'ok' => SynapTone.ok,
      'warn' => SynapTone.warn,
      'danger' => SynapTone.danger,
      _ => SynapTone.neutral,
    };

SynapButtonKind _buttonKindOf(Object? raw) => switch ('$raw') {
      'primary' => SynapButtonKind.primary,
      'ghost' => SynapButtonKind.ghost,
      'danger' => SynapButtonKind.danger,
      _ => SynapButtonKind.secondary,
    };

Density? _densityOf(Object? raw) => switch ('$raw') {
      'chip' => Density.chip,
      'row' => Density.row,
      'card' => Density.card,
      'page' => Density.page,
      _ => null,
    };

IconData? _iconOf(Object? raw) {
  if (raw is! String) return null;
  return switch (raw) {
    'add' || 'plus' => Icons.add_rounded,
    'edit' => Icons.edit_outlined,
    'delete' => Icons.delete_outline_rounded,
    'refresh' => Icons.refresh_rounded,
    'open' || 'external' => Icons.open_in_new_rounded,
    'star' => Icons.star_rounded,
    'check' => Icons.check_rounded,
    'close' => Icons.close_rounded,
    _ => null,
  };
}
