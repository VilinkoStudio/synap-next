import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../backend/synap_backend.dart';

/// 按 `construct.args` 生成的新建表单。
///
/// 只填参数不填派生字段；`construct: null`（自动组合或无签名旧构造器）
/// 明确提示没有通用表单，不回退到 JSON 手写。
Future<String?> openCreateForm(
  BuildContext context,
  SynapBackend backend,
  Map<String, dynamic>? catalog, {
  String initialText = '',
  Future<String> Function(String, Map<String, dynamic>)? create,
}) {
  final schemas = <String>[
    for (final s in (catalog?['schemas'] as List? ?? const []))
      if (s is Map &&
          s['id'] is String &&
          s['id'] != 'synap.workspace/page_migration@1')
        s['id'] as String,
  ]..sort();
  if (schemas.isEmpty) {
    ScaffoldMessenger.of(
      context,
    ).showSnackBar(const SnackBar(content: Text('目录里没有可用的 schema')));
    return Future.value(null);
  }
  var schema = schemas.firstWhere(
    (s) => s.startsWith('lab/'),
    orElse: () => schemas.first,
  );
  if (initialText.isNotEmpty) {
    final matched = schemas.where((s) => s.contains(initialText)).firstOrNull;
    final note = schemas
        .where((s) => s == 'synap.workspace/note@1')
        .firstOrNull;
    schema = matched ?? note ?? schema;
  }
  return showDialog<String>(
    context: context,
    useRootNavigator: false,
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, setLocal) => AlertDialog(
        title: const Text('新建记录'),
        content: SizedBox(
          width: 560,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              DropdownButtonFormField<String>(
                initialValue: schema,
                isExpanded: true,
                decoration: const InputDecoration(
                  labelText: '类型',
                  border: OutlineInputBorder(),
                ),
                items: [
                  for (final s in schemas)
                    DropdownMenuItem(value: s, child: Text(s)),
                ],
                onChanged: (v) {
                  if (v != null) setLocal(() => schema = v);
                },
              ),
              const SizedBox(height: 12),
              Flexible(
                child: SingleChildScrollView(
                  child: _ArgForm(
                    key: ValueKey(schema),
                    backend: backend,
                    schema: schema,
                    initialText: initialText,
                    create: create ?? backend.createEntity,
                    onCreated: (id) => Navigator.pop(ctx, id),
                  ),
                ),
              ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: const Text('取消'),
          ),
        ],
      ),
    ),
  );
}

/// Entry parameters already exclude the source. Neither it nor the target
/// schema can be changed in this dialog.
Future<String?> openEntryForm(
  BuildContext context,
  SynapBackend backend, {
  required String label,
  required String schema,
  required Map<String, dynamic> parameters,
  required String? prefill,
  required String selection,
  required Future<String> Function(Map<String, dynamic>) create,
}) => showDialog<String>(
  context: context,
  useRootNavigator: false,
  builder: (ctx) => AlertDialog(
    title: Text(label),
    content: SizedBox(
      width: 480,
      child: SingleChildScrollView(
        child: _ArgForm(
          backend: backend,
          schema: schema,
          parameters: parameters,
          prefill: prefill,
          initialText: selection,
          create: (_, values) => create(values),
          onCreated: (id) => Navigator.pop(ctx, id),
        ),
      ),
    ),
    actions: [
      TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('取消')),
    ],
  ),
);

class _ArgType {
  _ArgType({required this.optional, required this.base, this.item});

  final bool optional;
  final String base;
  final String? item;

  static _ArgType parse(String raw) {
    var s = raw.trim();
    var optional = false;
    if (s.endsWith('?')) {
      optional = true;
      s = s.substring(0, s.length - 1).trim();
    }
    if (s.startsWith('[') && s.endsWith(']')) {
      return _ArgType(
        optional: optional,
        base: 'list',
        item: s.substring(1, s.length - 1).trim(),
      );
    }
    return _ArgType(optional: optional, base: s);
  }

  bool get isInt => const {
    'u8',
    'u16',
    'u32',
    'u64',
    'i8',
    'i16',
    'i32',
    'i64',
    'int',
  }.contains(base);
  bool get isFloat => base == 'float' || base == 'f64';
  bool get isText => base == 'text' || base == 'string';
}

