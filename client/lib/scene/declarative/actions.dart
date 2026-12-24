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
            !(data.isCurrent?.call() ?? true) ||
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
      final backend = widget.backend;
      final isCurrent =
          widget.data.isCurrent ??
          () => mounted && identical(backend, widget.backend);
      final info = await backend.schemaInfo(schema);
      if (!mounted || !identical(backend, widget.backend)) return;

      final missing = _missingConstructArgs(info, prefill);
      final id = missing.isEmpty
          ? await backend.createEntity(schema, prefill)
          : await openEntryForm(
              context,
              backend,
              label: '新建 $schema',
              schema: schema,
              parameters: missing,
              prefill: null,
              selection: '',
              create: (values) {
                if (!isCurrent()) throw StateError('资料库已切换，请重新打开表单');
                return backend.createEntity(schema, {...prefill, ...values});
              },
            );
      if (!mounted || id == null) return;
      _snack('已新建记录');
      widget.onOpenEntity?.call(id);
    } catch (error) {
      if (!mounted) return;
      _snack('新建失败：${_shortError(error)}');
    } finally {
      if (mounted) _update(() => _busy = false);
    }
  }

  /// 节点的类型签名用 ? 标注可选参数，旧目录也允许显式 optional。
  Map<String, String> _missingConstructArgs(
    Map<String, dynamic> info,
    Map<String, dynamic> prefill,
  ) {
    final missing = <String, String>{};
    final construct = info['construct'];
    final args = construct is Map ? construct['args'] : null;

    void check(String name, Object? spec) {
      final value = prefill[name];
      if (value != null && (value is! String || value.trim().isNotEmpty)) {
        return;
      }
      if (spec is Map && spec['optional'] == true) return;
      final type = spec is Map ? spec['type'] : spec;
      final raw = type is String ? type.trim() : 'text';
      if (!raw.endsWith('?')) missing[name] = raw;
    }

    if (args is Map) {
      args.cast<String, dynamic>().forEach(check);
    } else if (args is List) {
      for (final item in args) {
        if (item is Map && item['name'] is String) {
          check(item['name'] as String, item);
        }
      }
    }
    return missing;
  }
}
