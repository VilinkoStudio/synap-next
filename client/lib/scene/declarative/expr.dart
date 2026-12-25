part of '../declarative_view.dart';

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
      if (map['name'] == 'entity_ref' && scope.data.entityId != null) {
        return {r'$ref': scope.data.entityId};
      }
      return scope.data.params[map['name']];
    case 'density':
      return scope.density.name;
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
    current = scope.data.entityId;
  } else if (head == 'row') {
    current = scope.data.row;
  } else {
    final trait = _traitValue(head, scope);
    if (trait.found) {
      current = trait.value;
    } else if (scope.data.row?.containsKey(head) ?? false) {
      current = scope.data.row;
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

({bool found, Object? value}) _traitValue(String head, _Scope scope) {
  for (final entry in scope.data.traits.entries) {
    final id = entry.key;
    final slash = id.lastIndexOf('/');
    final at = id.lastIndexOf('@');
    final short = id.substring(slash + 1, at > slash ? at : id.length);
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
    for (final entry in args.entries) '${entry.key}': _eval(entry.value, scope),
  };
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

  _Scope withArgs(Map<String, Object?> next) =>
      _Scope(data, density, vars: vars, args: next);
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

bool _all(List<Object?> values) => values.isNotEmpty && values.every(_truthy);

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
