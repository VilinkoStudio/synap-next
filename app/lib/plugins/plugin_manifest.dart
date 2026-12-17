import 'dart:convert';

enum PluginKind {
  ui('UI 插件'),
  database('数据库插件');

  const PluginKind(this.label);
  final String label;
}

class PluginManifest {
  const PluginManifest({
    required this.id,
    required this.name,
    required this.version,
    required this.kind,
  });

  factory PluginManifest.parse(Map<String, dynamic> document) {
    if (document['api'] != 1) {
      throw const FormatException('插件 api 必须为 1');
    }
    final kind = switch (document['kind']) {
      'ui' => PluginKind.ui,
      'database' => PluginKind.database,
      _ => throw const FormatException('插件 kind 必须为 ui 或 database'),
    };
    for (final key in ['id', 'name', 'version']) {
      final value = document[key];
      if (value is! String || value.trim().isEmpty || value.length > 512) {
        throw FormatException('$key 需要 1–512 字符的文本');
      }
    }
    final id = document['id'] as String;
    final version = document['version'] as String;
    if (!RegExp(r'^[a-zA-Z0-9][a-zA-Z0-9._-]+$').hasMatch(id)) {
      throw const FormatException('插件 ID 格式无效');
    }
    if (!RegExp(r'^\d+\.\d+\.\d+$').hasMatch(version)) {
      throw const FormatException('版本需要使用 major.minor.patch 格式');
    }
    return PluginManifest(
      id: id,
      name: document['name'] as String,
      version: version,
      kind: kind,
    );
  }

  final String id;
  final String name;
  final String version;
  final PluginKind kind;

  Map<String, dynamic> toJson() => {
    'api': 1,
    'kind': kind.name,
    'id': id,
    'name': name,
    'version': version,
  };

  static Map<String, dynamic> decode(String source) {
    if (utf8.encode(source).length > 1024 * 1024) {
      throw const FormatException('插件文件不能超过 1 MiB');
    }
    final value = jsonDecode(
      source.startsWith('\uFEFF') ? source.substring(1) : source,
    );
    if (value is! Map<String, dynamic>) {
      throw const FormatException('.synap 插件必须是 JSON 对象');
    }
    return value;
  }
}
