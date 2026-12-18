part of '../live_host_views.dart';

/// A branch, not a global visited set: siblings may render the same entity.
class _ViewHost {
  const _ViewHost({
    required this.backend,
    required this.matcher,
    required this.catalog,
    required this.open,
    this.depth = 0,
    this.ancestors = const {},
  });

  final SynapBackend? backend;
  final ViewMatcher matcher;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String> open;
  final int depth;
  final Set<String> ancestors;

  _ViewHost childrenOf(String? id) => _ViewHost(
    backend: backend,
    matcher: matcher,
    catalog: catalog,
    open: open,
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
    ViewTarget target,
    this.data, {
    this.pinned,
  }) : matches = host.backend == null
           ? const []
           : host.matcher.match(
               density: density,
               schema: target.schema,
               projection: target.projection,
               traits: target.traits,
               pinnedViewId: pinned,
             );

  final _ViewHost host;
  final Density density;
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
    VoidCallback? onTap,
  }) {
    final child = _slot('children');
    return SynapFrame(
      density: density,
      title: title,
      titleStrikethrough: done,
      titleBuilder: (fallback) => _slot('title', fallback)!,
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
  });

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

  @override
  Widget build(BuildContext context) {
    final shown = preview && rows.length > 12 ? rows.sublist(0, 12) : rows;
    return _ProjectionRowRenderer(
      host: host,
      projection: projection,
      pinnedViewId: pinnedViewId,
    ).container(
      key: storeKey,
      lens: lens,
      rows: shown,
      controller: controller,
      embedded: embedded,
      itemDensity: itemDensity,
      onLoadMore: onLoadMore,
      onLensChanged: onLensChanged,
    );
  }
}

Map<String, dynamic> _traitValues(Object? raw) => raw is Map
    ? {
        for (final entry in raw.entries)
          if (entry.key is String &&
              entry.value is Map &&
              !(entry.value as Map).containsKey('error'))
            entry.key as String: entry.value,
      }
    : const {};

/// These named projections explicitly map successful extracts to flat fields.
/// A similarly named field in an arbitrary row (including timeline) is not proof.
Map<String, dynamic> _coveredTraits(String? projection, Map row) {
  if (row['traits'] != null) return _traitValues(row['traits']);
  if (projection != 'std/attachments' && projection != workspaceTodos) {
    return const {};
  }
  final title = row['title'];
  return {
    if (title is String &&
        (projection == 'std/attachments' || title.isNotEmpty))
      'std/Titled@1': {'title': title},
    if (row['done'] is bool) 'std/Checkable@1': {'done': row['done']},
    if (refIdOf(row['subject']) != null)
      'std/AttachedTo@1': {'subject': row['subject']},
    if (row['tags'] is List) 'std/Tagged@1': {'tags': row['tags']},
  };
}

String? _firstLine(Object? value) {
  if (value is! String) return null;
  final text = value.trimLeft();
  if (text.isEmpty) return null;
  final preview = text.length <= 160
      ? text
      : String.fromCharCodes(text.runes.take(160));
  return LineSplitter.split(preview).first.trimRight();
}
