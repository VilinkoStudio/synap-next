import 'plugin_manifest.dart';

class UiPlugin {
  UiPlugin._(this.document, this.source);

  factory UiPlugin.parse(String source) {
    final value = PluginManifest.decode(source);
    final manifest = PluginManifest.parse(value);
    if (manifest.kind != PluginKind.ui) {
      throw const FormatException('需要 kind 为 ui、api 为 1 的插件');
    }
    _string(value['icon'], 'icon');
    for (final key in ['bounds', 'dependencies']) {
      if (value[key] is! List ||
          (value[key] as List).any((item) => item is! String || item.isEmpty)) {
        throw FormatException('$key 必须是字符串列表');
      }
    }
    for (final bound in (value['bounds'] as List).cast<String>()) {
      if (!bound.contains('/') || !RegExp(r'@[1-9]\d*$').hasMatch(bound)) {
        throw const FormatException('Trait bound 必须包含命名空间与 @major');
      }
    }
    final query = _object(value['query'], 'query');
    _string(query['projection'], 'query.projection');
    if (query.containsKey('datePrefix') && query['datePrefix'] is! bool) {
      throw const FormatException('datePrefix 必须是布尔值');
    }
    if (value['create'] != null) {
      final create = _object(value['create'], 'create');
      _string(create['schema'], 'create.schema');
      if (create['fields'] is! List ||
          (create['fields'] as List).isEmpty ||
          (create['fields'] as List).any(
            (field) => !['title', 'body', 'date'].contains(field),
          ) ||
          (create['fields'] as List).toSet().length !=
              (create['fields'] as List).length) {
        throw const FormatException('create.fields 支持不重复的 title、body、date');
      }
    }
    final layouts = _object(value['layouts'], 'layouts');
    var count = 0;
    void validateNode(dynamic raw, int depth) {
      final node = _object(raw, 'UI 节点');
      if (++count > 256 || depth > 16) {
        throw const FormatException('布局超过 256 个节点或 16 层深度');
      }
      final type = node['type'];
      const properties = <String, Set<String>>{
        'column': {'children'},
        'row': {'children'},
        'split': {'children'},
        'heading': {'text', 'level'},
        'text': {'text'},
        'button': {'text', 'size', 'action'},
        'divider': {},
        'noteList': {'title', 'subtitle'},
        'todoList': {'title', 'subtitle', 'checked', 'toggle'},
        'calendar': {},
        'card': {'child'},
        'chips': {'items'},
      };
      if (!properties.containsKey(type)) throw FormatException('不支持的组件 $type');
      for (final key in node.keys) {
        if (key != 'type' && !properties[type]!.contains(key)) {
          throw FormatException('$type 不支持属性 $key');
        }
      }
      for (final key in ['title', 'subtitle', 'checked', 'text']) {
        if (!node.containsKey(key)) continue;
        final content = node[key];
        if (content is Map<String, dynamic> &&
            content.length == 1 &&
            content['bind'] is String &&
            RegExp(r'^(item|state)(\.[a-zA-Z0-9_]+)+$')
                .hasMatch(content['bind'] as String)) {
          continue;
        }
        if (content is! String && content is! bool) {
          throw FormatException('$key 需要文本、布尔值或 bind');
        }
      }
      if (['column', 'row', 'split'].contains(type)) {
        if (node['children'] is! List) {
          throw const FormatException('容器需要 children 列表');
        }
        if (type == 'split' && (node['children'] as List).length != 2) {
          throw const FormatException('split 必须有两个子组件');
        }
        for (final child in node['children'] as List) {
          validateNode(child, depth + 1);
        }
      }
      if (type == 'card') validateNode(node['child'], depth + 1);
      if (type == 'todoList') {
        final toggle = _object(node['toggle'], 'toggle');
        for (final key in ['trait', 'method', 'argument']) {
          _string(toggle[key], 'toggle.$key');
        }
      }
      if (type == 'button' && !['create', 'refresh'].contains(node['action'])) {
        throw const FormatException('button.action 支持 create、refresh');
      }
      if (type == 'heading' &&
          node['level'] != null &&
          !['large', 'small'].contains(node['level'])) {
        throw const FormatException('heading.level 支持 large、small');
      }
      if (type == 'button' &&
          node['size'] != null &&
          !['large', 'medium'].contains(node['size'])) {
        throw const FormatException('button.size 支持 large、medium');
      }
      if (type == 'chips' &&
          (node['items'] is! List ||
              (node['items'] as List).any((item) => item is! String))) {
        throw const FormatException('chips.items 需要文本列表');
      }
    }

    validateNode(layouts['compact'], 1);
    validateNode(layouts['expanded'], 1);
    return UiPlugin._(value, source);
  }

  final Map<String, dynamic> document;
  final String source;
  String get id => document['id'] as String;
  String get name => document['name'] as String;
  String get version => document['version'] as String;
  String get icon => document['icon'] as String;
  List<String> get bounds => (document['bounds'] as List).cast<String>();
  List<String> get dependencies =>
      (document['dependencies'] as List).cast<String>();
  Map<String, dynamic> get query => document['query'] as Map<String, dynamic>;
  Map<String, dynamic>? get create =>
      document['create'] as Map<String, dynamic>?;
  Map<String, dynamic> layout(bool expanded) =>
      (document['layouts'] as Map<String, dynamic>)[expanded
              ? 'expanded'
              : 'compact']
          as Map<String, dynamic>;

  static Map<String, dynamic> _object(dynamic value, String name) {
    if (value is! Map<String, dynamic>) throw FormatException('$name 必须是对象');
    return value;
  }

  static void _string(dynamic value, String name) {
    if (value is! String || value.trim().isEmpty || value.length > 512) {
      throw FormatException('$name 需要 1–512 字符的文本');
    }
  }
}

String calendarDate(DateTime date) =>
    '${date.year.toString().padLeft(4, '0')}-${date.month.toString().padLeft(2, '0')}-${date.day.toString().padLeft(2, '0')}';

String? entityReference(dynamic value) =>
    value is Map && value.length == 1 && value[r'$ref'] is String
    ? value[r'$ref'] as String
    : null;
