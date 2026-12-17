part of '../declarative_view.dart';

extension _RendererActions on _DeclarativeViewRendererState {
  // ---------------------------------------------------------------------------
  // 动作：窄腰写入、构造、打开、错误回显
  // ---------------------------------------------------------------------------

  void _snack(String message) {
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.showSnackBar(
      SnackBar(behavior: SnackBarBehavior.floating, content: Text(message)),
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

    _update(() => _busy = true);
    try {
      final data = widget.data;
      final backend = widget.backend;
      final guard = data.beforeCall;
      if (guard != null) {
        await guard(trait, method);
        if (!mounted ||
            !identical(backend, widget.backend) ||
            widget.data.entityId != entityId) {
          return;
        }
      }
      await backend.callEntity(entityId, trait, method, args);
      final refresh = data.afterCall;
      if (refresh != null) await refresh();
      if (!mounted) return;
      _snack('已更新');
    } catch (error) {
      if (!mounted) return;
      _snack('写入失败：${_shortError(error)}');
    } finally {
      if (mounted) _update(() => _busy = false);
    }
  }

  Future<void> _runConstruct(Map<String, dynamic> action, _Scope scope) async {
    final schema = action['schema'];
    if (schema is! String || schema.isEmpty) {
      _snack('新建动作缺少 schema');
      return;
    }
    final prefill = _evalArgs(action['args'], scope);

    _update(() => _busy = true);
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
        final id = await openCreateForm(
          context,
          widget.backend,
          widget.catalog,
        );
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
      if (mounted) _update(() => _busy = false);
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
}
