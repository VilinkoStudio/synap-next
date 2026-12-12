part of '../live_host_views.dart';

/// ============================================================================
/// `ui.embed` 的宿主入口：按同一匹配器取目标实体的 `root` 槽，带递归深度。
/// ============================================================================
class _LiveEmbeddedEntity extends StatefulWidget {
  const _LiveEmbeddedEntity({
    required this.backend,
    required this.matcher,
    required this.ref,
    required this.density,
    required this.onOpenEntity,
    this.catalog,
    this.depth = 1,
  });

  final SynapBackend backend;
  final ViewMatcher matcher;
  final String ref;
  final Density density;
  final ValueChanged<String> onOpenEntity;
  final Map<String, dynamic>? catalog;
  final int depth;

  @override
  State<_LiveEmbeddedEntity> createState() => _LiveEmbeddedEntityState();
}

class _LiveEmbeddedEntityState extends State<_LiveEmbeddedEntity> {
  Map<String, dynamic>? _entity;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void didUpdateWidget(_LiveEmbeddedEntity oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.ref != widget.ref) {
      _entity = null;
      _error = null;
      _load();
    }
  }

  Future<void> _load() async {
    try {
      final entity = await widget.backend.getEntity(widget.ref);
      if (mounted) setState(() => _entity = entity);
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    }
  }

  Widget _fallbackFrame() {
    final t = SynapTokens.of(context);
    return SynapFrame(
      density: widget.density,
      lead: Icon(Icons.link_rounded, size: 16, color: t.textMuted),
      title: _error == null ? widget.ref : '无法加载嵌入记录',
      meta: _error == null
          ? const <Widget>[]
          : [
              Text(
                _error!,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: t.textStyle(SynapTextRole.caption),
              ),
            ],
      onTap: () => widget.onOpenEntity(widget.ref),
    );
  }

  Widget _embedded(String ref, Density density) => _LiveEmbeddedEntity(
    backend: widget.backend,
    matcher: widget.matcher,
    ref: ref,
    density: density,
    catalog: widget.catalog,
    onOpenEntity: widget.onOpenEntity,
    depth: widget.depth + 1,
  );

  Widget _container(
    String projection,
    String? lens,
    Density itemDensity,
    List<Object?>? prefix,
  ) => _LiveContainerSlot(
    backend: widget.backend,
    matcher: widget.matcher,
    projection: projection,
    lens: lens,
    prefix: prefix,
    itemDensity: itemDensity,
    catalog: widget.catalog,
    onOpenEntity: widget.onOpenEntity,
    depth: widget.depth + 1,
  );

  @override
  Widget build(BuildContext context) {
    final entity = _entity;
    if (entity == null) return _fallbackFrame();
    final traits = (entity['traits'] as Map? ?? const {}).map(
      (k, v) => MapEntry('$k', v),
    );
    final target = ViewTarget(
      id: widget.ref,
      schema: entity['schema'] is String ? entity['schema'] as String : null,
      traits: traits.keys.toList(),
    );
    return DeclarativeViewSlot(
      backend: widget.backend,
      matcher: widget.matcher,
      slot: 'root',
      density: widget.density,
      target: target,
      data: ViewData(entityId: widget.ref, traits: traits),
      fallback: _fallbackFrame(),
      catalog: widget.catalog,
      onOpenEntity: widget.onOpenEntity,
      onEmbed: _embedded,
      onContainer: _container,
      depth: widget.depth,
    );
  }
}

/// 前缀窗口是查询身份的一部分：分量不同就必须重建 RangeStore。
bool _samePrefix(List<Object?>? a, List<Object?>? b) {
  if (identical(a, b)) return true;
  if (a == null || b == null || a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    if (a[i] != b[i]) return false;
  }
  return true;
}

/// ============================================================================
/// `ui.container` 的宿主入口：RangeStore 实时窗口 + 下一档密度递归渲染。
/// ============================================================================
class _LiveContainerSlot extends StatefulWidget {
  const _LiveContainerSlot({
    required this.backend,
    required this.matcher,
    required this.projection,
    required this.itemDensity,
    required this.onOpenEntity,
    this.lens,
    this.prefix,
    this.catalog,
    this.depth = 1,
  });

  final SynapBackend backend;
  final ViewMatcher matcher;
  final String projection;
  final String? lens;

  /// `ui.container.key_prefix` 求值后的查询前缀；`null`/空表示整条投影。
  final List<Object?>? prefix;
  final Density itemDensity;
  final ValueChanged<String> onOpenEntity;
  final Map<String, dynamic>? catalog;
  final int depth;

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
            backend: widget.backend,
            projection: widget.projection,
            prefix: widget.prefix,
            pageSize: 20,
            maxRows: 40,
            trimTo: 20,
          )
          ..addListener(_onChanged)
          ..start();
  }

  @override
  void didUpdateWidget(_LiveContainerSlot oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.backend != widget.backend ||
        oldWidget.projection != widget.projection ||
        !_samePrefix(oldWidget.prefix, widget.prefix)) {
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
    final lens = _override ?? HostLens.parse(widget.lens);
    if (rows.isEmpty && (_store.loading || lens != HostLens.kanban)) {
      return Text(
        _store.loading ? '集合加载中…' : '集合暂无记录',
        style: SynapTokens.of(context).textStyle(SynapTextRole.caption),
      );
    }
    final renderer = _ProjectionRowRenderer(
      backend: widget.backend,
      projection: widget.projection,
      catalog: widget.catalog,
      onOpenEntity: widget.onOpenEntity,
      depth: widget.depth,
    );
    return HostContainer(
      key: ObjectKey(_store),
      embedded: true,
      lens: lens,
      rows: rows.take(12).toList(),
      itemDensity: _override == null ? widget.itemDensity : null,
      onLensChanged: (lens) => setState(() => _override = lens),
      rowAction: renderer.action,
      buildRow: (row, density) =>
          renderer._buildRowFrame(row, density, widget.matcher),
    );
  }
}
