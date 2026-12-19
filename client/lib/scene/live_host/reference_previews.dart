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

typedef _AttachmentRows = Map<String, List<WindowRow>>;

const _attachmentsProjection = 'std/attachments';

/// Watch direct attachments for the currently visible stream-row IDs.
/// Queries are grouped; each result belongs to the requested subject, not row order.
class _StreamAttachmentWindows extends StatefulWidget {
  const _StreamAttachmentWindows({
    required this.backend,
    required this.ids,
    required this.builder,
  });
  final SynapBackend backend;
  final Set<String> ids;
  final Widget Function(_AttachmentRows) builder;

  @override
  State<_StreamAttachmentWindows> createState() =>
      _StreamAttachmentWindowsState();
}

class _StreamAttachmentWindowsState extends State<_StreamAttachmentWindows> {
  final _subscriptions = <StreamSubscription<WatchFrame>>[];
  final _rows = <String, List<WindowRow>>{};
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _start();
  }

  @override
  void didUpdateWidget(_StreamAttachmentWindows oldWidget) {
    super.didUpdateWidget(oldWidget);
    final switched = !identical(oldWidget.backend, widget.backend);
    if (!switched &&
        widget.ids.length == oldWidget.ids.length &&
        widget.ids.containsAll(oldWidget.ids)) {
      return;
    }
    _stop();
    if (switched) {
      _rows.clear();
    } else {
      _rows.removeWhere((id, _) => !widget.ids.contains(id));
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
    const pageLimit = 8;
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
          'a$i': {
            'projection': _attachmentsProjection,
            'prefix': [
              {r'$ref': group[i]},
            ],
            'window': {'kind': 'page', 'limit': pageLimit},
          },
      };
      void update(WatchFrame? frame) {
        if (gen != _generation) return;
        final results = frame?['results'];
        setState(() {
          for (var i = 0; i < group.length; i++) {
            final id = group[i];
            final page = results is Map ? results['a$i'] : null;
            final raw = page is Map ? page['rows'] : null;
            final next = <WindowRow>[];
            if (raw is List) {
              for (final item in raw) {
                if (item is! Map) continue;
                final value = item['value'];
                if (value is! Map) continue;
                if (refIdOf(value['subject']) != id) continue;
                if (refIdOf(value['id']) == null) continue;
                next.add(
                  WindowRow(
                    key: item['key'] is String
                        ? item['key'] as String
                        : '$id/${next.length}',
                    value: value,
                  ),
                );
              }
            }
            if (next.isEmpty) {
              _rows.remove(id);
            } else {
              _rows[id] = next;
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
  Widget build(BuildContext context) => widget.builder(_rows);
}

String? _sourceLabel(Map<String, dynamic>? cover) {
  if (cover == null) return null;
  final traits = _traitValues(cover['traits']);
  return _firstLine(traits['std/Titled@1']?['title']) ??
      _firstLine(traits['std/HasText@1']?['body']) ??
      _firstLine(cover['excerpt']);
}

/// Stream rows are recognized by shape, never by projection or schema name:
/// typed target `id`, typed `context`, integer `at_ms`, and a traits map.
bool _isStreamRow(Object? value) {
  if (value is! Map) return false;
  return refIdOf(value['id']) != null &&
      refIdOf(value['context']) != null &&
      value['at_ms'] is int &&
      value['traits'] is Map;
}

String? _streamTargetId(Map row) => refIdOf(row['id']);

String? _streamContextId(Map row) => refIdOf(row['context']);

HostRowAction? _streamCheckAction(_ViewHost host, WindowRow row) {
  final map = row.value;
  if (map is! Map) return null;
  final id = _streamTargetId(map);
  final done = _traitValues(map['traits'])['std/Checkable@1']?['done'];
  final backend = host.backend;
  if (id == null ||
      done is! bool ||
      backend == null ||
      host.ancestors.contains(id)) {
    return null;
  }
  return (
    entityId: id,
    quickLabel: done ? '重新打开' : '标记完成',
    moveTo: (next) async {
      if (next is! bool) return;
      await backend.callEntity(id, 'std/Checkable@1', 'set_done', {
        'done': next,
      });
    },
  );
}

/// Chrome around a stream row: link-backs, one actions menu, live attachments.
class _StreamRowChrome extends StatelessWidget {
  const _StreamRowChrome({
    required this.host,
    required this.row,
    required this.attachments,
    required this.child,
  });

  final _ViewHost host;
  final Map row;
  final List<WindowRow> attachments;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final entityId = _streamTargetId(row);
    final contextId = _streamContextId(row);
    final backend = host.backend;
    final links = <Widget>[
      for (final (key, label) in const [
        ('previous', '上一条'),
        ('source', '关联资料'),
        ('subject', '来源'),
      ])
        if (refIdOf(row[key]) case final id?)
          SynapButton(
            label: label,
            icon: Icons.link_rounded,
            kind: SynapButtonKind.ghost,
            compact: true,
            onPressed: () => host.open(id),
          ),
    ];
    final renderer = _ProjectionRowRenderer(
      host: host,
      projection: 'std/attachments',
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(child: child),
            if (backend != null && entityId != null && contextId != null)
              SynapIconButton(
                icon: Icons.more_horiz_rounded,
                tooltip: '记录操作',
                onPressed: () async {
                  await showSceneRowActions(
                    context,
                    backend: backend,
                    contextId: contextId,
                    entityId: entityId,
                    workspace: _LiveWorkspaceScope.maybeOf(context),
                  );
                },
              ),
          ],
        ),
        if (links.isNotEmpty) ...[
          const SizedBox(height: 4),
          Wrap(spacing: 6, runSpacing: 4, children: links),
        ],
        if (attachments.isNotEmpty) ...[
          const SizedBox(height: 6),
          HostContainer(
            embedded: true,
            lens: HostLens.row,
            rows: attachments,
            buildRow: (item, density) => renderer.build(item, Density.row),
          ),
        ],
        if (attachments.length >= 8)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text('还有更多挂载', style: t.textStyle(SynapTextRole.caption)),
          ),
      ],
    );
  }
}

class _MemberRowChrome extends StatelessWidget {
  const _MemberRowChrome({
    required this.host,
    required this.row,
    required this.child,
  });

  final _ViewHost host;
  final Map row;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final entityId = refIdOf(row['id']);
    final contextId = refIdOf(row['context']);
    final backend = host.backend;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: child),
        if (backend != null && entityId != null && contextId != null)
          SynapIconButton(
            icon: Icons.more_horiz_rounded,
            tooltip: '记录操作',
            onPressed: () async {
              await showSceneRowActions(
                context,
                backend: backend,
                contextId: contextId,
                entityId: entityId,
                workspace: _LiveWorkspaceScope.maybeOf(context),
              );
            },
          ),
      ],
    );
  }
}
