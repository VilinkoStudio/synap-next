import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:synap_client/backend/http_backend.dart';
import 'package:synap_client/backend/writing_host.dart';
import 'package:synap_client/writing/writing_store.dart';

/// T13 client contract: the HTTP backend sends the shared target/limit/body
/// shapes and surfaces an error instead of an empty result.
void main() {
  test('HTTP backend keeps the shared draft, limit and capability shapes', () async {
    final seen = <String>[];
    final client = MockClient((request) async {
      seen.add('${request.method} ${request.url}');
      final body = request.body.isEmpty
          ? null
          : jsonDecode(request.body) as Map<String, dynamic>;
      switch (request.url.path) {
        case '/v1/read':
          expect(body!['draft'], 'd1');
          expect(body['queries'], isA<Map>());
          return http.Response('{"snapshot":"s1","results":{}}', 200);
        case '/v1/search':
          expect(request.url.queryParameters['q'], 'lunch');
          expect(request.url.queryParameters['limit'], '5');
          expect(request.url.queryParameters['draft'], 'd1');
          return http.Response('{"results":[{"title":"lunch"}]}', 200);
        case '/v1/entities/e1/attachments':
          expect(request.url.queryParameters['draft'], 'd1');
          expect(body, {
            'trait': 'std/Checkable@1', 'schema': 'std/check@1', 'args': {},
          });
          return http.Response('{"id":"b1"}', 201);
        case '/v1/entities/e1':
          expect(request.method, 'DELETE');
          return http.Response('{"id":"e1","deleted":true}', 200);
        case '/v1/capabilities':
          return http.Response(
            '{"operations":[{"operation":"read","targets":["main","draft"],"hosts":["http","ffi"]}]}',
            200,
          );
        default:
          return http.Response('{"error":{"code":"not_found","message":"no"}}', 404);
      }
    });
    final backend = HttpBackend(baseUrl: 'http://node.test', client: client);

    final snapshot = await backend.readIn({'q': <String, dynamic>{}}, 'd1');
    expect(snapshot['snapshot'], 's1');
    final hits = await backend.search('lunch', limit: 5, draft: 'd1');
    expect((hits.single as Map)['title'], 'lunch');
    final carrier = await backend.attachEntity(
      'e1', 'std/Checkable@1', 'std/check@1', {}, draft: 'd1',
    );
    expect(carrier, 'b1');
    await backend.deleteEntity('e1');
    final capabilities = await backend.capabilities();
    expect((capabilities['operations'] as List).single['hosts'], contains('http'));

    expect(seen, contains('POST http://node.test/v1/read'));
    await backend.close();
  });

  test('工作稿走一个入口；拒绝带着原因回来，旧节点明说不支持', () async {
    final commands = <Map<String, dynamic>>[];
    late http.Response answer;
    final client = MockClient((request) async {
      expect('${request.method} ${request.url.path}', 'POST /v1/writings');
      commands.add(jsonDecode(request.body) as Map<String, dynamic>);
      return answer;
    });
    final store = HostedWritings(
      HttpBackend(baseUrl: 'http://node.test', client: client),
      'phone',
      WritingHome.node,
    );

    answer = http.Response('{"revision":1}', 200);
    expect(await store.put('w1', 0, '一句话', {'place': 'today'}), 1);
    expect(commands.last, {
      'op': 'put', 'owner': 'phone', 'id': 'w1', 'expected': 0,
      'body': '一句话', 'target': {'place': 'today'},
    });

    answer = http.Response(
      '{"error":{"code":"writing_conflict","message":"changed",'
      '"details":{"reason":"changed","head":"h2"}}}',
      409,
    );
    await expectLater(
      store.publish('w1', 1, const ReplaceBody('e1', 'h1')),
      throwsA(
        isA<WritingRefused>()
            .having((e) => e.reason, 'reason', WritingReason.changed)
            .having((e) => e.head, 'head', 'h2'),
      ),
    );
    expect(commands.last['write'], {'kind': 'edit', 'entity': 'e1', 'base': 'h1'});

    answer = http.Response('{}', 200);
    await store.discard('w1', 1);
    expect(commands.last, {
      'op': 'discard', 'owner': 'phone', 'id': 'w1', 'expected': 1,
    });

    answer = http.Response('', 404);
    await expectLater(store.list(), throwsUnsupportedError);
  });

  test('a missing draft is thrown, never an empty result', () async {
    final client = MockClient(
      (request) async => http.Response(
        '{"error":{"code":"draft_missing","message":"draft `x` does not exist","retryable":false,"committed":false}}',
        404,
      ),
    );
    final backend = HttpBackend(baseUrl: 'http://node.test', client: client);
    await expectLater(
      backend.search('lunch', draft: 'x'),
      throwsA(isA<StateError>()),
    );
    await expectLater(
      backend.readIn({'q': <String, dynamic>{}}, 'x'),
      throwsA(isA<StateError>()),
    );
    await backend.close();
  });
}
