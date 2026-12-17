part of '../declarative_view.dart';

/// 宿主已按密度和目标选好候选。加载中或取不到 AST 时保留默认部件。
class DeclarativeViewSlot extends StatelessWidget {
  const DeclarativeViewSlot({
    super.key,
    required this.backend,
    required this.matcher,
    required this.meta,
    required this.density,
    required this.data,
    required this.fallback,
    this.catalog,
    this.onOpenEntity,
    this.onEmbed,
    this.onContainer,
    this.depth = 0,
  });

  final SynapBackend backend;
  final ViewMatcher matcher;
  final ViewMeta meta;
  final Density density;
  final ViewData data;
  final Widget fallback;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String>? onOpenEntity;
  final Widget Function(String ref, Density density)? onEmbed;
  final Widget Function(
    String projection,
    String? lens,
    Density itemDensity,
    List<Object?>? prefix,
  )?
  onContainer;
  final int depth;

  @override
  Widget build(BuildContext context) => FutureBuilder<Map<String, dynamic>?>(
    // A previous target's AST must never render against the new data.
    key: ValueKey((
      ObjectKey(backend),
      ObjectKey(matcher),
      meta,
      data.entityId,
    )),
    future: matcher.loadAst(backend, meta),
    builder: (context, snapshot) {
      final ast = snapshot.data;
      if (ast == null) return fallback;
      return DeclarativeViewRenderer(
        backend: backend,
        ast: ast,
        data: data,
        density: density,
        catalog: catalog,
        onOpenEntity: onOpenEntity,
        onEmbed: onEmbed,
        onContainer: onContainer,
        depth: depth,
      );
    },
  );
}
