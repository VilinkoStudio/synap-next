import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_bridge_io.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/http_backend.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/store/range_store.dart';

/// 等条件成立，而不是等固定次数：传输/引擎的时序不应决定测试结果。
Future<void> _until(bool Function() ready, {String? reason}) async {
  for (var attempt = 0; attempt < 600; attempt++) {
    if (ready()) return;
    await Future<void>.delayed(const Duration(milliseconds: 10));
  }
  fail(reason ?? '等待超时');
}

Future<void> _expectErrorStream(Stream<Object?> stream) async {
  await expectLater(stream, emitsError(isA<StateError>()));
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async {
    await initBundledBackend();
  });

  test('HTTP watch: 首帧、取消、close 关掉全部独立连接', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final messages = <String>[];
    final sockets = <WebSocket>[];
    final socketDone = <Future<void>>[];
    server.listen((request) async {
      final socket = await WebSocketTransformer.upgrade(request);
      sockets.add(socket);
      socketDone.add(socket.done);
      socket.listen((raw) {
        final msg = jsonDecode(raw as String) as Map<String, dynamic>;
        messages.add('${msg['type']}:${msg['id']}');
        if (msg['type'] == 'subscribe') {
          socket.add(
            jsonEncode({
              'type': 'snapshot',
              'id': msg['id'],
              'snapshot': 's1',
              'results': <String, dynamic>{},
            }),
          );
        }
      });
    });

    final backend = HttpBackend(baseUrl: 'http://127.0.0.1:${server.port}');
    final first = <WatchFrame>[];
    final firstSub = backend
        .watch({'a': <String, dynamic>{}})
        .listen(first.add);
    await _until(() => first.isNotEmpty, reason: '首帧没有到达');
    expect(first.single['type'], 'snapshot');
    expect(first.single['snapshot'], 's1');

    final second = <WatchFrame>[];
    final secondDone = Completer<void>();
    final secondSub = backend
        .watch({'b': <String, dynamic>{}})
        .listen(second.add, onDone: secondDone.complete);
    await _until(() => second.isNotEmpty, reason: '第二条订阅没有首帧');
    expect(sockets.length, 2, reason: '每条 watch 一条独立连接');

    await firstSub.cancel();
    await firstSub.cancel(); // 重复取消是空操作
    await _until(
      () => messages.contains('unsubscribe:s1'),
      reason: '取消没有向服务端发 unsubscribe',
    );

    await backend.close();
    await secondDone.future.timeout(const Duration(seconds: 10));
    // close() 不等调用方逐个取消：所有 watch 连接都必须在关会话时断开。
    await Future.wait(
      socketDone.map((done) => done.timeout(const Duration(seconds: 10))),
    );
    await _expectErrorStream(backend.watch({'c': <String, dynamic>{}}));
    await secondSub.cancel();
    await server.close(force: true);
  });

  test('FFI watch: 相关写入推送、重复取消、close 结束订阅', () async {
    final dir = await Directory.systemTemp.createTemp('synap-t17-ffi-');
    final backend = FfiBackend(dataDir: dir.path);
    final query = {
      'svc': {
        'projection': 'synap.settings/model_services',
        'direction': 'forward',
        'window': {'kind': 'page', 'limit': 10},
      },
    };
    final frames = <WatchFrame>[];
    final sub = backend.watch(query).listen(frames.add);
    await _until(() => frames.isNotEmpty, reason: '本地 watch 没有首帧');
    expect(frames.first['type'], 'snapshot');

    // 相关写入 → 同一订阅推送新整窗。
    await backend.createEntity('synap.settings/model_service@1', {
      'base_url': 'https://example.test',
      'model': 'test-model',
      'api_key': 'test-key',
    });
    await _until(() => frames.length > 1, reason: '相关写入没有推送');
    expect(frames.last['type'], 'snapshot');

    final before = frames.length;
    await sub.cancel();
    await sub.cancel();
    await Future<void>.delayed(const Duration(milliseconds: 200));
    expect(frames.length, before, reason: '取消后不应再有事件');

    final rest = <WatchFrame>[];
    final ended = Completer<void>();
    final restSub = backend
        .watch(query)
        .listen(rest.add, onDone: ended.complete);
    await _until(() => rest.isNotEmpty);
    await backend.close();
    await ended.future.timeout(const Duration(seconds: 10));
    await _expectErrorStream(backend.watch(query));
    await restSub.cancel();
    await dir.delete(recursive: true);
  });

  test('草稿本地写入发 local 帧，不冒充远端 snapshot', () async {
    final dir = await Directory.systemTemp.createTemp('synap-t17-draft-');
    final backend = FfiBackend(dataDir: dir.path);
    await backend.status();
    final draftId = (await backend.captureDraft('open'))['id'] as String;
    final draft = await aiDraftBackend(draftId);
    final frames = <WatchFrame>[];
    final sub = draft
        .watch({
          'svc': {
            'projection': 'synap.settings/model_services',
            'direction': 'forward',
            'window': {'kind': 'page', 'limit': 10},
          },
        })
        .listen(frames.add);
    await _until(() => frames.isNotEmpty, reason: '草稿读没有首帧');
    expect(frames.first['type'], 'local');
    expect(
      frames.first.containsKey('snapshot'),
      isFalse,
      reason: '本地通知不得伪装成远端根快照',
    );

    await draft.createEntity('synap.settings/model_service@1', {
      'base_url': 'https://example.test',
      'model': 'draft-model',
      'api_key': 'draft-key',
    });
    await _until(() => frames.length > 1, reason: '草稿写入没有本地通知');
    expect(frames.last['type'], 'local');
    expect((frames.last['results'] as Map).containsKey('svc'), isTrue);

    await sub.cancel();
    await draft.close();
    await backend.captureDraft('discard', draftId);
    await backend.close();
    await dir.delete(recursive: true);
  });

  group('RangeStore 订阅契约', () {
    test('终止错误保留旧画面并停止该订阅，可重试错误不断流', () async {
      final backend = _RangeBackend(rows: 10);
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        prefix: const <Object?>['e1'],
        pageSize: 10,
        trimTo: 4,
      )..start();
      await _until(() => store.rows.length == 10);
      expect(backend.watches.length, 1);

      backend.emitError('internal', retryable: true, message: 'transient');
      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(store.error, isNull, reason: '可重试错误不应把窗口标成失败');
      expect(store.rows.length, 10);

      backend.push();
      await _until(() => store.rows.length == 10 && store.error == null);

      backend.emitError(
        'unknown_projection',
        retryable: false,
        message: 'gone',
      );
      await _until(() => store.error == 'gone');
      expect(store.rows.length, 10, reason: '终止错误不清空已加载画面');
      expect(backend.watches.length, 1, reason: '终止错误不自动重订阅');
      store.dispose();
    });

    test('query_too_large 缩窗保留前缀，缩不动时不再无限重试', () async {
      final backend = _RangeBackend(rows: 10)..failSpanOver = 2;
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        prefix: const <Object?>['e1'],
        pageSize: 5,
        trimTo: 4,
      )..start();
      await _until(() => store.rows.length == 5);
      // 翻页预读把 page 窗口换成固定 span：后台增长把区间撑爆。
      await store.loadMore();
      await _until(() => store.error != null, reason: '没有报告窗口过大');
      await Future<void>.delayed(const Duration(milliseconds: 150));
      expect(backend.watches.length, 3, reason: '只缩一次窗口，不能无限重订阅');
      expect(store.rows.length, 4, reason: '保留收窄后的可见行');
      expect(store.error, contains('too_large'));
      expect(
        backend.queries.every((q) => q['prefix'] == const <Object?>['e1']),
        isTrue,
        reason: '重订阅不能丢掉 key_prefix',
      );
      store.dispose();
    });

    testWidgets('跨日后丢弃旧窗口并重新订阅，翻页与重连都沿用本日边界', (tester) async {
      final backend = _RangeBackend(rows: 10);
      var day = 0;
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        pageSize: 5,
        range: (now) {
          final start = day++ * 10;
          return (
            start: start,
            end: start + 10,
            expires: now.add(const Duration(seconds: 1)),
          );
        },
      )..start();
      try {
        await tester.pump();
        await store.loadMore();
        await tester.pump();
        store.reconnect();
        await tester.pump();
        expect(backend.queries.last['window']['kind'], 'span');
        expect(
          backend.queries.map((q) => q['range']),
          everyElement({'start': 0, 'end': 10}),
        );
        await tester.pump(const Duration(seconds: 1));
        expect(backend.queries.last['range'], {'start': 10, 'end': 20});
        expect(backend.queries.last['window']['kind'], 'page');
        expect(
          backend.watches.where((w) => !w.closed).single.query,
          backend.queries.last,
        );
      } finally {
        store.dispose();
      }
    });

    test('local 帧按窗口结果刷新，不标记断线', () async {
      final backend = _RangeBackend(rows: 3)..local = true;
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        prefix: const <Object?>['e1'],
        pageSize: 10,
      )..start();
      await _until(() => store.rows.length == 3);
      expect(store.disconnected, isFalse);
      backend.localRows = 5;
      backend.push();
      await _until(() => store.rows.length == 5);
      expect(store.disconnected, isFalse);
      store.dispose();
    });

    test('翻到底再翻回头，始终只有一条订阅和有限的行', () async {
      final backend = _RangeBackend(rows: 900);
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        prefix: const <Object?>['e1'],
      )..start();
      int live() => backend.watches.where((watch) => !watch.closed).length;
      Future<void> settled() async {
        await _until(
          () => !store.loadingMore && store.rows.length <= store.maxRows,
          reason: '翻页后窗口没有收回上限以内',
        );
        expect(live(), 1);
      }

      await _until(() => store.rows.isNotEmpty);
      while (store.hasMore) {
        await store.loadMore();
        await settled();
      }
      expect(store.rows.last.key, 'e1-899');
      while (store.canLoadBefore) {
        await store.loadBefore();
        await settled();
      }
      expect(store.rows.first.key, 'e1-000');

      store.dispose();
      expect(live(), 0, reason: '离开页面后不留订阅');
    });

    test('翻页预读的迟到结果绑定会话代次', () async {
      final backend = _RangeBackend(rows: 10);
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        prefix: const <Object?>['e1'],
        pageSize: 5,
      )..start();
      await _until(() => store.rows.length == 5);
      final gate = Completer<void>();
      backend.readGate = gate.future;
      final late = store.loadMore();
      store.switchProjection('other');
      await _until(
        () => backend.queries.any((q) => q['projection'] == 'other'),
      );
      gate.complete();
      await late;
      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(store.projection, 'other');
      expect(store.rows.length, 5, reason: '旧投影的迟到页不能落进新会话');
      expect(store.rows.every((row) => row.value['bucket'] == 'e1'), isTrue);
      store.dispose();
    });

    test('断线后 reconnect 带同一前缀重订阅并用首帧替换', () async {
      final backend = _RangeBackend(rows: 10);
      final store = RangeStore(
        backend: backend,
        projection: 'p',
        prefix: const <Object?>['e1'],
        pageSize: 5,
      )..start();
      await _until(() => store.rows.length == 5);
      backend.closeWatch();
      await _until(() => store.disconnected);
      backend.localRows = 7;
      store.reconnect();
      await _until(() => store.rows.length == 5);
      await _until(() => backend.queries.length >= 2);
      expect(backend.queries.last['prefix'], const <Object?>['e1']);
      expect(store.disconnected, isFalse);
      store.dispose();
    });
  });
}

