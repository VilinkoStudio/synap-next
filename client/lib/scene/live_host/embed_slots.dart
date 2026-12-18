part of '../live_host_views.dart';

/// Only explicit ui.embed reads a single entity. Rows never use this path.
class _LiveEmbeddedEntity extends StatefulWidget {
  const _LiveEmbeddedEntity({
    required super.key,
    required this.host,
    required this.ref,
    required this.density,
  });
  final _ViewHost host;
  final String ref;
  final Density density;

  @override
  State<_LiveEmbeddedEntity> createState() => _LiveEmbeddedEntityState();
}

class _LiveEmbeddedEntityState extends State<_LiveEmbeddedEntity> {
  late final _entity = widget.host.backend!.getEntity(widget.ref);

  @override
  Widget build(BuildContext context) => FutureBuilder<Map<String, dynamic>>(
    future: _entity,
    builder: (context, snapshot) {
      final entity = snapshot.data;
      final id = widget.ref;
      if (entity == null ||
          entity['deleted'] == true ||
          entity['error'] != null) {
        return SynapFrame(
          density: widget.density,
          title: snapshot.connectionState == ConnectionState.waiting
              ? '正在读取记录…'
              : '嵌入记录不可用',
          onTap: () => widget.host.open(id),
        );
      }
      return _ProjectionRowRenderer(host: widget.host, projection: null).build(
        WindowRow(
          key: id,
          value: {
            'id': {r'$ref': id},
            'schema': entity['schema'],
            'traits': entity['traits'],
          },
        ),
        widget.density,
      );
    },
  );
}

/// ============================================================================
/// `ui.container` 的宿主入口：RangeStore 实时窗口 + 下一档密度递归渲染。
/// ============================================================================
class _LiveContainerSlot extends StatefulWidget {
  const _LiveContainerSlot({
    required this.host,
    required this.projection,
    required this.itemDensity,
    this.lens,
    this.prefix,
    this.preview = false,
    this.header,
  });
  final _ViewHost host;
  final String projection;
  final Density itemDensity;
  final String? lens;
  final List<Object?>? prefix;
  final bool preview;
  final Widget Function(BuildContext context, int count, bool partial)? header;

  @override
  State<_LiveContainerSlot> createState() => _LiveContainerSlotState();
}

class _LiveContainerSlotState extends State<_LiveContainerSlot> {
  late RangeStore _store;
  HostLens? _override;

  @override
  void initState() {
    super.initState();
    _start();
  }

  void _start() {
    _store =
        RangeStore(
            backend: widget.host.backend!,
            projection: widget.projection,
            prefix: widget.prefix,
            pageSize: widget.preview ? 12 : 32,
          )
          ..addListener(_onChanged)
          ..start();
  }

  @override
  void didUpdateWidget(_LiveContainerSlot oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.host.backend != widget.host.backend ||
        oldWidget.projection != widget.projection ||
        oldWidget.preview != widget.preview ||
        !sameKeyPrefix(oldWidget.prefix, widget.prefix)) {
      _store.dispose();
      _start();
      _override = null;
    }
    if (oldWidget.lens != widget.lens) _override = null;
  }

  void _onChanged() => setState(() {});

  @override
  void dispose() {
    _store.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final rows = _store.rows;
    final canLoadEarlier = rows.length >= _store.trimTo && _store.canLoadBefore;
    final lens = _override ?? HostLens.parse(widget.lens);
    final Widget body;
    if (_store.error != null || (_store.disconnected && rows.isEmpty)) {
      body = SynapButton(
        label: '集合不可用，重试',
        compact: true,
        onPressed: _store.refresh,
      );
    } else if (rows.isEmpty && (_store.loading || lens != HostLens.kanban)) {
      body = Text(
        _store.loading ? '集合加载中…' : '集合暂无记录',
        style: SynapTokens.of(context).textStyle(SynapTextRole.caption),
      );
    } else {
      body = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (!widget.preview && canLoadEarlier)
            SynapButton(
              label: '查看之前的记录',
              compact: true,
              onPressed: _store.loadBefore,
            ),
          _ProjectionRows(
            host: widget.host,
            projection: widget.projection,
            storeKey: ObjectKey(_store),
            embedded: true,
            lens: lens,
            rows: rows,
            preview: widget.preview,
            itemDensity: _override == null ? widget.itemDensity : null,
            onLensChanged: (lens) => setState(() => _override = lens),
          ),
          if (!widget.preview && _store.hasMore)
            SynapButton(
              label: '更多记录',
              compact: true,
              onPressed: _store.loadingMore ? null : _store.loadMore,
            ),
        ],
      );
    }
    final header = widget.header;
    if (header == null) return body;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        header(context, rows.length, _store.hasMore || canLoadEarlier),
        const SizedBox(height: 8),
        body,
      ],
    );
  }
}
