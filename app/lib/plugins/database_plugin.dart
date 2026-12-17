import 'dart:convert';

import 'plugin_manifest.dart';

class DatabasePlugin {
  const DatabasePlugin({required this.manifest, required this.luaSource});

  factory DatabasePlugin.parse(String source) {
    final document = PluginManifest.decode(source);
    final manifest = PluginManifest.parse(document);
    if (manifest.kind != PluginKind.database) {
      throw const FormatException('数据库插件 kind 必须为 database');
    }
    final luaSource = document['source'];
    if (luaSource is! String || luaSource.trim().isEmpty) {
      throw const FormatException('数据库插件 source 必须包含 Lua 源码');
    }
    return DatabasePlugin(manifest: manifest, luaSource: luaSource);
  }

  final PluginManifest manifest;
  final String luaSource;
  String get id => manifest.id;
  String get name => manifest.name;
  String get version => manifest.version;
  String get source =>
      const JsonEncoder.withIndent('  ')
          .convert({...manifest.toJson(), 'source': luaSource});
}
