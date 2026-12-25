part of '../live_host_views.dart';

/// A branch, not a global visited set: siblings may render the same entity.
class _ViewHost {
  const _ViewHost({
    required this.backend,
    required this.matcher,
    required this.catalog,
    required this.open,
    required this.isCurrent,
    this.depth = 0,
    this.ancestors = const {},
  });

  final SynapBackend? backend;
  final ViewMatcher matcher;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String> open;

  /// 从这里发出的操作还算不算数，见 [_bindingOf]。
  final bool Function() isCurrent;
  final int depth;
  final Set<String> ancestors;

  bool publishes(String projection) => _publishes(catalog, projection);

  _ViewHost childrenOf(String? id) => _ViewHost(
    backend: backend,
    matcher: matcher,
    catalog: catalog,
    open: open,
    isCurrent: isCurrent,
    depth: depth + 1,
    ancestors: id == null ? ancestors : {...ancestors, id},
  );

  Widget link(String id, Density density) => SynapFrame(
    density: density,
    title: '打开已展开的记录',
    lead: const Icon(Icons.link_rounded, size: 16),
    onTap: () => open(id),
  );

  Widget embed(String id, Density density) => Builder(
    builder: (context) {
      return ancestors.contains(id)
          ? link(id, density)
          : _LiveEmbeddedEntity(
              key: ValueKey((ObjectKey(backend), id)),
              host: this,
              ref: id,
              density: density,
            );
    },
  );
}

/// The host resolves the density once. All slots use the same target and data.
class _ViewComposition {
  _ViewComposition(
    this.host,
    this.density,
    this.target, {
    this.pinned,
    Future<void> Function(String trait, String method)? beforeCall,
    Future<void> Function()? afterCall,
  }) : data = ViewData(
         entityId: target.id,
         row: target.projection == null ? null : target.fields,
         traits: target.traits,
         isCurrent: host.isCurrent,
         beforeCall: beforeCall,
         afterCall: afterCall,
       ),
       matches = host.backend == null
           ? const []
           : host.matcher.match(
               density: density,
               schema: target.schema,
               projection: target.projection,
               traits: target.capabilities,
               pinnedViewId: pinned,
             );

  final _ViewHost host;
  final Density density;
  final _Evidence target;
  final ViewData data;
  final String? pinned;
  final List<ViewMatch> matches;
  late final _ViewHost children = host.childrenOf(data.entityId);

  Widget? _slot(String name, [Widget? fallback]) {
    if (pinned == kDefaultFrameLens) return fallback;
    for (final match in matches) {
      if (match.meta.slot != name) continue;
      return DeclarativeViewSlot(
        backend: host.backend!,
        matcher: host.matcher,
        meta: match.meta,
        density: density,
        data: data,
        fallback: fallback ?? const SizedBox.shrink(),
        catalog: host.catalog,
        onOpenEntity: host.open,
        depth: host.depth,
        onEmbed: (ref, density) => children.embed(ref, density),
        onContainer: (projection, lens, itemDensity, prefix) =>
            _LiveContainerSlot(
              host: children,
              projection: projection,
              lens: lens,
              itemDensity: itemDensity,
              prefix: prefix,
              preview: density != Density.page,
            ),
      );
    }
    return fallback;
  }

  Widget root(Widget fallback) => _slot('root', fallback)!;

  Widget frame({
    required String title,
    Widget? lead,
    Widget? trail,
    List<Widget> meta = const [],
    Widget? body,
    List<Widget> figures = const [],
    Widget? content,
    bool done = false,
    bool flat = false,
    bool anchorTitle = false,
    Widget? stamp,
    VoidCallback? onTap,
  }) {
    final child = _slot('children');
    return SynapFrame(
      density: density,
      title: title,
      titleStrikethrough: done,
      flat: flat,
      stamp: stamp,
      titleBuilder: (fallback) {
        final titleWidget = _slot('title', fallback)!;
        return anchorTitle
            ? ScrolledTitleAnchor(child: titleWidget)
            : titleWidget;
      },
      lead: _slot('lead', lead),
      trail: _slot('trail', trail),
      onTap: onTap,
      meta: [?_slot('meta'), ...meta],
      figures: [?_slot('figures'), ...figures],
      body: _slot('body', body),
      media: _slot('media'),
      children: child == null
          ? content
          : content == null
          ? child
          : Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [child, const SizedBox(height: 12), content],
            ),
    );
  }
}

