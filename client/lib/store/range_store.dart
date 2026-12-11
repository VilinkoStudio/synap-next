import 'dart:async';

import 'package:flutter/foundation.dart';

import '../backend/synap_backend.dart';

/// 投影窗口的一行：`key` 是服务端给的不透明游标（同一修订下稳定，
/// 原样存、比、传，不解析），`value` 是覆盖索引的展示值。
class WindowRow {
  WindowRow({required this.key, required this.value});

  final String key;
  final dynamic value;
}

/// 通用行窗口：007 §二.1 `RangeStore`，手机滚动和展开永不等数据。
///
/// - 以 key 为游标双向加载：内存留当前屏前后各 2～3 屏，离边缘一屏异步 `read`；
///   跳转即从那个 key 开始 `range`。
/// - 只监听已加载区间：`watch` 落入区间的 Delta；滚远即取消订阅并释放 GC Root。
/// - 每帧最多一次刷新：16ms 内到达的 Delta 合成一次 `notifyListeners`。
/// - 滚动时不碰实体：行是覆盖值，点开详情才 `getEntity`。
///
/// 实现：首屏 `page` 订阅；距尾部一屏用 HTTP 预读定新末端，再订阅覆盖
/// 已加载范围的 `span`——旧画面留到新订阅首帧成功才整体替换；固定窗口后
/// 从保存的边界续扫，滚远收近另一端。切投影 / 切连接 / dispose 丢弃旧请求
/// 与迟到帧（代际号），行按 key 保序，列表不整页回顶。
class RangeStore extends ChangeNotifier {
  RangeStore({
    required this.backend,
    required this.projection,
    this.pageSize = 40,
    this.maxRows = 200,
    this.trimTo = 120,
  });

  final SynapBackend backend;
  String projection;
  final int pageSize;
  final int maxRows;
  final int trimTo;

  List<WindowRow> _rows = [];
  List<WindowRow> get rows => _rows;

  bool loading = true;
  bool loadingMore = false;
  bool disconnected = false;
  String? error;

  /// `page` 阶段的续页游标；`span` 阶段恒为 `null`（固定区间不补位，
  /// 后续增长靠推送，超预算则缩小窗口重订阅；继续滚则从保存的上界续扫）。
  String? _next;

  /// 固定窗口后从保存的边界续扫：span 且上界非空时还能往后长。
  bool get hasMore => _next != null || (_spanMode && _upper != null);

  StreamSubscription<WatchFrame>? _sub;
  int _gen = 0;
  // 当前 span 的上下界（`page` 阶段为 null；固定窗口后保存下来续扫）。
  String? _lower;
  String? _upper;
  bool _spanMode = false;
  // 最后一次长大的是哪一端：收近时裁掉另一端，不丢正在看的行。
  bool _grewUp = false;
  // 顶部已读空（索引头之前没有行）：置位后不再发无用的 backward 预读，
  // 裁掉头部或刷新后清零。
  bool _topExhausted = false;
  bool get canLoadBefore => _rows.isNotEmpty && !loadingMore && !_topExhausted;

  Map<String, dynamic> _pageQuery({String? after, String direction = 'forward'}) {
    return {
      'main': {
        'projection': projection,
        'direction': direction,
        'window': {
          'kind': 'page',
          'limit': pageSize,
          if (after != null) 'after': after,
        },
      },
    };
  }

  Map<String, dynamic> _spanQuery({String? lower, String? upper}) {
    return {
      'main': {
        'projection': projection,
        'direction': 'forward',
        'window': {
          'kind': 'span',
          if (lower != null) 'lower': lower,
          if (upper != null) 'upper': upper,
        },
      },
    };
  }

  /// 打开订阅并取首屏。重连也走这里：首帧替换旧缓存。
  void start() {
    _gen++;
    final gen = _gen;
    _rows = [];
    _next = null;
    _lower = null;
    _upper = null;
    _spanMode = false;
    _grewUp = false;
    _topExhausted = false;
    loading = true;
    disconnected = false;
    error = null;
    notifyListeners();
    _subscribe(gen, _pageQuery());
  }