class _ArgForm extends StatefulWidget {
  const _ArgForm({
    super.key,
    required this.backend,
    required this.schema,
    required this.initialText,
    this.parameters,
    this.prefill,
    required this.create,
    required this.onCreated,
  });

  final SynapBackend backend;
  final String schema;
  final String initialText;
  final Map<String, dynamic>? parameters;
  final String? prefill;
  final Future<String> Function(String, Map<String, dynamic>) create;
  final void Function(String id) onCreated;

  @override
  State<_ArgForm> createState() => _ArgFormState();
}

class _ArgFormState extends State<_ArgForm> {
  Map<String, dynamic>? _info;
  String? _error;
  String? _blocked;
  bool _submitting = false;
  final _text = <String, TextEditingController>{};
  final _bool = <String, bool?>{};
  final _multiline = <String, bool>{};

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    for (final c in _text.values) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final info = widget.parameters == null
          ? await widget.backend.schemaInfo(widget.schema)
          : const <String, dynamic>{};
      if (!mounted) return;
      setState(() => _info = info);
      _checkSupport();
      final args = _args;
      if (args != null && widget.initialText.isNotEmpty) {
        final candidates = widget.parameters == null
            ? ['title', 'text', 'body', ...args.keys]
            : [if (widget.prefill != null) widget.prefill!];
        final field = candidates
            .where(
              (name) =>
                  args.containsKey(name) &&
                  _ArgType.parse('${args[name]}').isText,
            )
            .firstOrNull;
        if (field != null) {
          _text[field] = TextEditingController(text: widget.initialText);
        }
      }
    } catch (e) {
      if (mounted) setState(() => _error = '读 schema 定义失败：$e');
    }
  }

  Map<String, dynamic>? get _args {
    if (widget.parameters != null) return widget.parameters;
    final construct = _info?['construct'];
    if (construct is Map && construct['args'] is Map) {
      return (construct['args'] as Map).cast<String, dynamic>();
    }
    return null;
  }

  /// 签名里有必填但不支持的控件就禁用提交并说明哪项不支持。
  void _checkSupport() {
    final args = _args;
    if (args == null) return;
    for (final name in args.keys.toList()..sort()) {
      final type = _ArgType.parse('${args[name]}');
      if (_supported(name, type) == null && !type.optional) {
        _blocked = '「$name」（${args[name]}）暂无输入控件不能创建';
        return;
      }
    }
    _blocked = null;
  }

  /// 返回 null 表示该参数没有对应控件。
  String? _supported(String name, _ArgType type) {
    if (type.isText || type.isInt || type.isFloat) return 'text';
    if (type.base == 'bool') return 'bool';
    if (type.base == 'list' && (type.item == 'text' || type.item == 'string')) {
      return 'text';
    }
    if (type.base == 'ref') return 'text';
    if (type.base == 'list' && type.item == 'ref') return 'text';
    if ((type.base == 'hlc' || type.base == 'time') && type.optional) {
      return 'omit';
    }
    if (type.optional) return 'omit';
    return null;
  }

  bool get _canSubmit {
    if (_submitting || _blocked != null || _args == null) return false;
    final args = _args!;
    for (final name in args.keys) {
      final type = _ArgType.parse('${args[name]}');
      if (type.optional) continue;
      if (type.base == 'bool') {
        if (_bool[name] == null) return false;
      } else {
        final text = _text[name]?.text.trim() ?? '';
        if (text.isEmpty) return false;
      }
    }
    return true;
  }

  Future<void> _submit() async {
    final args = _args;
    if (args == null) return;
    setState(() {
      _submitting = true;
      _error = null;
    });
    try {
      final out = <String, dynamic>{};
      for (final name in args.keys) {
        final type = _ArgType.parse('${args[name]}');
        if (type.base == 'bool') {
          final v = _bool[name];
          if (v != null) out[name] = v;
          continue;
        }
        final text = _text[name]?.text.trim() ?? '';
        if (text.isEmpty) continue;
        out[name] = _encode(name, type, text);
      }
      final id = await widget.create(widget.schema, out);
      if (!mounted || ModalRoute.of(context)?.isCurrent != true) return;
      widget.onCreated(id);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _submitting = false;
      });
    }
  }

  dynamic _encode(String name, _ArgType type, String text) {
    if (type.isText) return text;
    if (type.isInt) {
      final v = int.tryParse(text);
      if (v == null) throw FormatException('「$name」不是整数');
      return v;
    }
    if (type.isFloat) {
      final v = double.tryParse(text);
      if (v == null) throw FormatException('「$name」不是数字');
      return v;
    }
    if (type.base == 'ref') {
      return {r'$ref': text};
    }
    if (type.base == 'list' && type.item == 'ref') {
      return [
        for (final part in text.split(RegExp(r'[,，\n]')))
          if (part.trim().isNotEmpty) {r'$ref': part.trim()},
      ];
    }
    if (type.base == 'list') {
      return [
        for (final part in text.split(RegExp(r'[,，\n]')))
          if (part.trim().isNotEmpty) part.trim(),
      ];
    }
    throw FormatException('「$name」暂不支持');
  }

  @override
  Widget build(BuildContext context) {
    if (_error != null && _info == null) {
      return Text(_error!, style: const TextStyle(color: Colors.red));
    }
    if (_info == null) {
      return const Center(child: CircularProgressIndicator());
    }
    final args = _args;
    if (args == null) {
      return const Text('该类型没有可用的通用创建表单（自动组合或旧构造器缺少参数签名）仍可浏览已有记录。');
    }
    final names = args.keys.toList()..sort();
    final required = names.where((n) => !_ArgType.parse('${args[n]}').optional);
    final optional = names.where((n) => _ArgType.parse('${args[n]}').optional);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (_info?['doc'] is String && (_info?['doc'] as String).isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Text(
              '${_info?['doc']}',
              style: TextStyle(color: Colors.grey.shade700),
            ),
          ),
        for (final n in [...required, ...optional]) _field(n, '${args[n]}'),
        if (_blocked != null) ...[
          const SizedBox(height: 8),
          Text(_blocked!, style: const TextStyle(color: Colors.red)),
        ],
        if (_error != null) ...[
          const SizedBox(height: 8),
          Text(_error!, style: const TextStyle(color: Colors.red)),
        ],
        const SizedBox(height: 12),
        FilledButton(
          onPressed: _canSubmit ? _submit : null,
          child: Text(_submitting ? '创建中…' : '创建'),
        ),
      ],
    );
  }

  Widget _field(String name, String rawType) {
    final type = _ArgType.parse(rawType);
    final kind = _supported(name, type);
    final label = widget.parameters == null
        ? '$name（$rawType${type.optional ? '' : ' · 必填'}）'
        : switch (name) {
            'title' => '标题',
            'text' || 'body' => '正文',
            'source' => '来源（可选）',
            'tags' => '标签（可选）',
            _ => name,
          };
    if (kind == 'omit') {
      return Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: Text(
          '$name：不支持输入已留空',
          style: TextStyle(color: Colors.grey.shade600),
        ),
      );
    }
    if (kind == null) {
      return Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: Text('$label：暂无输入控件', style: const TextStyle(color: Colors.red)),
      );
    }
    if (type.base == 'bool') {
      return Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: DropdownButtonFormField<bool?>(
          initialValue: _bool[name],
          decoration: InputDecoration(
            labelText: label,
            border: const OutlineInputBorder(),
          ),
          items: [
            if (type.optional)
              const DropdownMenuItem(value: null, child: Text('未填写')),
            const DropdownMenuItem(value: true, child: Text('是')),
            const DropdownMenuItem(value: false, child: Text('否')),
          ],
          onChanged: (v) => setState(() => _bool[name] = v),
        ),
      );
    }
    final controller = _text.putIfAbsent(name, () => TextEditingController());
    final multiline = _multiline.putIfAbsent(
      name,
      () =>
          type.isText &&
          (name == 'text' || name == 'body' || (type.item != null)),
    );
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: TextField(
        controller: controller,
        maxLines: multiline ? 4 : 1,
        keyboardType: (type.isInt || type.isFloat)
            ? const TextInputType.numberWithOptions(decimal: true)
            : null,
        inputFormatters: type.isInt
            ? [FilteringTextInputFormatter.allow(RegExp(r'-?[0-9]'))]
            : null,
        decoration: InputDecoration(
          labelText: label,
          border: const OutlineInputBorder(),
        ),
        onChanged: (_) => setState(() {}),
      ),
    );
  }
}