class _RangeWatch {
  _RangeWatch(this.controller, this.query);
  final StreamController<WatchFrame> controller;
  final Map<String, dynamic> query;
  bool closed = false;
}

/// 内存投影：按 `prefix` 过滤，`page`/`span` 与真实库同形。首帧可以是
/// snapshot、local 或错误帧，用来检验消费层对三种结果的处理。
class _RangeBackend implements SynapBackend {
  _RangeBackend({required this._rows});

  final int _rows;
  int? failSpanOver;
  bool local = false;
  int? localRows;
  Future<void>? readGate;

  final List<Map<String, dynamic>> queries = [];
  final List<_RangeWatch> watches = [];

  List<Map<String, dynamic>> _dataset() {
    final count = localRows ?? _rows;
    return [
      for (var i = 0; i < count; i++)
        {
          'key': 'e1-${i.toString().padLeft(3, '0')}',
          'value': {'bucket': 'e1', 'n': i},
        },
    ];
  }

  Map<String, dynamic> _result(Map<String, dynamic> query) {
    final prefix = query['prefix'] as List?;
    final window = (query['window'] as Map).cast<String, dynamic>();
    var rows = _dataset();
    if (prefix != null && prefix.isNotEmpty) {
      rows = [
        for (final row in rows)
          if ((row['value'] as Map)['bucket'] == prefix.first) row,
      ];
    }
    String? next;
    if (window['kind'] == 'page') {
      final limit = window['limit'] as int;
      if (query['direction'] == 'backward') rows = rows.reversed.toList();
      if (window['after'] case final String after) {
        rows = rows.sublist(rows.indexWhere((row) => row['key'] == after) + 1);
      }
      final more = rows.length > limit;
      rows = rows.take(limit).toList();
      next = more ? rows.last['key'] as String : null;
    } else {
      final lower = window['lower'] as String?;
      final upper = window['upper'] as String?;
      final lo = lower == null
          ? 0
          : rows.indexWhere((row) => row['key'] == lower);
      final hi = upper == null
          ? rows.length - 1
          : rows.indexWhere((row) => row['key'] == upper);
      if (lo >= 0 && hi >= lo) rows = rows.sublist(lo, hi + 1);
    }
    return <String, dynamic>{'rows': rows, 'next': next};
  }

