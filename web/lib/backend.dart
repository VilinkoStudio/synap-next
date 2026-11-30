import 'dart:convert';

import 'package:http/http.dart' as http;

/// `SynapBackend` 的远端实现：与 002 窄腰一一对应，只做翻译，不扩展语义。
///
/// 对应 `crates/synap-http/src/api.rs` 的路由表。`watch` 的 WebSocket
/// 还没实现，调用方用轮询（见 `main.dart`）代替，接口留好以后直接换。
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

  void _check(http.Response res) {
    if (res.statusCode < 200 || res.statusCode >= 300) {
      throw StateError('${res.request?.url} -> ${res.statusCode} ${res.body}');
    }
  }

  void close() => _client.close();
}
