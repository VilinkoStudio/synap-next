part of '../live_host_views.dart';

bool _canWriteRecord(Map entity) =>
    entity['deleted'] != true &&
    entity['error'] == null &&
    entity['heads'] == 1 &&
    entity['writable'] != false &&
    entity['stale'] != true;

/// Scoped to one loaded source. Changing vault, draft, catalog or source
/// disposes both the window and the authority of outstanding dialog callbacks.
class _RecordUses extends StatefulWidget {
  const _RecordUses({
    required super.key,
    required this.host,
    required this.backend,
    required this.sourceId,
    required this.source,
    required this.traits,
    required this.catalog,
    required this.writable,
    required this.selection,
    required this.onOpenEntity,
  });

  final _ViewHost host;
  final SynapBackend backend;
  final String sourceId;
  final Map<String, dynamic> source;
  final Map<String, dynamic> traits;
  final Map<String, dynamic>? catalog;
  final bool writable;
  final String Function() selection;
  final ValueChanged<String> onOpenEntity;

  @override
  State<_RecordUses> createState() => _RecordUsesState();
}

class _RecordUsesState extends State<_RecordUses> {
  RangeStore? _uses;
  bool _busy = false;
  String? _lastCreated;

  @override
  void initState() {
    super.initState();
    final projections = widget.catalog?['projections'];
    if (projections is List &&
        projections.any((p) => p is Map && p['name'] == 'std/attachments')) {
      _uses = RangeStore(
        backend: widget.backend,
        projection: 'std/attachments',
        prefix: [
          {r'$ref': widget.sourceId},
        ],
      )..start();
    }
  }

  @override
  void dispose() {
    _uses?.dispose();
    super.dispose();
  }

  List<RecordEntry> _entries(Map<String, dynamic> traits) => recordEntries(
    widget.catalog,
    Map.of(traits)..removeWhere((_, v) => v is Map && v.containsKey('error')),
  );

  Future<void> _run(Future<void> Function() action) async {
    if (_busy || !widget.writable) return;
    setState(() => _busy = true);
    try {
      await action();
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('操作失败：$e')));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _checkSource({RecordEntry? entry}) async {
    if (!mounted || !widget.writable) throw StateError('来源已切换或只读');
    final current = await widget.backend.getEntity(widget.sourceId);
    if (!mounted ||
        !widget.writable ||
        !_canWriteRecord(current) ||
        current['schema'] != widget.source['schema'] ||
        current['id'] != widget.sourceId) {
      throw StateError('来源已变化或只读，请重新打开记录');
    }
    if (entry != null) {
      final traits = current['traits'];
      if (traits is! Map ||
          !_entries(
            traits.cast<String, dynamic>(),
          ).any((candidate) => candidate.schema == entry.schema)) {
        throw StateError('来源已不符合这个用途的要求');
      }
    }
    final history = widget.source['history'];
    final latest = current['history'];
    if (history is List &&
        history.isNotEmpty &&
        history.first is Map &&
        (latest is! List ||
            latest.isEmpty ||
            latest.first['block'] != history.first['block'])) {
      throw StateError('来源已更新，请重新打开记录');
    }
  }

  Future<void> _create(RecordEntry entry) => _run(() async {
    final backend = widget.backend;
    final selection = widget.selection();
    final types = await entry.parameters(backend);
    if (!mounted || !widget.writable) return;

    Future<String> submit(Map<String, dynamic> values) async {
      await _checkSource(entry: entry);
      return entry.create(backend, widget.sourceId, values);
    }

    final id = types.isEmpty
        ? await submit({})
        : await openEntryForm(
            context,
            backend,
            label: entry.label,
            schema: entry.schema,
            parameters: types,
            prefill: entry.prefill,
            selection: selection,
            create: submit,
          );
    if (id == null || !mounted) return;
    // A healthy window shows the new row. Keep the result reachable even
    // when this entry doesn't provide an attachment or the window is offline.
    final store = _uses;
    if (entry.provides == null ||
        store == null ||
        store.disconnected ||
        store.error != null) {
      setState(() => _lastCreated = id);
    }
  });

  // Explicit extension implementations can be read-only. Component methods
  // don't have separate implementation rows; the backend enforces dispatch.
  bool _allows(Map row, String trait, String method) {
    final impls = widget.catalog?['implementations'];
    if (impls is List) {
      for (final impl in impls.whereType<Map>()) {
        if (impl['schema'] == row['schema'] && impl['trait'] == trait) {
          final methods = impl['methods'];
          return methods is List && methods.contains(method);
        }
      }
    }
    return true;
  }

  Future<void> _validate(
    WindowRow row,
    String id,
    String trait,
    String method,
  ) async {
    if (!widget.writable || !_allows(row.value, trait, method)) {
      throw StateError('用途只读');
    }
    await _checkSource();
    if (!mounted) throw StateError('来源已切换');
    final backend = widget.backend;
    final target = await backend.getEntity(id);
    if (!mounted) throw StateError('来源已切换');
    final store = _uses!;
    final traits = target['traits'];
    final attached = traits is Map ? traits['std/AttachedTo@1'] : null;
    final check = traits is Map ? traits['std/Checkable@1'] : null;
    if (!widget.writable ||
        store.disconnected ||
        store.error != null ||
        !store.rows.contains(row) ||
        !_canWriteRecord(target) ||
        target['id'] != id ||
        target['schema'] != row.value['schema'] ||
        attached is! Map ||
        refIdOf(attached['subject']) != widget.sourceId ||
        !_traitValues(traits).containsKey(trait) ||
        (trait == 'std/Checkable@1' &&
            (check is! Map || check['done'] != row.value['done']))) {
      throw StateError('用途已变化或只读，请刷新后重试');
    }
  }

