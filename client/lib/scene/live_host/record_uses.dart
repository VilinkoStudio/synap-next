part of '../live_host_views.dart';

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
    if (widget.host.publishes(_attachmentsProjection)) {
      _uses = RangeStore(
        backend: widget.backend,
        projection: _attachmentsProjection,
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

  bool get _current => mounted && widget.host.isCurrent();

  Future<void> _run(Future<void> Function() action) async {
    if (!_current || _busy || !widget.writable) return;
    setState(() => _busy = true);
    try {
      await action();
    } catch (e) {
      if (mounted && widget.host.isCurrent()) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('操作失败：$e')));
      }
    } finally {
      if (_current) setState(() => _busy = false);
    }
  }

  Future<void> _checkSource({RecordEntry? entry}) async {
    if (!_current || !widget.writable) throw StateError('来源已切换或只读');
    final current = await widget.backend.getEntity(widget.sourceId);
    if (!_current ||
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
    if (!mounted || !_current || !widget.writable) return;

    Future<String> submit(Map<String, dynamic> values) async {
      await _checkSource(entry: entry);
      if (!_current) throw StateError('来源已切换');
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
    if (id == null || !_current) return;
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
    if (!_current) throw StateError('来源已切换');
    final backend = widget.backend;
    final target = await backend.getEntity(id);
    if (!_current) throw StateError('来源已切换');
    final store = _uses!;
    final use = _Evidence.row(store.projection, row.value);
    // 行上的 subject 就是来源 A（见 _window 的筛选），这里连同 B 的能力、
    // 原值和状态一起核对；其余是只有用途列表才要求的窗口归属和类型。
    if (!widget.writable ||
        store.disconnected ||
        store.error != null ||
        !store.rows.contains(row) ||
        !_canWriteRecord(target) ||
        target['id'] != id ||
        target['schema'] != use.schema ||
        (trait == _checkable && use.fields?['done'] is! bool) ||
        _changedSince(use, target, trait) != null) {
      throw StateError('用途已变化或只读，请刷新后重试');
    }
  }

  Future<void> _change(WindowRow row, String id, {bool? done}) =>
      _run(() async {
        final trait = done == null ? _attachedTo : _checkable;
        final method = done == null ? 'detach' : 'set_done';
        await _validate(row, id, trait, method);
        if (_current) {
          await widget.backend.callEntity(id, trait, method, {'done': ?done});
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
      padding: const EdgeInsets.only(bottom: 20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          TextFieldTapRegion(
            child: Wrap(
              spacing: 4,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                const _SectionLabel('用途'),
                for (final entry in entries)
                  SynapButton(
                    compact: true,
                    kind: SynapButtonKind.ghost,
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
    final rows = store.rows
        .where((row) => _isUseOf(widget.sourceId, row.value))
        .toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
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
          const SizedBox(height: 4),
          HostContainer(
            key: ObjectKey(store),
            embedded: true,
            lens: HostLens.row,
            rows: rows,
            buildRow: (row, density) => _row(row, density, enabled),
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

  Widget _row(WindowRow row, Density density, bool enabled) {
    final use = _Evidence.row(_attachmentsProjection, row.value);
    final value = use.fields!;
    final id = use.id!;
    final done = value['done'];
    final writable = enabled && !_writeBlocked(value);
    return widget.host.present(
      use,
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
                onChanged: writable && _allows(value, _checkable, 'set_done')
                    ? (next) => _change(row, id, done: next)
                    : null,
              ),
            )
          : null,
      trail: SynapIconButton(
        icon: Icons.link_off_rounded,
        tooltip: '解除挂载',
        onPressed: writable && _allows(value, _attachedTo, 'detach')
            ? () => _change(row, id)
            : null,
      ),
    );
  }
}
