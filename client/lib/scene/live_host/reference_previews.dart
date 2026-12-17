part of '../live_host_views.dart';

const _membersProjection = 'synap.workspace/members';
const _previewProjection = 'synap.workspace/previews';

typedef _PreviewRows = Map<String, Map<String, dynamic>>;

/// Watch the referenced covers for this window, never the transitive closure.
/// Each result belongs to its requested ref, not the ordinal of a returned row.
class _ReferencePreviews extends StatefulWidget {
  const _ReferencePreviews({
    required this.backend,
    required this.ids,
    required this.builder,
  });
  final SynapBackend backend;
  final Set<String> ids;
  final Widget Function(_PreviewRows) builder;

  @override
  State<_ReferencePreviews> createState() => _ReferencePreviewsState();
}

class _ReferencePreviewsState extends State<_ReferencePreviews> {
  final _subscriptions = <StreamSubscription<WatchFrame>>[];
  final _covers = <String, Map<String, dynamic>>{};
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _start();
  }

  @override
  void didUpdateWidget(_ReferencePreviews oldWidget) {
    super.didUpdateWidget(oldWidget);
    final switched = !identical(oldWidget.backend, widget.backend);
    if (!switched &&
        widget.ids.length == oldWidget.ids.length &&
        widget.ids.containsAll(oldWidget.ids)) {
      return;
    }
    _stop();
    if (switched) {
      _covers.clear();
    } else {
      _covers.removeWhere((id, _) => !widget.ids.contains(id));
    }
    _start();
  }

  void _stop() {
    _generation++;
    for (final sub in _subscriptions) {
      unawaited(sub.cancel());
    }
    _subscriptions.clear();
  }

  @override
  void dispose() {
    _stop();
    super.dispose();
  }

  void _start() {
    const groupLimit = 32; // MAX_QUERIES_PER_GROUP
    final gen = _generation;
    final ids = widget.ids.iterator;
    while (true) {
      final group = <String>[];
      while (group.length < groupLimit && ids.moveNext()) {
        group.add(ids.current);
      }
      if (group.isEmpty) break;
      final queries = <String, dynamic>{
        for (var i = 0; i < group.length; i++)
          'p$i': {
            'projection': _previewProjection,
            'prefix': [
              {r'$ref': group[i]},
            ],
            'window': {'kind': 'page', 'limit': 1},
          },
      };
      void update(WatchFrame? frame) {
        if (gen != _generation) return;
        final results = frame?['results'];
        setState(() {
          for (var i = 0; i < group.length; i++) {
            final id = group[i];
            final page = results is Map ? results['p$i'] : null;
            final rows = page is Map ? page['rows'] : null;
            final row = rows is List && rows.isNotEmpty ? rows.first : null;
            final value = row is Map ? row['value'] : null;
            if (value is Map && refIdOf(value['id']) == id) {
              _covers[id] = value.cast<String, dynamic>();
            } else {
              _covers.remove(id);
            }
          }
        });
      }

      _subscriptions.add(
        widget.backend.watch(queries).listen((frame) {
          if (frame['type'] == 'snapshot' ||
              frame['type'] == 'local' ||
              frame['type'] == 'error') {
            update(frame);
          }
        }, onError: (Object _) => update(null)),
      );
    }
  }

  @override
  Widget build(BuildContext context) => widget.builder(_covers);
}

String? _sourceLabel(Map<String, dynamic>? cover) {
  if (cover == null) return null;
  final traits = _traitValues(cover['traits']);
  return _firstLine(traits['std/Titled@1']?['title']) ??
      _firstLine(traits['std/HasText@1']?['body']) ??
      _firstLine(cover['excerpt']);
}