/// Both top-level projection pages and nested `ui.container` windows render
/// through this one widget; `preview` retains the bounded nested row cap.
class _ProjectionRows extends StatelessWidget {
  const _ProjectionRows({
    required this.host,
    required this.projection,
    required this.rows,
    required this.lens,
    required this.storeKey,
    this.pinnedViewId,
    this.controller,
    this.embedded = false,
    this.itemDensity,
    this.onLoadMore,
    this.onLensChanged,
    this.preview = false,
    this.header,
  });

  final Widget? header;
  final _ViewHost host;
  final String? projection;
  final List<WindowRow> rows;
  final HostLens lens;
  final Key storeKey;
  final String? pinnedViewId;
  final ScrollController? controller;
  final bool embedded;
  final Density? itemDensity;
  final VoidCallback? onLoadMore;
  final ValueChanged<HostLens>? onLensChanged;
  final bool preview;

  /// 成员行只有引用；时间线要按能力匹配视图时，行里也没有足够证据。
  /// 其他投影自己带出需要的值，不逐行补预览。
  bool _wantsOwnPreview(Density density) =>
      projection == _membersProjection ||
      (projection == 'sys/timeline' &&
          pinnedViewId != kDefaultFrameLens &&
          host.matcher.views.any(
            (v) =>
                (v.projection == null || v.projection == projection) &&
                v.supports(density) &&
                density.allows(v.slot) &&
                (v.traits.isNotEmpty || v.schema != null),
          ));

  /// 祖先只画回链，不需要读它。
  ///
  /// 没有可订阅的引用时也留着这一层：中途开始或不再需要预览，
  /// 不能让下面的列表重新挂载、丢掉滚动位置。
  Widget _windows<T>(
    _ReferenceSource<T> source,
    Iterable<String?> refs,
    Widget Function(Map<String, T>) builder,
  ) {
    final backend = host.backend;
    if (backend == null) return builder(<String, T>{});
    return _ReferenceWindows(
      backend: backend,
      source: source,
      refs: host.publishes(source.projection)
          ? (refs.nonNulls.toSet()..removeAll(host.ancestors))
          : const {},
      builder: builder,
    );
  }

  @override
  Widget build(BuildContext context) {
    final shown = preview && rows.length > 12 ? rows.sublist(0, 12) : rows;
    // 同一实体可以出现多次，按窗口行而不是实体 ID 复用这次构建的证据。
    final evidence = {
      for (final row in shown) row: _Evidence.row(projection, row.value),
    };
    final own = _wantsOwnPreview(itemDensity ?? lens.density);
    return _windows(
      _previews,
      evidence.values.map((row) => row.missingPreview(own: own)),
      (previews) => _windows(
        _attachments,
        evidence.values.map((row) => row.isStream ? row.id : null),
        (attached) => HostContainer(
          key: storeKey,
          lens: lens,
          header: header,
          rows: shown,
          controller: controller,
          embedded: embedded,
          itemDensity: itemDensity,
          onLoadMore: onLoadMore,
          onLensChanged: onLensChanged,
          rowAction: (row, field) => _rowAction(host, evidence[row]!, field),
          buildRow: (row, density) => host.present(
            evidence[row]!.withPreviews(previews),
            density,
            pinned: pinnedViewId,
            attached: attached,
          ),
        ),
      ),
    );
  }
}

bool _publishes(Map<String, dynamic>? catalog, String projection) {
  final projections = catalog?['projections'];
  return projections is List &&
      projections.any((p) => p is Map && p['name'] == projection);
}