  Future<void> _change(WindowRow row, String id, {bool? done}) =>
      _run(() async {
        final trait = done == null ? 'std/AttachedTo@1' : 'std/Checkable@1';
        final method = done == null ? 'detach' : 'set_done';
        await _validate(row, id, trait, method);
        if (mounted) {
          await widget.backend.callEntity(id, trait, method, {
            'done': ?done,
          });
        }
      });

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final store = _uses;
    final entries = widget.writable
        ? _entries(widget.traits)
        : const <RecordEntry>[];
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          TextFieldTapRegion(
            child: Wrap(
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text('用途', style: t.sectionLabelStyle),
                for (final entry in entries)
                  SynapButton(
                    compact: true,
                    icon: Icons.add_rounded,
                    label: entry.label,
                    onPressed: _busy ? null : () => _create(entry),
                  ),
                if (_busy)
                  Text('处理中…', style: t.textStyle(SynapTextRole.caption)),
              ],
            ),
          ),
          if (store == null) ...[
            Text('当前目录无法列出挂载用途', style: t.textStyle(SynapTextRole.caption)),
            if (_lastCreated case final String id) _openCreated(id),
          ] else
            ListenableBuilder(
              listenable: store,
              builder: (context, _) => _window(context, store),
            ),
        ],
      ),
    );
  }

  Widget _openCreated(String id) => TextButton.icon(
    onPressed: () => widget.onOpenEntity(id),
    icon: const Icon(Icons.open_in_new, size: 16),
    label: const Text('查看刚创建的记录'),
  );

  Widget _window(BuildContext context, RangeStore store) {
    final t = SynapTokens.of(context);
    final error = store.error ?? (store.disconnected ? '连接已断开' : null);
    final enabled = error == null && widget.writable && !_busy;
    final renderer = _ProjectionRowRenderer(
      host: widget.host,
      projection: store.projection,
    );
    final rows = store.rows.where((row) {
      final value = row.value;
      return value is Map &&
          refIdOf(value['subject']) == widget.sourceId &&
          refIdOf(value['id']) != null;
    }).toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (error != null)
          Row(
            children: [
              Expanded(
                child: Text(
                  '用途列表不可用：$error',
                  style: t.textStyle(SynapTextRole.caption),
                ),
              ),
              SynapButton(label: '重试', compact: true, onPressed: store.refresh),
            ],
          )
        else if (store.loading)
          Text('正在读取用途…', style: t.textStyle(SynapTextRole.caption)),
        if (error == null &&
            store.rows.length >= store.trimTo &&
            store.canLoadBefore)
          SynapButton(
            label: '查看之前的用途',
            compact: true,
            onPressed: store.loadBefore,
          ),
        if (_lastCreated case final String id)
          if (!store.rows.any(
            (r) => r.value is Map && refIdOf(r.value['id']) == id,
          ))
            _openCreated(id),
        if (rows.isNotEmpty) ...[
          const SizedBox(height: 10),
          HostContainer(
            key: ObjectKey(store),
            embedded: true,
            lens: HostLens.row,
            rows: rows,
            buildRow: (row, density) => _row(renderer, row, density, enabled),
          ),
        ],
        if (store.hasMore && error == null)
          SynapButton(
            label: '更多用途',
            compact: true,
            onPressed: store.loadingMore ? null : store.loadMore,
          ),
      ],
    );
  }

  Widget _row(
    _ProjectionRowRenderer renderer,
    WindowRow row,
    Density density,
    bool enabled,
  ) {
    final value = row.value as Map;
    final id = refIdOf(value['id'])!;
    final done = value['done'];
    final writable =
        enabled &&
        value['deleted'] != true &&
        value['writable'] != false &&
        value['stale'] != true &&
        value['error'] == null &&
        (value['heads'] ?? 1) == 1;
    return renderer.build(
      row,
      density,
      beforeCall: (trait, method) async {
        if (!writable || _busy) throw StateError('用途只读');
        await _validate(row, id, trait, method);
      },
      lead: done is bool
          ? Semantics(
              label: done ? '重新打开' : '标记完成',
              checked: done,
              child: SynapCheckbox(
                value: done,
                onChanged:
                    writable && _allows(value, 'std/Checkable@1', 'set_done')
                    ? (next) => _change(row, id, done: next)
                    : null,
              ),
            )
          : null,
      trail: SynapIconButton(
        icon: Icons.link_off_rounded,
        tooltip: '解除挂载',
        onPressed: writable && _allows(value, 'std/AttachedTo@1', 'detach')
            ? () => _change(row, id)
            : null,
      ),
    );
  }
}
