import 'dart:async';

import '../backend/synap_backend.dart';

Map<String, dynamic> _pageQuery(
  String queryKey,
  String projection,
  int limit,
  String? after,
) => {
  queryKey: {
    'projection': projection,
    'window': {'kind': 'page', 'limit': limit, 'after': ?after},
  },
};

/// 行值转成 `Map<String, dynamic>`：已是该类型就直接用，避免整页复制。
Map<String, dynamic> _stringMap(Map row) =>
    row is Map<String, dynamic> ? row : Map<String, dynamic>.from(row);

/// 取回一个查询的窗口结果；缺结果（例如未知帧）返回 `null`，由调用方丢帧。
Map? _resultOf(Map<String, dynamic> frame, String queryKey) {
  final results = frame['results'];
  if (results is! Map) return null;
  final result = results[queryKey];
  return result is Map ? result : null;
}

/// 窗口结果里的行：空窗口就是空列表，不抛异常。
List<T> _rowsOf<T>(Map result, T Function(Map<String, dynamic> row) fromRow) {
  final rows = result['rows'];
  if (rows is! List) return const [];
  return [
    for (final row in rows)
      if (row is Map && row['value'] is Map)
        fromRow(_stringMap(row['value'] as Map)),
  ];
}

/// 一次性读完整投影：用 `page` 窗口按 `next` 逐页续扫，直到尾页。
///
/// `fromRow` 拿到的是窗口行的 `value`（覆盖投影的展示值），
/// 行游标 `key` 只用于续页，不暴露给调用方。
Future<List<T>> readProjectionRows<T>(
  SynapBackend backend, {
  required String projection,
  required T Function(Map<String, dynamic> row) fromRow,
  int pageLimit = 100,
  String queryKey = 'main',
}) async {
  final rows = <T>[];
  String? after;
  do {
    final frame = await backend.read(
      _pageQuery(queryKey, projection, pageLimit, after),
    );
    final result = _resultOf(frame, queryKey);
    if (result == null) return rows;
    rows.addAll(_rowsOf(result, fromRow));
    after = result['next'] as String?;
  } while (after != null);
  return rows;
}

/// 订阅整个投影：每页一个 `page` 窗口订阅，拼成一份完整行表。
///
/// 一条窗口订阅给出一页和续页游标 `next`；只要 `next` 非空就再订阅下一页，
/// 直到最后一页的 `next` 为空，然后把所有窗口按序拼起来发布。
///
/// 某一页的边界移动（`next` 变了）时，它之后的窗口锚点全部失效：
/// 先取消这些订阅、丢掉它们的行，再按新游标重新订阅，最后才发布新目录，
/// 因此中间不会出现半新半旧的拼接结果。取消整条订阅即释放所有窗口。
Stream<List<T>> watchProjectionRows<T>(
  SynapBackend backend, {
  required String projection,
  required T Function(Map<String, dynamic> row) fromRow,
  int pageLimit = 100,
  String queryKey = 'main',
}) {
  late final StreamController<List<T>> output;
  // 每页一条订阅；与 [anchors] 一一对应，位置即窗口序号。
  final subscriptions = <StreamSubscription<WatchFrame>?>[];
  final windows = <List<T>>[];
  final anchors = <String?>[];

  void publish() => output.add([for (final window in windows) ...window]);

  /// 收回 [index] 之后的窗口：取消订阅并丢弃它们的行。
  void dropAfter(int index) {
    while (subscriptions.length > index + 1) {
      final sub = subscriptions.removeLast();
      anchors.removeLast();
      if (sub != null) unawaited(sub.cancel());
    }
    windows.length = index + 1;
  }

  void subscribe(int index, String? after) {
    anchors.add(after);
    subscriptions.add(null);
    late final StreamSubscription<WatchFrame> sub;
    sub = backend
        .watch(_pageQuery(queryKey, projection, pageLimit, after))
        .listen(
          (frame) {
            // 迟到的帧：窗口已被收回或换了锚点，直接丢。
            if (index >= anchors.length ||
                anchors[index] != after ||
                output.isClosed) {
              return;
            }
            if (frame['type'] == 'error') {
              output.addError(StateError('${frame['error']}'));
              return;
            }
            // `snapshot` = 远端根快照，`local` = 草稿本地重读；账本形状相同。
            if (frame['type'] != 'snapshot' && frame['type'] != 'local') return;
            final result = _resultOf(frame, queryKey);
            if (result == null) return;
            final List<T> rows;
            try {
              rows = _rowsOf(result, fromRow);
            } on FormatException catch (error, stack) {
              output.addError(error, stack);
              return;
            }
            if (windows.length == index) {
              windows.add(rows);
            } else {
              windows[index] = rows;
            }
            final next = result['next'] as String?;
            if (index + 1 < anchors.length && anchors[index + 1] != next) {
              dropAfter(index);
            }
            if (next != null && anchors.length == index + 1) {
              subscribe(index + 1, next);
            } else if (windows.length == anchors.length) {
              publish();
            }
          },
          onError: (Object error, StackTrace stack) {
            if (!output.isClosed) output.addError(error, stack);
          },
          onDone: () {
            if (!output.isClosed &&
                index < anchors.length &&
                anchors[index] == after) {
              output.addError(StateError('投影行订阅已断开'));
            }
          },
        );
    if (index < subscriptions.length && subscriptions[index] == null) {
      subscriptions[index] = sub;
    } else {
      // 同步推送的 backend 已在 listen 期间把该窗口收回：立即释放。
      unawaited(sub.cancel());
    }
  }

  output = StreamController(
    onListen: () => subscribe(0, null),
    onCancel: () async {
      anchors.clear();
      final cancelled = [...subscriptions];
      subscriptions.clear();
      await Future.wait([
        for (final sub in cancelled)
          if (sub != null) sub.cancel(),
      ]);
    },
  );
  return output.stream;
}