  /// 切标签：丢弃旧请求和旧订阅的迟到结果，从新投影的首屏重来。
  void switchProjection(String next) {
    projection = next;
    start();
  }

  /// 下拉刷新：从新首屏重来（定义换了导致旧键失效时也走这里）。
  void refresh() {
    start();
  }

  void _subscribe(int gen, Map<String, dynamic> query) {
    _sub?.cancel();
    _sub = null;
    var first = true;
    late final StreamSubscription<WatchFrame> sub;
    sub = backend.watch(query).listen(
      (msg) {
        if (gen != _gen) return;
        _onFrame(gen, msg, first: first);
        first = false;
      },
      onError: (Object e) {
        if (gen != _gen) return;
        // 出错不断旧画面：只亮 disconnected，等用户重连。
        disconnected = true;
        loading = false;
        loadingMore = false;
        notifyListeners();
      },
      onDone: () {
        if (gen != _gen) return;
        disconnected = true;
        loading = false;
        loadingMore = false;
        notifyListeners();
      },
      cancelOnError: false,
    );
    _sub = sub;
  }

  void _onFrame(int gen, WatchFrame msg, {required bool first}) {
    final type = msg['type'] as String?;
    if (type == 'error') {
      final err = msg['error'];
      final code = err is Map ? err['code'] as String? : null;
      final message = err is Map ? '${err['message']}' : 'watch error';
      _onSubError(gen, code ?? 'internal', message);
      return;
    }
    if (type != 'snapshot') return; // 未知类型直接丢。
    final rows = _rowsOf(msg);
    // 新订阅首帧成功：一次替换旧画面（旧订阅在 _subscribe 入口已取消，
    // 远端随取消关 socket、本地 Drop 流发送端，GC Root 同步释放）。
    _rows = rows;
    _next = _nextOf(msg);
    // span 的上界是订阅时的那把尺（快照 `next` 恒 null），只在订阅处更新；
    // page 阶段顺手记下起点，供切 span 时当下界。
    if (_rows.isNotEmpty && !_spanMode) _lower = _rows.first.key;
    loading = false;
    loadingMore = false;
    error = null;
    notifyListeners();
    _maybeTrim(gen);
  }

  List<WindowRow> _rowsOf(Map<String, dynamic> msg) {
    final results = msg['results'];
    final main = results is Map ? results['main'] : null;
    final list = main is Map ? main['rows'] as List? : null;
    if (list == null) return [];
    return [
      for (final r in list)
        if (r is Map && r['key'] is String)
          WindowRow(key: r['key'] as String, value: r['value']),
    ];
  }

  String? _nextOf(Map<String, dynamic> msg) {
    final results = msg['results'];
    final main = results is Map ? results['main'] : null;
    final next = main is Map ? main['next'] : null;
    return next is String ? next : null;
  }

  void _onSubError(int gen, String code, String message) {
    if (code == 'stale_cursor') {
      // 定义换了旧键失效：从新首屏重来。
      refresh();
      return;
    }
    if (code == 'query_too_large' && _rows.isNotEmpty) {
      // 后台流量把区间撑爆：缩小窗口重订阅，不接受截断结果。
      final keep = _rows.length > trimTo ? _rows.sublist(_rows.length - trimTo) : _rows;
      final lower = keep.first.key;
      _rows = keep;
      _lower = keep.first.key;
      _next = null;
      _spanMode = true;
      loadingMore = false;
      notifyListeners();
      _subscribe(gen, _spanQuery(lower: lower, upper: _upper));
      return;
    }
    loading = false;
    loadingMore = false;
    error = message;
    notifyListeners();
  }

