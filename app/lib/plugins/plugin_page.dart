import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../backend/synap_backend.dart';
import 'entry_editor.dart';
import 'plugin_controller.dart';
import 'ui_plugin.dart';

class PluginPage extends StatefulWidget {
  const PluginPage({super.key, required this.plugin, required this.controller});
  final UiPlugin plugin;
  final PluginController controller;
  @override
  State<PluginPage> createState() => _PluginPageState();
}

class _PluginPageState extends State<PluginPage> {
  DateTime _date = DateUtils.dateOnly(DateTime.now());
  String? _filter;
  final List<Map<String, dynamic>> _rows = [];
  String? _next;
  Object? _error;
  bool _loading = true;
  bool _writing = false;
  int _generation = 0;
  double _calendarHeight = 330;
  SynapBackend get _backend => widget.controller.backend;

  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_onChanged);
    _load();
  }

  @override
  void dispose() {
    _generation++;
    widget.controller.removeListener(_onChanged);
    super.dispose();
  }

  void _onChanged() {
    if (!widget.controller.busy) _load();
  }

  bool _onScroll(ScrollNotification notification) {
    if (notification.metrics.axis == Axis.vertical &&
        notification.metrics.extentAfter < 240 &&
        _next != null &&
        !_loading &&
        _error == null) {
      _load(append: true);
    }
    return false;
  }

  Future<void> _load({bool append = false}) async {
    final generation = ++_generation;
    setState(() {
      _loading = true;
      _error = null;
      if (!append) {
        _rows.clear();
        _next = null;
      }
    });
    try {
      final missing = widget.controller.missingDependencies(widget.plugin);
      if (missing.isNotEmpty) {
        throw BackendException('请先导入数据插件 ${missing.join('、')}');
      }
      final result = await _backend.request({
        'op': 'read',
        'queries': {
          'main': {
            'projection': widget.plugin.query['projection'],
            'prefix': widget.plugin.query['datePrefix'] == true
                ? [calendarDate(_date)]
                : [],
            'window': {'kind': 'page', 'limit': 50, if (append) 'after': _next},
          },
        },
      });
      if (!mounted || generation != _generation) return;
      final page = (result['results'] as Map)['main'] as Map;
      setState(() {
        _rows.addAll(
          (page['rows'] as List)
              .map((entry) => (entry as Map)['value'])
              .map(
                (value) => value is Map<String, dynamic>
                    ? value
                    : <String, dynamic>{'value': value},
              ),
        );
        _next = page['next'] as String?;
      });
    } catch (error) {
      if (mounted && generation == _generation) setState(() => _error = error);
    } finally {
      if (mounted && generation == _generation) {
        setState(() => _loading = false);
      }
    }
  }

  Future<void> _edit([Map<String, dynamic>? row]) async {
    if (_writing) return;
    final id = row == null ? null : entityReference(row['id']);
    if (row != null && id == null) return;
    setState(() => _writing = true);
    try {
      final entity = id == null
          ? null
          : await _backend.request({'op': 'get', 'id': id});
      if (!mounted) return;
      if (entity != null &&
          (entity['heads'] != 1 || entity['deleted'] == true)) {
        throw const BackendException('当前笔记已删除或存在冲突，暂时无法编辑');
      }
      final traits = entity?['traits'] as Map<String, dynamic>? ?? {};
      final fields = id == null
          ? (widget.plugin.create?['fields'] as List?)?.cast<String>() ?? []
          : [
              if (traits['std/Titled@1'] is Map &&
                  (traits['std/Titled@1'] as Map)['title'] is String)
                'title',
              if (traits['std/HasText@1'] is Map &&
                  (traits['std/HasText@1'] as Map)['body'] is String)
                'body',
              if (traits['synap.notes/Dated@1'] is Map &&
                  (traits['synap.notes/Dated@1'] as Map)['date'] is String)
                'date',
            ];
      if (fields.isEmpty) throw const BackendException('当前实体没有可用的编辑字段');
      final saved = await showDialog<bool>(
        context: context,
        builder: (_) => EntryEditor(
          fields: fields,
          initial: {
            'title': (traits['std/Titled@1'] as Map?)?['title'] ?? '',
            'body': (traits['std/HasText@1'] as Map?)?['body'] ?? '',
            'date':
                (traits['synap.notes/Dated@1'] as Map?)?['date'] ??
                calendarDate(_date),
          },
          editing: id != null,
          onSave: (values) async {
            if (id == null) {
              await _backend.request({
                'op': 'construct',
                'schema': widget.plugin.create!['schema'],
                'args': values,
              });
            } else {
              final changes = [
                if (values.containsKey('title'))
                  {
                    'trait': 'std/Titled@1',
                    'method': 'set_title',
                    'args': {'title': values['title']},
                  },
                if (values.containsKey('body'))
                  {
                    'trait': 'std/HasText@1',
                    'method': 'set_body',
                    'args': {'body': values['body']},
                  },
                if (values.containsKey('date'))
                  {
                    'trait': 'synap.notes/Dated@1',
                    'method': 'set_date',
                    'args': {'date': values['date']},
                  },
              ];
              await _backend.request({
                'op': 'edit',
                'id': id,
                'expected_history': entity!['history'],
                'changes': changes,
              });
            }
          },
        ),
      );
      if (saved == true) widget.controller.dataChanged();
    } catch (error) {
      _showError(error);
    } finally {
      if (mounted) setState(() => _writing = false);
    }
  }

  Future<void> _toggle(
    Map<String, dynamic> row,
    Map<String, dynamic> node,
    bool done,
  ) async {
    final id = entityReference(row['id']);
    if (_writing || id == null) return;
    setState(() => _writing = true);
    try {
      final toggle = node['toggle'] as Map<String, dynamic>;
      final entity = await _backend.request({'op': 'get', 'id': id});
      final traits = entity['traits'] as Map? ?? {};
      if (entity['heads'] != 1 ||
          entity['deleted'] == true ||
          !traits.containsKey(toggle['trait'])) {
        throw const BackendException('当前实体无法执行此操作');
      }
      await _backend.request({
        'op': 'edit',
        'id': id,
        'expected_history': entity['history'],
        'changes': [
          {
            'trait': toggle['trait'],
            'method': toggle['method'],
            'args': {toggle['argument'] as String: done},
          },
        ],
      });
      widget.controller.dataChanged();
    } catch (error) {
      _showError(error);
    } finally {
      if (mounted) setState(() => _writing = false);
    }
  }

  void _showError(Object error) {
    if (mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(error.toString())));
    }
  }

  dynamic _value(dynamic value, [Map<String, dynamic>? item]) {
    if (value is! Map || value['bind'] is! String) return value;
    dynamic current = {
      'item': item,
      'state': {'selectedDate': calendarDate(_date), 'filter': _filter},
    };
    for (final part in (value['bind'] as String).split('.')) {
      if (current is! Map) return null;
      current = current[part];
    }
    return current;
  }

  String _text(dynamic value, [Map<String, dynamic>? item]) =>
      _value(value, item)?.toString() ?? '';
  bool _flexible(Map<String, dynamic> node) =>
      ['noteList', 'todoList', 'split'].contains(node['type']) ||
      (['column', 'row'].contains(node['type']) &&
          (node['children'] as List).any(
            (child) => _flexible(child as Map<String, dynamic>),
          )) ||
      (node['type'] == 'card' &&
          _flexible(node['child'] as Map<String, dynamic>));

  Widget _render(Map<String, dynamic> node, bool expanded) {
    final theme = Theme.of(context);
    final children = (node['children'] as List? ?? [])
        .cast<Map<String, dynamic>>();
    switch (node['type']) {
      case 'column':
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 12,
          children: [
            for (final child in children)
              _flexible(child)
                  ? Expanded(child: _render(child, expanded))
                  : _render(child, expanded),
          ],
        );
      case 'row':
      case 'split':
        if (node['type'] == 'split' && !expanded) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (final child in children)
                _flexible(child)
                    ? Expanded(child: _render(child, expanded))
                    : _render(child, expanded),
            ],
          );
        }
        return Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 16,
          children: [
            for (final child in children)
              Expanded(child: _render(child, expanded)),
          ],
        );
      case 'heading':
        return Text(
          _text(node['text']),
          style: node['level'] == 'large'
              ? theme.textTheme.headlineSmall
              : theme.textTheme.titleMedium,
        );
      case 'text':
        return Text(_text(node['text']));
      case 'divider':
        return const Divider();
      case 'card':
        return Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: _render(node['child'] as Map<String, dynamic>, expanded),
          ),
        );
      case 'button':
        return Align(
          alignment: AlignmentDirectional.centerStart,
          child: FilledButton(
            style: FilledButton.styleFrom(
              minimumSize: Size(0, node['size'] == 'large' ? 96 : 56),
              padding: EdgeInsets.symmetric(
                horizontal: node['size'] == 'large' ? 48 : 24,
              ),
              textStyle: node['size'] == 'large'
                  ? theme.textTheme.headlineSmall
                  : theme.textTheme.titleMedium,
            ),
            onPressed: _writing
                ? null
                : () => node['action'] == 'create' ? _edit() : _load(),
            child: Text(_text(node['text'])),
          ),
        );
      case 'chips':
        return Wrap(
          spacing: 8,
          children: [
            for (final label in (node['items'] as List).cast<String>())
              FilterChip(
                label: Text(label),
                selected: _filter == label,
                onSelected: (selected) =>
                    setState(() => _filter = selected ? label : null),
              ),
          ],
        );
      case 'calendar':
        return SizedBox(
          height: _calendarHeight,
          child: SingleChildScrollView(
            child: Align(
              alignment: Alignment.topCenter,
              child: LayoutBuilder(
                builder: (context, constraints) => SizedBox(
                  // Whole logical pixels avoid month-page scroll extent
                  // rounding errors over the supported 1900–2200 range.
                  width: math.min(420, constraints.maxWidth).floorToDouble(),
                  child: CalendarDatePicker(
                    key: ValueKey(calendarDate(_date)),
                    initialDate: _date,
                    firstDate: DateTime(1900),
                    lastDate: DateTime(2200, 12, 31),
                    onDateChanged: (date) {
                      setState(() => _date = date);
                      _load();
                    },
                  ),
                ),
              ),
            ),
          ),
        );
      case 'noteList':
      case 'todoList':
        return _list(node);
      default:
        return const SizedBox.shrink();
    }
  }

  Widget _list(Map<String, dynamic> node) {
    if (_rows.isEmpty) {
      if (_loading) return const Center(child: CircularProgressIndicator());
      return Center(
        child: Text(
          widget.plugin.query['datePrefix'] == true ? '这一天还没有笔记' : '暂无记录',
        ),
      );
    }
    return NotificationListener<ScrollNotification>(
      onNotification: _onScroll,
      child: ListView.builder(
        primary: false,
        padding: const EdgeInsets.only(bottom: 96),
        itemCount: _rows.length + 1,
        itemBuilder: (context, index) {
          if (index == _rows.length) {
            if (_loading) {
              return const Center(
                child: Padding(
                  padding: EdgeInsets.all(16),
                  child: CircularProgressIndicator(),
                ),
              );
            }
            if (_next == null) return const SizedBox.shrink();
            return TextButton(
              onPressed: () => _load(append: true),
              child: const Text('加载更多'),
            );
          }
          final row = _rows[index];
          final title = _text(node['title'], row);
          final subtitle = _text(node['subtitle'], row);
          final canOpen = entityReference(row['id']) != null;
          final done = _value(node['checked'], row) == true;
          return ListTile(
            tileColor: Colors.transparent,
            leading: node['type'] == 'todoList'
                ? Checkbox(
                    value: done,
                    onChanged: _writing || !canOpen
                        ? null
                        : (value) => _toggle(row, node, value!),
                  )
                : null,
            title: Text(
              title.isEmpty ? '未命名' : title,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
            subtitle: subtitle.isEmpty
                ? null
                : Text(subtitle, maxLines: 3, overflow: TextOverflow.ellipsis),
            onTap: canOpen && !_writing ? () => _edit(row) : null,
          );
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final missing = widget.controller.missingDependencies(widget.plugin);
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.plugin.name),
        animateColor: true,
        actions: [
          IconButton(
            tooltip: '刷新',
            icon: const Icon(Icons.refresh),
            onPressed: _loading ? null : () => _load(),
          ),
        ],
      ),
      floatingActionButton: widget.plugin.create == null || missing.isNotEmpty
          ? null
          : FloatingActionButton.extended(
              onPressed: _writing ? null : () => _edit(),
              icon: const Icon(Icons.add),
              label: const Text('新建'),
            ),
      body: SafeArea(
        top: false,
        child: Column(
          children: [
            if (_error != null)
              MaterialBanner(
                content: Text('读取失败，$_error'),
                actions: [
                  TextButton(
                    onPressed: _loading ? null : () => _load(),
                    child: const Text('重试'),
                  ),
                ],
              ),
            Expanded(
              child: LayoutBuilder(
                builder: (context, constraints) {
                  final expanded = constraints.maxWidth >= 600;
                  _calendarHeight = math.min(
                    330,
                    constraints.maxHeight * (expanded ? 1 : 0.58),
                  );
                  final root = widget.plugin.layout(expanded);
                  final content = _render(root, expanded);
                  return Padding(
                    padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
                    child: _flexible(root)
                        ? content
                        : SingleChildScrollView(child: content),
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}