  WatchFrame _frame(Map<String, dynamic> query, {String? type}) {
    final rows = _result(query);
    final kind = (query['window'] as Map)['kind'] as String;
    final over =
        failSpanOver != null &&
        kind == 'span' &&
        (rows['rows'] as List).length > failSpanOver!;
    if (over) {
      return {
        'type': 'error',
        'id': 'main',
        'error': {
          'code': 'query_too_large',
          'message': 'too_large',
          'retryable': false,
          'committed': false,
        },
      };
    }
    return {
      'type': type ?? (local ? 'local' : 'snapshot'),
      if (!local) 'snapshot': 's1',
      'results': {'main': rows},
    };
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final query = (queries['main'] as Map).cast<String, dynamic>();
    this.queries.add(query);
    final controller = StreamController<WatchFrame>();
    late final _RangeWatch entry;
    controller.onListen = () {
      scheduleMicrotask(() {
        if (!entry.closed) controller.add(_frame(query));
      });
    };
    controller.onCancel = () => entry.closed = true;
    watches.add(entry = _RangeWatch(controller, query));
    return controller.stream;
  }

  void push() {
    for (final watch in watches) {
      if (watch.closed) continue;
      watch.controller.add(_frame(watch.query));
    }
  }

  void emitError(
    String code, {
    required bool retryable,
    required String message,
  }) {
    for (final watch in watches) {
      if (watch.closed) continue;
      watch.controller.add({
        'type': 'error',
        'id': 'main',
        'error': {
          'code': code,
          'message': message,
          'retryable': retryable,
          'committed': false,
        },
      });
    }
  }

  void closeWatch() {
    for (final watch in watches) {
      if (watch.closed) continue;
      watch.closed = true;
      watch.controller.close();
    }
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    if (readGate != null) await readGate;
    final query = (queries['main'] as Map).cast<String, dynamic>();
    return {
      'snapshot': 's1',
      'results': {'main': _result(query)},
    };
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}