  /// 距尾部还有一屏时调：拿 `next` 用 HTTP 预读定新末端，
  /// 再订阅覆盖已加载范围的 `span`。预读只定边界，不拼快照。
  Future<void> loadMore() async {
    final gen = _gen;
    if (loadingMore) return;
    // 固定窗口以后从保存的边界续扫；page 阶段用 `next`。
    final next = _spanMode ? _upper : _next;
    if (next == null) return;
    loadingMore = true;
    error = null;
    notifyListeners();
    try {
      final out = await backend.read(_pageQuery(after: next));
      if (gen != _gen) return; // 切标签/关闭后的迟到结果直接丢。
      final rows = _rowsOf({'results': out['results']});
      final next2 = _nextOf({'results': out['results']});
      if (rows.isEmpty) {
        // 旧游标之后已经没有行：新窗口不设尾侧边界，接住之后的追加。
        final lower = _rows.isEmpty ? null : _rows.first.key;
        _next = null;
        _upper = null;
        loadingMore = false;
        if (lower != null) {
          _lower = lower;
          _spanMode = true;
          _subscribe(gen, _spanQuery(lower: _lower));
        } else {
          notifyListeners();
        }
        return;
      }
      final newEnd = rows.last.key;
      // 新窗口覆盖已加载范围：下界是保存的起点，上界是新末端；
      // 预读已到尾（旧游标之后没有行）则不设尾界，接住之后的追加。
      if (_rows.isEmpty) _lower = rows.first.key;
      _upper = next2 == null ? null : newEnd;
      _spanMode = true;
      _grewUp = false;
      _subscribe(gen, _spanQuery(lower: _lower, upper: _upper));
    } catch (e) {
      if (gen != _gen) return;
      loadingMore = false;
      error = '$e';
      notifyListeners();
    }
  }

  /// 往回加载用 `backward`：从首行往前读一页，再把 span 上界锚回原处。
  Future<void> loadBefore() async {
    final gen = _gen;
    if (!canLoadBefore) return;
    loadingMore = true;
    notifyListeners();
    try {
      final out = await backend.read({
        'main': {
          'projection': projection,
          'direction': 'backward',
          'window': {'kind': 'page', 'limit': pageSize, 'after': _rows.first.key},
        },
      });
      if (gen != _gen) return;
      final rows = _rowsOf({'results': out['results']}).reversed.toList();
      if (rows.isEmpty) {
        // 索引头之前已经没有行：记下来，不再发无用的 backward 预读。
        _topExhausted = true;
        loadingMore = false;
        notifyListeners();
        return;
      }
      _lower = rows.first.key;
      // page 阶段上界就是续页游标，直接锚回已加载范围，不敞到索引尾。
      _upper ??= _next;
      _spanMode = true;
      _grewUp = true;
      _subscribe(gen, _spanQuery(lower: _lower, upper: _upper));
    } catch (e) {
      if (gen != _gen) return;
      loadingMore = false;
      error = '$e';
      notifyListeners();
    }
  }

  void _maybeTrim(int gen) {
    if (_rows.length <= maxRows) return;
    // 滚远时把另一端收近，只留附近几屏；换窗时锚点尽量不动（组件按 key 保序）。
    if (_grewUp) {
      // 往上长过：留头部，把尾部收近，窗口保持有界。
      final keep = _rows.sublist(0, trimTo);
      _upper = keep.last.key;
      _grewUp = false;
      _subscribe(gen, _spanQuery(lower: _lower, upper: _upper));
    } else {
      final keep = _rows.sublist(_rows.length - trimTo);
      _lower = keep.first.key;
      // 头部被裁掉：顶部又可以往回加载了。
      _topExhausted = false;
      _subscribe(gen, _spanQuery(lower: _lower, upper: _upper));
    }
  }

  /// 断开重连：重新订阅当前窗口，首帧替换旧缓存。
  void reconnect() {
    final gen = ++_gen;
    loading = _rows.isEmpty;
    disconnected = false;
    error = null;
    notifyListeners();
    final query = _spanMode
        ? _spanQuery(lower: _lower, upper: _upper)
        : _pageQuery();
    _subscribe(gen, query);
  }

  @override
  void dispose() {
    _gen++; // 未完成的 HTTP/订阅回调按代际丢掉。
    _sub?.cancel();
    _sub = null;
    super.dispose();
  }
}

/// 调试用：投影名 → 首屏整组查询，与 lab 查询控制台同形。
Map<String, dynamic> defaultQueryFor(String projection, {int limit = 5}) => {
      'main': {
        'projection': projection,
        'direction': 'forward',
        'window': {'kind': 'page', 'limit': limit},
      },
    };
