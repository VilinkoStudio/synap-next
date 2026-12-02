import 'dart:convert';

import 'package:http/http.dart' as http;

/// `SynapBackend` 的远端实现：与 002 窄腰一一对应，只做翻译，不扩展语义。
///
/// 对应 `crates/synap-http/src/api.rs` 的路由表。读取原语是 `read`（HTTP，
/// 一次性整组快照）与 `watchUrl`（`WS /v1/watch`，首帧与后续帧同形）。
class SynapBackend {
  SynapBackend({required this.baseUrl, http.Client? client})
      : _client = client ?? http.Client();

  /// 例如 `http://127.0.0.1:8790`，末尾斜杠自动去掉。
  final String baseUrl;
  final http.Client _client;

  String get _base =>
      baseUrl.endsWith('/') ? baseUrl.substring(0, baseUrl.length - 1) : baseUrl;

  Future<Map<String, dynamic>> health() async {
    final res = await _client.get(Uri.parse('$_base/healthz'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  Future<Map<String, dynamic>> status() async {
    final res = await _client.get(Uri.parse('$_base/v1/status'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  /// `key` 是排序键前缀的 JSON 标量数组，例如 `["fact"]`，与 CLI 的 `--key` 同形。
  Future<List<dynamic>> rows(String projection,
      {List<dynamic>? key, int limit = 50}) async {
    final query = <String, String>{
      'projection': projection,
      'limit': '$limit',
      if (key != null) 'key': jsonEncode(key),
    };
    final uri = Uri.parse('$_base/v1/rows').replace(queryParameters: query);
    final res = await _client.get(uri);
    _check(res);
    final body = jsonDecode(res.body) as Map<String, dynamic>;
    return (body['rows'] as List).toList();
  }
  /// 一次性整组快照读：`{"queries": {...}}` → `{"snapshot":…, "results":…}`。
  /// 与 `WS /v1/watch` 的首帧/后续帧是同一形状，翻译层不另搞一套语义。
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    final res = await _client.post(
      Uri.parse('$_base/v1/read'),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'queries': queries}),
    );
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  Future<Map<String, dynamic>> getEntity(String id) async {
    final res =
        await _client.get(Uri.parse('$_base/v1/entities/${Uri.encodeComponent(id)}'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  Future<void> callEntity(
      String id, String trait, String method, Map<String, dynamic> args) async {
    final res = await _client.post(
      Uri.parse('$_base/v1/entities/${Uri.encodeComponent(id)}/calls'),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'trait': trait, 'method': method, 'args': args}),
    );
    _check(res);
  }

  Future<String> createEntity(String schema, Map<String, dynamic> args) async {
    final res = await _client.post(
      Uri.parse('$_base/v1/entities'),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'schema': schema, 'args': args}),
    );
    _check(res);
    final body = jsonDecode(res.body);
    if (body is Map && body['id'] is String) return body['id'] as String;
    return body.toString();
  }

  Future<Map<String, dynamic>> describe() async {
    final res = await _client.get(Uri.parse('$_base/v1/describe'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  /// 元数据目录：插件、Schema、Trait、投影的一行清单（对应 007 §1.5）。
  Future<Map<String, dynamic>> catalog() async {
    final res = await _client.get(Uri.parse('$_base/v1/catalog'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  Future<Map<String, dynamic>> schemaInfo(String id) =>
      _detail('schemas', id);

  Future<Map<String, dynamic>> traitInfo(String id) => _detail('traits', id);

  Future<Map<String, dynamic>> projectionInfo(String id) =>
      _detail('projections', id);

  Future<Map<String, dynamic>> _detail(String kind, String id) async {
    final uri = Uri.parse('$_base/v1/$kind')
        .replace(queryParameters: {'id': id});
    final res = await _client.get(uri);
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  /// `WS /v1/watch` 的地址；http(s) 自动换成 ws(s)。
  String get watchUrl {
    if (_base.startsWith('https://')) {
      return 'wss://${_base.substring('https://'.length)}/v1/watch';
    }
    if (_base.startsWith('http://')) {
      return 'ws://${_base.substring('http://'.length)}/v1/watch';
    }
    return '$_base/v1/watch';
  }

  void _check(http.Response res) {
    if (res.statusCode < 200 || res.statusCode >= 300) {
      throw StateError('${res.request?.url} -> ${res.statusCode} ${res.body}');
    }
  }

  void close() => _client.close();
}
