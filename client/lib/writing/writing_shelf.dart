part of 'writing.dart';

/// 一个资料库里还没写完的东西。换库不串：每个库各有一份，断开再连还是它。
///
/// 界面从这里拿到写作，不自己记草稿，也不关心落盘和恢复。
class WritingShelf extends ChangeNotifier {
  WritingShelf();

  static final _of = Expando<WritingShelf>();

  /// 这条连接对应的那一份。会话先用 [connect] 登记；没登记过的当场建一份。
  static WritingShelf of(SynapBackend backend) =>
      _of[backend] ?? (WritingShelf()..connect(backend));

  /// 这条连接要关了：先把没落盘的存好。
  static Future<void> release(SynapBackend backend) async =>
      _of[backend]?.disconnect();

  final _open = <Writing>[];
  SynapBackend? _backend;
  HostedWritings? _store;
  WritingHome _home = WritingHome.device;
  Map<String, dynamic>? _catalog;
  Object? _binding;

  WritingHome get home => _home;

  /// 创建入口的目录。会话读到新的就更新，保存时不必再查一次。
  set catalog(Map<String, dynamic> value) => _catalog = value;

  Future<QuickRecord> _format() async {
    final catalog = _catalog ??= await _backend!.catalog();
    return QuickRecord.fromCatalog(catalog) ??
        (throw StateError('当前库不支持随手记，请用「更多创建」'));
  }

  /// 接上一条连接，取回没写完的草稿。上次连接时还没落盘的字会接着存。
  Future<void> connect(
    SynapBackend backend, {
    String owner = 'local',
    WritingHome home = WritingHome.device,
  }) async {
    _of[backend] = this;
    _backend = backend;
    _catalog = null;
    final binding = _binding = Object();
    _store = null;
    if (backend is! WritingHost) {
      _use(null);
      return;
    }
    final hosted = HostedWritings(backend as WritingHost, owner, home);
    _home = home;
    for (var wait = 2; ; wait = math.min(wait * 2, 60)) {
      try {
        final stored = await hosted.list();
        if (!identical(binding, _binding)) return;
        for (final item in stored.reversed) {
          _restore(item);
        }
        return _use(hosted);
      } on UnsupportedError {
        if (identical(binding, _binding)) _use(null);
        return;
      } catch (_) {
        // 取不回来不等于没有。先不存，免得和取不到的那份打架。
        await Future<void>.delayed(Duration(seconds: wait));
        if (!identical(binding, _binding)) return;
      }
    }
  }

  void _use(HostedWritings? store) {
    _store = store;
    _home = store?.home ?? WritingHome.unsupported;
    for (final writing in _open.toList()) {
      writing
        .._failures = 0
        .._changed();
    }
    notifyListeners();
  }

  void _restore(StoredWriting stored) {
    if (_open.any((writing) => writing._id == stored.id)) return;
    final target = WritingTarget.parse(stored.target);
    if (target != null) _open.add(Writing._(this, target, stored: stored));
  }

  /// 等待正在发布的快照，再保存等待期间的新输入。超时或失败不能视为已落盘。
  Future<bool> flush() async {
    final pending = _open.where((w) => w._needsFlush).toList();
    if (pending.isEmpty) return true;
    try {
      await Future.wait(
        pending.map((w) => w._flush()),
      ).timeout(const Duration(seconds: 3));
    } catch (_) {
      // 每份工作稿自己报告失败并负责重试。退出前由用户决定是否放弃。
      return false;
    }
    return !_open.any((w) => w._needsFlush);
  }

  Future<void> disconnect() async {
    final binding = _binding;
    await flush();
    if (!identical(binding, _binding)) return;
    _binding = Object();
    _store = null;
    _backend = null;
    for (final writing in _open) {
      writing._unschedule();
    }
  }

  /// [holder] 在 [place] 正写着的那一份，没有就起一份空的。
  ///
  /// 上次没写完、又没人接着写的，回到原处时自动接上；这一处写过东西以后就
  /// 不再自动换，剩下的在 [unfinished] 里。
  Writing at(Object holder, String place) {
    Writing? mine, waiting;
    for (final writing in _open) {
      final other = writing._holder?.target;
      if (identical(other, holder) && writing._place == place) mine = writing;
      if (other == null && !writing.isBlank) {
        if (writing._target case NewRecord(place: final at) when at == place) {
          waiting = writing;
        }
      }
    }
    if (mine != null && (waiting == null || !mine._untouched)) return mine;
    if (mine != null) _open.remove(mine);
    final next = waiting ?? _begin(NewRecord(place: place));
    return next
      .._holder = WeakReference(holder)
      .._place = place;
  }

  /// 单独起一份，比如接着某一条写。同一处还有没写完的就接着那份。
  Writing begin(NewRecord target) =>
      _open
          .where(
            (writing) =>
                writing._holder?.target == null &&
                switch (writing._target) {
                  NewRecord(:final place) => place == target.place,
                  BodyEdit() => false,
                },
          )
          .lastOrNull ??
      _begin(target);

  /// 正在改这条正文的那一份，或者上次没改完的。
  Writing? editing(String entity) => _open
      .where(
        (writing) => switch (writing._target) {
          BodyEdit(entity: final id) => id == entity,
          NewRecord() => false,
        },
      )
      .lastOrNull;

  /// 改一条已有的正文。有没改完的就接着改，不会从头来。
  Writing edit(String entity, String base, String body, {String? title}) {
    final open = editing(entity);
    if (open == null) {
      return _begin(BodyEdit(entity, base, title: title), original: body);
    }
    if (open._target case BodyEdit(base: final old) when old == base) {
      open._original ??= body;
    }
    return open;
  }

  Writing _begin(WritingTarget target, {String? original}) {
    final writing = Writing._(this, target, original: original);
    _open.add(writing);
    return writing;
  }

  /// 写了一半的，最近动过的在前。
  List<Writing> get unfinished => [
    for (final writing in _open)
      if (!writing.isBlank && !writing._paused) writing,
  ]..sort((a, b) => b.touched.compareTo(a.touched));

  void _remove(Writing writing) {
    _open.remove(writing);
    final holder = writing._holder?.target;
    final place = writing._place;
    // 原处留一份空的，免得把更早没写完的突然塞进正在用的输入框。
    if (holder != null && place != null) {
      _begin(NewRecord(place: place))
        .._holder = writing._holder
        .._place = place
        .._untouched = false;
    }
    notifyListeners();
  }

  void _noticed() => notifyListeners();
}
