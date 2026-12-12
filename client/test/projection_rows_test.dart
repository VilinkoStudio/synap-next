import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/store/projection_rows.dart';

/// 一条假的窗口订阅：记录锚点与游标，便于断言重锚与释放。
class _Watch {
  _Watch(this.controller, this.key, this.after, this.limit);

  final StreamController<WatchFrame> controller;
  final String key;
  final String? after;
  final int limit;
  bool cancelled = false;
}

/// 内存投影：按键保序，`page` 窗口按 limit 切页并用最后一行的 key 续页。
class _FakeBackend implements SynapBackend {
  _FakeBackend(Iterable<String> keys) : _order = [...keys] {
    for (final key in keys) {
      _values[key] = {'title': key.toUpperCase()};
    }
  }

  final List<String> _order;
  final Map<String, Map<String, dynamic>> _values = {};
  final List<_Watch> watches = [];
  int reads = 0;

  List<_Watch> get active => [
    for (final watch in watches)
      if (!watch.cancelled) watch,
  ];

  void setTitle(String key, String title) => _values[key]!['title'] = title;

  void insert(int index, String key, String title) {
    _order.insert(index, key);
    _values[key] = {'title': title};
  }

  Map<String, dynamic> _result(String? after, int limit) {
    final start = after == null ? 0 : _order.indexOf(after) + 1;
    final keys = _order.skip(start).take(limit).toList();
    final more = start + keys.length < _order.length;
    return {
      'rows': [
        for (final key in keys) {'key': key, 'value': _values[key]!},
      ],
      'next': more && keys.isNotEmpty ? keys.last : null,
    };
  }

  Map<String, dynamic> _snapshot(String key, String? after, int limit) => {
    'type': 'snapshot',
    'results': {key: _result(after, limit)},
  };

  /// 把当前内存状态作为新快照推给每条活着的窗口订阅。
  void push() {
    for (final watch in active) {
      watch.controller.add(_snapshot(watch.key, watch.after, watch.limit));
    }
  }

  /// 注入任意帧：用来验证未知帧 / 空帧不抛异常。
  void pushRaw(WatchFrame frame) {
    for (final watch in active) {
      watch.controller.add(frame);
    }
  }

  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) {
    final key = queries.keys.single;
    final window = (queries[key] as Map)['window'] as Map;
    final after = window['after'] as String?;
    final limit = window['limit'] as int;
    late final _Watch entry;
    late final StreamController<WatchFrame> controller;
    controller = StreamController<WatchFrame>(
      onListen: () => controller.add(_snapshot(key, after, limit)),
      onCancel: () => entry.cancelled = true,
    );
    watches.add(entry = _Watch(controller, key, after, limit));
    return controller.stream;
  }

  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async {
    reads++;
    final key = queries.keys.single;
    final window = (queries[key] as Map)['window'] as Map;
    return _snapshot(key, window['after'] as String?, window['limit'] as int);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// 收集发布的整表；测试异步等条件成立而不是等固定次数。
class _Frames<T> {
  _Frames(Stream<List<T>> stream) {
    _sub = stream.listen(
      frames.add,
      onError: (Object error) => errors.add(error),
    );
  }

  final frames = <List<T>>[];
  final errors = <Object>[];
  late final StreamSubscription<List<T>> _sub;

  Future<void> waitFor(bool Function() ready) async {
    for (var attempt = 0; attempt < 400; attempt++) {
      if (ready()) return;
      await Future<void>.delayed(const Duration(milliseconds: 5));
    }
    fail('等待超时：frames=$frames errors=$errors');
  }

  Future<void> cancel() => _sub.cancel();
}

bool _is(List<String> rows, List<String> expected) =>
    rows.length == expected.length &&
    [
      for (var i = 0; i < rows.length; i++) rows[i] == expected[i],
    ].every((same) => same);

String _title(Map<String, dynamic> row) => row['title'] as String;

Stream<List<String>> _titles(SynapBackend backend, {int pageLimit = 2}) =>
    watchProjectionRows(
      backend,
      projection: 'test/rows',
      fromRow: _title,
      pageLimit: pageLimit,
    );

void main() {
  test('逐页读完整个投影', () async {
    final backend = _FakeBackend(['a', 'b', 'c', 'd', 'e']);
    final rows = await readProjectionRows(
      backend,
      projection: 'test/rows',
      fromRow: _title,
      pageLimit: 2,
    );
    expect(rows, ['A', 'B', 'C', 'D', 'E']);
    expect(backend.reads, 3);
  });

  test('后一页的变化整表传播，不重锚', () async {
    final backend = _FakeBackend(['a', 'b', 'c', 'd']);
    final frames = _Frames(_titles(backend));
    addTearDown(frames.cancel);
    await frames.waitFor(() => frames.frames.lastOrNull?.length == 4);
    expect(backend.active.map((watch) => watch.after), [null, 'b']);

    backend.setTitle('d', 'D2');
    backend.push();
    await frames.waitFor(() => _is(frames.frames.last, ['A', 'B', 'C', 'D2']));

    backend.setTitle('a', 'A2');
    backend.push();
    await frames.waitFor(() => _is(frames.frames.last, ['A2', 'B', 'C', 'D2']));

    expect(backend.watches.length, 2, reason: '页边界没动就不该新开窗口');
    expect(frames.errors, isEmpty);
  });

  test('页边界移动先重锚后续窗口再发布', () async {
    final backend = _FakeBackend(['a', 'b', 'c', 'd']);
    final frames = _Frames(_titles(backend));
    addTearDown(frames.cancel);
    await frames.waitFor(() => frames.frames.lastOrNull?.length == 4);
    expect(backend.watches.length, 2);

    // 头部插入把第一页的续页游标从 b 移到 a。
    backend.insert(0, 'a0', 'A0');
    backend.push();
    await frames.waitFor(() => frames.frames.lastOrNull?.length == 5);

    expect(_is(frames.frames.last, ['A0', 'A', 'B', 'C', 'D']), isTrue);
    expect(backend.watches[1].cancelled, isTrue, reason: '旧锚点窗口被收回');
    expect(backend.active.map((watch) => watch.after), [null, 'a', 'c']);
    expect(frames.errors, isEmpty);
  });

  test('取消整条订阅释放所有窗口订阅', () async {
    final backend = _FakeBackend(['a', 'b', 'c', 'd']);
    final frames = _Frames(_titles(backend));
    await frames.waitFor(() => frames.frames.isNotEmpty);
    expect(backend.active.length, 2);

    await frames.cancel();
    await Future<void>.delayed(Duration.zero);
    expect(backend.active, isEmpty);

    final published = frames.frames.length;
    backend.setTitle('a', 'A9');
    backend.push();
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(frames.frames.length, published);
    expect(frames.errors, isEmpty);
  });

  test('空窗口与未知帧都不抛异常', () async {
    final backend = _FakeBackend([]);
    final frames = _Frames(_titles(backend));
    addTearDown(frames.cancel);
    await frames.waitFor(() => frames.frames.isNotEmpty);
    expect(frames.frames.single, isEmpty);

    backend.pushRaw({'type': 'delta'});
    backend.pushRaw({'type': 'snapshot'});
    backend.pushRaw({'type': 'snapshot', 'results': {}});
    await Future<void>.delayed(const Duration(milliseconds: 20));

    expect(frames.frames.length, 1);
    expect(frames.errors, isEmpty);
  });
}
