part of '../live_host_views.dart';

const _previewProjection = 'synap.workspace/previews';
const _attachmentsProjection = 'std/attachments';

typedef _PreviewRows = Map<String, Map<String, dynamic>>;
typedef _AttachmentRows = Map<String, List<WindowRow>>;

/// 按引用取一小段投影窗口的来源：每个引用读几行、哪些行算它的结果。
class _ReferenceSource<T> {
  const _ReferenceSource(this.projection, this.limit, this.decode);

  final String projection;
  final int limit;

  /// 只收确实属于 [ref] 的行；没有合格的行时返回 null。
  final T? Function(String ref, List rows) decode;
}

/// 目标自己的预览：返回的类型化 `id` 必须就是所请求的目标。
final _previews = _ReferenceSource<Map<String, dynamic>>(
  _previewProjection,
  1,
  (ref, rows) => switch (rows.firstOrNull) {
    {'value': final Map value} when refIdOf(value['id']) == ref =>
      value.cast<String, dynamic>(),
    _ => null,
  },
);

/// 直接挂在目标上的记录：`subject` 命中目标，挂载自身有类型化 `id`。
final _attachments = _ReferenceSource<List<WindowRow>>(
  _attachmentsProjection,
  8,
  (ref, rows) {
    final uses = <WindowRow>[];
    for (final row in rows) {
      if (row case {'value': final Map value} when _isUseOf(ref, value)) {
        final key = row['key'];
        uses.add(
          WindowRow(
            key: key is String ? key : '$ref/${uses.length}',
            value: value,
          ),
        );
      }
    }
    return uses.isEmpty ? null : uses;
  },
);

bool _isUseOf(String source, Object? value) =>
    value is Map &&
    refIdOf(value['subject']) == source &&
    refIdOf(value['id']) != null;

/// 订阅当前窗口里这些引用的结果，只到一跳，不追引用的引用。
///
/// 分组、目标比较、取消和旧帧丢弃都在这里。结果按请求名归到发起时的引用，
/// 不看返回顺序；一组的帧或错误只影响自己那组。
class _ReferenceWindows<T> extends StatefulWidget {
  const _ReferenceWindows({
    required this.backend,
    required this.source,
    required this.refs,
    required this.builder,
  });

  final SynapBackend backend;
  final _ReferenceSource<T> source;
  final Set<String> refs;
  final Widget Function(Map<String, T> results) builder;

  @override
  State<_ReferenceWindows<T>> createState() => _ReferenceWindowsState<T>();
}

class _ReferenceWindowsState<T> extends State<_ReferenceWindows<T>> {
  static const _groupLimit = 32; // MAX_QUERIES_PER_GROUP
  final _subscriptions = <StreamSubscription<WatchFrame>>[];
  final _results = <String, T>{};
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _start();
  }

  @override
  void didUpdateWidget(_ReferenceWindows<T> oldWidget) {
    super.didUpdateWidget(oldWidget);
    final switched = !identical(oldWidget.backend, widget.backend);
    if (!switched && setEquals(oldWidget.refs, widget.refs)) return;
    _stop();
    // 换库后 ID 相同也不是同一个目标；同库只清退出窗口的。
    _results.removeWhere((ref, _) => switched || !widget.refs.contains(ref));
    _start();
  }

  @override
  void dispose() {
    _stop();
    super.dispose();
  }

  void _stop() {
    // 取消可能迟迟不完成，旧帧靠代次拒绝。
    _generation++;
    for (final subscription in _subscriptions) {
      unawaited(subscription.cancel());
    }
    _subscriptions.clear();
  }

  void _start() {
    final refs = widget.refs.iterator;
    while (refs.moveNext()) {
      final group = {'r0': refs.current};
      while (group.length < _groupLimit && refs.moveNext()) {
        group['r${group.length}'] = refs.current;
      }
      _watch(group);
    }
  }

  void _watch(Map<String, String> group) {
    final generation = _generation;
    final source = widget.source;
    void update(Object? results) {
      if (generation != _generation) return;
      setState(() {
        for (final MapEntry(key: name, value: ref) in group.entries) {
          final page = results is Map ? results[name] : null;
          final rows = page is Map ? page['rows'] : null;
          final result = rows is List ? source.decode(ref, rows) : null;
          if (result == null) {
            _results.remove(ref);
          } else {
            _results[ref] = result;
          }
        }
      });
    }

    _subscriptions.add(
      widget.backend
          .watch({
            for (final MapEntry(key: name, value: ref) in group.entries)
              name: {
                'projection': source.projection,
                'prefix': [
                  {r'$ref': ref},
                ],
                'window': {'kind': 'page', 'limit': source.limit},
              },
          })
          .listen((frame) {
            // `local` 是草稿写入后的本地重读；其余类型不描述窗口内容。
            if (const {'snapshot', 'local', 'error'}.contains(frame['type'])) {
              update(frame['results']);
            }
          }, onError: (Object _) => update(null)),
    );
  }

  @override
  Widget build(BuildContext context) => widget.builder(_results);
}
