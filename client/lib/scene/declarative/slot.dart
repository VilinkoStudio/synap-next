part of '../declarative_view.dart';

/// 槽位接管：先按匹配器取最高特异性候选，再按需加载 AST；没有候选、
/// 加载中或拉取失败时无缝渲染调用方的 011 默认兜底。
class DeclarativeViewSlot extends StatefulWidget {
  const DeclarativeViewSlot({
    super.key,
    required this.backend,
    required this.matcher,
    required this.slot,
    required this.density,
    required this.target,
    required this.data,
    required this.fallback,
    this.pinnedViewId,
    this.catalog,
    this.onOpenEntity,
    this.onEmbed,
    this.onContainer,
    this.depth = 0,
  });

  final SynapBackend backend;
  final ViewMatcher matcher;
  final String slot;
  final Density density;
  final ViewTarget target;
  final ViewData data;
  final Widget fallback;
  final String? pinnedViewId;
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
  State<DeclarativeViewSlot> createState() => _DeclarativeViewSlotState();
}

class _DeclarativeViewSlotState extends State<DeclarativeViewSlot> {
  ViewMatch? _match;
  Map<String, dynamic>? _ast;
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _resolve();
  }

  @override
  void didUpdateWidget(DeclarativeViewSlot oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.matcher != widget.matcher ||
        oldWidget.slot != widget.slot ||
        oldWidget.density != widget.density ||
        oldWidget.target != widget.target ||
        oldWidget.pinnedViewId != widget.pinnedViewId) {
      _resolve();
    }
  }

  Future<void> _resolve() async {
    final generation = ++_generation;
    final matches = widget.matcher.match(
      slot: widget.slot,
      density: widget.density,
      schema: widget.target.schema,
      projection: widget.target.projection,
      traits: widget.target.traits,
      pinnedViewId: widget.pinnedViewId,
    );
    if (matches.isEmpty) {
      if (!mounted || generation != _generation) return;
      setState(() {
        _match = null;
        _ast = null;
      });
      return;
    }
    final match = matches.first;
    final ast = await widget.matcher.loadAst(widget.backend, match.meta);
    if (!mounted || generation != _generation) return;
    setState(() {
      _match = match;
      _ast = ast;
    });
  }

  @override
  Widget build(BuildContext context) {
    final ast = _ast;
    final match = _match;
    if (ast == null || match == null) return widget.fallback;
    return DeclarativeViewRenderer(
      backend: widget.backend,
      ast: ast,
      data: widget.data,
      density: widget.density,
      catalog: widget.catalog,
      onOpenEntity: widget.onOpenEntity,
      onEmbed: widget.onEmbed,
      onContainer: widget.onContainer,
      depth: widget.depth,
    );
  }
}
