import 'dart:async';
import 'dart:convert';

import 'package:http/http.dart' as http;
import 'package:web_socket_channel/web_socket_channel.dart';

import 'synap_backend.dart';
import 'writing_host.dart';

/// `SynapBackend` 的远端实现：与 002 窄腰一一对应，只做翻译，不扩展语义。
///
/// 对应 `crates/synap-http/src/api.rs` 的路由表。读取原语是 `read`（HTTP，
/// 一次性整组快照）与 `watch`（`WS /v1/watch`，首帧与后续帧同形）。
/// Web 端（kIsWeb）与手机连节点模式（007 §一 RemoteBackend）都走这里。
class HttpBackend extends SynapBackend with DraftWrites
    implements PluginManagement, AttachmentWriter, WritingHost {
  HttpBackend({required this.baseUrl, http.Client? client})
      : _client = client ?? http.Client();

  /// 例如 `http://127.0.0.1:8790`，末尾斜杠自动去掉。
  final String baseUrl;
  final http.Client _client;

  /// 每条 `watch` 独立开一条 WebSocket；`close()` 必须把它们全关掉，
  /// 否则会话销毁后服务端仍留着订阅（连接泄漏）。
  final Set<WebSocketChannel> _sockets = <WebSocketChannel>{};
  bool _closed = false;

  String get _base =>
      baseUrl.endsWith('/') ? baseUrl.substring(0, baseUrl.length - 1) : baseUrl;

  @override
  Future<Map<String, dynamic>> status() async {
    final res = await _client.get(Uri.parse('$_base/v1/status')).timeout(const Duration(seconds: 15));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> writing(Map<String, dynamic> command) async {
    final res = await _client
        .post(
          Uri.parse('$_base/v1/writings'),
          headers: {'content-type': 'application/json'},
          body: jsonEncode(command),
        )
        .timeout(const Duration(seconds: 15));
    if (res.statusCode == 409) {
      if (WritingRefused.parse(utf8.decode(res.bodyBytes)) case final refused?) {
        throw refused;
      }
    }
    // 旧节点没有这条路由，网关也不会替它编出错误信封。
    if (res.statusCode == 404 && !res.body.contains('"code"')) {
      throw UnsupportedError('这个节点还不能存草稿');
    }
    _check(res);
    return jsonDecode(utf8.decode(res.bodyBytes)) as Map<String, dynamic>;
  }

  /// 一次性整组快照读：`{"queries": {...}}` → `{"snapshot":…, "results":…}`。
  /// 与 `WS /v1/watch` 的首帧/后续帧是同一形状，翻译层不另搞一套语义。
  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) =>
      _readGroup(queries, null);

  @override
  Future<Map<String, dynamic>> readIn(
    Map<String, dynamic> queries,
    String draft,
  ) => _readGroup(queries, draft);

  Future<Map<String, dynamic>> _readGroup(
    Map<String, dynamic> queries,
    String? draft,
  ) async {
    final res = await _client.post(
      Uri.parse('$_base/v1/read'),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({
        'queries': queries,
        'draft': ?draft,
      }),
    );
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  /// 单订阅流：连上即订阅，首帧整窗快照，后续帧同形。
  /// 取消订阅时发 `unsubscribe` 并关 socket，即释放 GC Root。
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    if (_closed) {
      return Stream<WatchFrame>.error(StateError('连接已关闭，请重新连接'));
    }
    return Stream.multi((frames) {
      final ch = WebSocketChannel.connect(Uri.parse(watchUrl));
      _sockets.add(ch);
      const subId = 's1';
      var cancelled = false;
      var finished = false;
      void finish() {
        if (finished) return;
        finished = true;
        _sockets.remove(ch);
        frames.close();
      }

      final subscription = ch.stream.listen((event) {
        try {
          final frame = jsonDecode(event.toString());
          if (frame is Map) frames.add(frame.cast<String, dynamic>());
        } on FormatException {
          // Ignore malformed transport frames.
        }
      }, onError: (Object error, StackTrace stack) {
        // 传输错误是终止性的：结束这条订阅，重连由消费层发起。
        frames.addError(error, stack);
        finish();
        unawaited(ch.sink.close().catchError((Object _) {}));
      }, onDone: finish);
      var subscribed = false;
      ch.ready.then((_) {
        if (cancelled || finished) return;
        ch.sink.add(jsonEncode({'type': 'subscribe', 'id': subId, 'queries': queries}));
        subscribed = true;
      }, onError: (Object error) {
        // Connection errors also arrive on ch.stream and end the subscription.
      });
      frames.onCancel = () async {
        cancelled = true;
        try {
          if (subscribed && !finished) {
            ch.sink.add(jsonEncode({'type': 'unsubscribe', 'id': subId}));
          }
        } catch (_) {
          // The socket may already be gone; cancelling is best-effort.
        } finally {
          _sockets.remove(ch);
          finished = true;
          try {
            await ch.sink.close();
          } catch (_) {}
          await subscription.cancel();
        }
      };
    });
  }

  @override
  Future<Map<String, dynamic>> getEntity(String id) async {
    final res = await _client
        .get(Uri.parse('$_base/v1/entities/${Uri.encodeComponent(id)}'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  @override
  Future<void> callEntity(
      String id, String trait, String method, Map<String, dynamic> args, {String? draft}) async {
    final res = await _client.post(
      Uri.parse('$_base/v1/entities/${Uri.encodeComponent(id)}/calls').replace(queryParameters: draft == null ? null : {'draft': draft}),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'trait': trait, 'method': method, 'args': args}),
    );
    _check(res);
  }

  @override
  Future<List<dynamic>> search(String query, {int? limit, String? draft}) async {
    final uri = Uri.parse('$_base/v1/search').replace(queryParameters: {
      'q': query,
      if (limit != null) 'limit': '$limit',
      'draft': ?draft,
    });
    final res = await _client.get(uri);
    _check(res);
    final body = jsonDecode(res.body);
    if (body is Map && body['results'] is List) {
      return body['results'] as List;
    }
    throw StateError('server returned no results array: ${res.body}');
  }

  @override
  Future<void> deleteEntity(String id, {String? draft}) async {
    final uri = Uri.parse('$_base/v1/entities/${Uri.encodeComponent(id)}')
        .replace(queryParameters: draft == null ? null : {'draft': draft});
    final res = await _client.delete(uri);
    _check(res);
  }

  @override
  Future<Map<String, dynamic>> capabilities() async {
    final res = await _client.get(Uri.parse('$_base/v1/capabilities'));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  @override
  Future<String> attachEntity(
    String sourceId,
    String trait,
    String schema,
    Map<String, dynamic> args, {
    String? draft,
  }) async {
    final uri = Uri.parse('$_base/v1/entities/${Uri.encodeComponent(sourceId)}/attachments')
        .replace(queryParameters: draft == null ? null : {'draft': draft});
    final response = await _client.post(
      uri,
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'trait': trait, 'schema': schema, 'args': args}),
    );
    _check(response);
    final body = jsonDecode(response.body);
    if (body case {'id': String id}) return id;
    throw StateError('节点未返回新建项的标识');
  }

  @override
  Future<String> createEntity(String schema, Map<String, dynamic> args, {String? draft}) async {
    final res = await _client.post(
      Uri.parse('$_base/v1/entities').replace(queryParameters: draft == null ? null : {'draft': draft}),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'schema': schema, 'args': args}),
    );
    _check(res);
    final body = jsonDecode(res.body);
    if (body is Map && body['id'] is String) return body['id'] as String;
    return body.toString();
  }

  /// 元数据目录：插件、Schema、Trait、投影的一行清单（对应 007 §一.5）。
  @override
  Future<Map<String, dynamic>> captureDraft(String action, [String? id]) async {
    final uri = Uri.parse('$_base/v1/drafts');
    final resource = Uri.parse('$uri/${Uri.encodeComponent(id ?? '')}');
    final response = switch (action) {
      'open' => await _client.post(uri),
      'changeset' => await _client.get(
        Uri.parse('$resource?limit=20'),
      ),
      'discard' => await _client.delete(resource),
      // Publishing needs the root from the review, not just the draft id.
      'apply' => throw ArgumentError.value(action, 'action', 'use applyReviewedDraft'),
      _ => throw ArgumentError.value(action),
    };
    _check(response);
    return jsonDecode(response.body) as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> catalog() async {
    final res = await _client.get(Uri.parse('$_base/v1/catalog')).timeout(const Duration(seconds: 15));
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> componentInfo(String id) => _detail('components', id);

  @override
  Future<String> pluginSource(String plugin) async =>
      (await _detail('plugins', plugin))['source'] as String;

  @override
  Future<Map<String, dynamic>> stagePlugin(String draft, String source) async {
    final uri = Uri.parse('$_base/v1/plugins').replace(queryParameters: {'draft': draft});
    final response = await _client.post(uri,
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'source': source, 'install': true}),
    );
    _check(response);
    return jsonDecode(response.body) as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> stageRemoveView(String draft, String view) async {
    final uri = Uri.parse('$_base/v1/drafts/${Uri.encodeComponent(draft)}/views')
        .replace(queryParameters: {'id': view});
    final response = await _client.delete(uri);
    _check(response);
    return jsonDecode(response.body) as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> applyReviewedDraft(String draft, String root) async {
    final uri = Uri.parse('$_base/v1/drafts/${Uri.encodeComponent(draft)}/apply');
    final response = await _client.post(
      uri,
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'expected_root': root, 'rebase': false}),
    );
    _check(response);
    return jsonDecode(response.body) as Map<String, dynamic>;
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) => _detail('schemas', id);

  @override
  Future<Map<String, dynamic>> traitInfo(String id) => _detail('traits', id);

  @override
  Future<Map<String, dynamic>> projectionInfo(String id) =>
      _detail('projections', id);

  /// `GET /v1/views?id=<id>[&draft=<id>]`（012 §五.3）。
  @override
  Future<Map<String, dynamic>> viewInfo(String id, {String? draft}) async {
    final uri = Uri.parse('$_base/v1/views').replace(queryParameters: {
      'id': id,
      if (draft != null && draft.isNotEmpty) 'draft': draft,
    });
    final res = await _client.get(uri);
    _check(res);
    return jsonDecode(res.body) as Map<String, dynamic>;
  }

  Future<Map<String, dynamic>> _detail(String kind, String id) async {
    final uri =
        Uri.parse('$_base/v1/$kind').replace(queryParameters: {'id': id});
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

  /// 关掉全部独立连接（HTTP 客户端 + 所有 watch WebSocket），可重复调用。
  /// 关后新 `watch` 直接报错，不会悄悄建一条没人回收的连接。
  @override
  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    final sockets = _sockets.toList(growable: false);
    _sockets.clear();
    for (final ch in sockets) {
      try {
        await ch.sink.close();
      } catch (_) {}
    }
    _client.close();
  }
}
