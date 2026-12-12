part of '../live_host_views.dart';

/// ============================================================================
/// 2. 任意投影视图：RangeStore 实时窗口 + 零插件 SynapFrame(row / card) 渲染
/// ============================================================================
class LiveProjectionView extends StatefulWidget {
  const LiveProjectionView({
    super.key,
    this.store,
    this.page,
    this.previewBackend,
    this.previewCatalog,
    this.onOpenEntity,
    this.showHeading = true,
    this.onLensChanged,
    required this.session,
    required this.projection,
    required this.lens,
  });

  final RangeStore? store;
  final WorkspacePage? page;
  final SynapBackend? previewBackend;
  final Map<String, dynamic>? previewCatalog;
  final ValueChanged<String>? onOpenEntity;
  final bool showHeading;
  final ValueChanged<String>? onLensChanged;
  final LiveSessionController session;
  final String projection;
  final String lens;

  @override
  State<LiveProjectionView> createState() => _LiveProjectionViewState();
}

class _LiveProjectionViewState extends State<LiveProjectionView> {
  final ScrollController _scroll = ScrollController();
  ViewMatcher? _matcher;
  Map<String, dynamic>? _catalogRef;
  final _choice = SavedViewChoice();
  String? get _pinnedViewId => _choice.value ?? widget.page?.viewId;
  void _choiceChanged() => setState(() {});

  @override
  void initState() {
    super.initState();
    _bindChoice();
    _choice.addListener(_choiceChanged);
    _scroll.addListener(_onScroll);
  }

  void _bindChoice() => _choice.bind(
    widget.previewBackend == null &&
            widget.session.projections.contains(
              'synap.settings/view_preferences',
            )
        ? widget.session.backend
        : null,
    'projection/${widget.page?.id ?? widget.projection}',
  );

  @override
  void didUpdateWidget(LiveProjectionView oldWidget) {
    super.didUpdateWidget(oldWidget);
    _bindChoice();
    if (oldWidget.projection != widget.projection) {
      _matcher = null;
      _catalogRef = null;
    }
  }

  @override
  void dispose() {
    _choice.dispose();
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    super.dispose();
  }

  void _onScroll() {
    final s = widget.store ?? widget.session.store;
    if (s == null || s.loadingMore || !_scroll.hasClients) return;
    if (s.hasMore && _scroll.position.extentAfter < 600) s.loadMore();
    if (s.canLoadBefore && _scroll.position.extentBefore < 300) s.loadBefore();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final store = widget.store ?? widget.session.store;
    final allRows = store?.rows ?? const <WindowRow>[];
    final todayOnly =
        widget.page?.window == 'today' && widget.projection == 'sys/timeline';
    final rows = todayOnly
        ? [
            for (final row in allRows)
              if (row.value is Map && isRowToday(row.value as Map)) row,
          ]
        : allRows;
    final lens = HostLens.parse(widget.lens);

    final catalog = (widget.previewCatalog ?? widget.session.catalog);
    if (_catalogRef != catalog) {
      _catalogRef = catalog;
      _matcher = ViewMatcher.fromCatalog(catalog);
    }
    final matcher = _matcher ?? ViewMatcher.fromCatalog(catalog);
    final renderer = _ProjectionRowRenderer(
      backend: widget.previewBackend ?? widget.session.backend,
      catalog: catalog,
      projection: widget.projection,
      onOpenEntity: widget.onOpenEntity ?? widget.session.openEntity,
      pinnedViewId: _pinnedViewId,
    );
    final lensDensity = lens.density;
    final lensMatches = matcher.match(
      slot: 'root',
      density: lensDensity,
      projection: widget.projection,
    );

    return LayoutBuilder(
      builder: (context, constraints) {
        final hPad = constraints.maxWidth < SynapBreakpoints.padding
            ? 16.0
            : 32.0;
        final maxWidth = lensDensity == Density.card ? 1120.0 : 820.0;

        return Column(
          children: [
            // 顶部投影状态与刷新条
            Padding(
              padding: EdgeInsets.fromLTRB(hPad, 20, hPad, 10),
              child: Center(
                child: ConstrainedBox(
                  constraints: BoxConstraints(maxWidth: maxWidth),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                if (widget.showHeading)
                                  Text(
                                    widget.page?.title ?? widget.projection,
                                    style: t.pageTitleStyle,
                                  ),
                                const SizedBox(height: 4),
                                Text(
                                  '已加载 ${rows.length} 条',
                                  style: t.textStyle(SynapTextRole.caption),
                                ),
                              ],
                            ),
                          ),
                          if (store?.disconnected == true) ...[
                            SynapButton(
                              label: '重连',
                              icon: Icons.sync_problem_rounded,
                              kind: SynapButtonKind.danger,
                              compact: true,
                              onPressed: store?.reconnect,
                            ),
                            const SizedBox(width: 6),
                          ],
                          SynapIconButton(
                            icon: Icons.refresh_rounded,
                            tooltip: '刷新窗口',
                            onPressed: store?.refresh,
                          ),
                          if (lensMatches.isNotEmpty) ...[
                            const SizedBox(width: 6),
                            _LensMenu(
                              matches: lensMatches,
                              pinnedViewId: _pinnedViewId,
                              onPick: _choice.select,
                            ),
                          ],
                        ],
                      ),
                      if (store?.error != null) ...[
                        const SizedBox(height: 8),
                        SynapBadge(
                          label: '读取/订阅异常：${store!.error}',
                          tone: SynapTone.danger,
                        ),
                      ],
                    ],
                  ),
                ),
              ),
            ),

            // 投影行内容区
            Expanded(
              child: store == null || (store.loading && rows.isEmpty)
                  ? Center(
                      child: CircularProgressIndicator(
                        strokeWidth: 2.5,
                        color: t.accent,
                      ),
                    )
                  : rows.isEmpty && lens != HostLens.kanban
                  ? Center(
                      child: Padding(
                        padding: const EdgeInsets.all(24),
                        child: Text(
                          todayOnly ? '今天还没有记录' : '该投影当前没有记录',
                          style: t.textStyle(SynapTextRole.subtitle),
                        ),
                      ),
                    )
                  : Center(
                      child: ConstrainedBox(
                        constraints: BoxConstraints(maxWidth: maxWidth),
                        child: HostContainer(
                          key: ObjectKey(store),
                          lens: lens,
                          rows: rows,
                          controller: _scroll,
                          onLoadMore: store.hasMore ? store.loadMore : null,
                          onLensChanged: (lens) =>
                              (widget.onLensChanged ??
                              widget.session.setProjectionLens)(lens.name),
                          rowAction: renderer.action,
                          buildRow: (row, density) =>
                              renderer._buildRowFrame(row, density, matcher),
                        ),
                      ),
                    ),
            ),
          ],
        );
      },
    );
  }
}

String? _rowId(Object? value) =>
    refIdOf(value) ?? (value is String ? value : null);

List<String> _traitIds(Object? value) => switch (value) {
  List list => list.whereType<String>().toList(),
  Map map => map.keys.whereType<String>().toList(),
  _ => const [],
};

class _ProjectionRowRenderer {
  const _ProjectionRowRenderer({
    required this.backend,
    required this.catalog,
    required this.projection,
    required this.onOpenEntity,
    this.pinnedViewId,
    this.depth = 0,
  });
  final SynapBackend? backend;
  final Map<String, dynamic>? catalog;
  final String projection;
  final ValueChanged<String> onOpenEntity;
  final String? pinnedViewId;
  final int depth;

  HostRowAction? action(WindowRow row, String field) {
    final backend = this.backend;
    final map = row.value;
    if (backend == null || map is! Map) return null;
    final id = _rowId(map['id']);
    final value = map[field];
    final trait = switch (field) {
      'done' when value is bool => 'std/Checkable@1',
      'reason' when value is String => 'std/Attention@1',
      'title' when value is String => 'std/Titled@1',
      'body' when value is String => 'std/HasText@1',
      _ => null,
    };
    if (id == null || trait == null) return null;
    if (map['traits'] != null && !_traitIds(map['traits']).contains(trait)) {
      return null;
    }
    return (
      entityId: id,
      quickLabel: value is bool ? (value ? '重新打开' : '标记完成') : null,
      moveTo: (next) async {
        // 只在用户写入时确认实际 Trait、当前值与 Heads，滚动不触碰实体。
        final entity = await backend.getEntity(id);
        if (entity['deleted'] == true || (entity['heads'] ?? 1) != 1) {
          throw StateError('记录已删除或有冲突');
        }
        final traits = entity['traits'];
        final current = traits is Map ? traits[trait] : null;
        if (current is! Map || !current.containsKey(field)) {
          throw StateError('记录不支持修改该字段');
        }
        if (current[field] == next) return;
        if (current[field] != value) throw StateError('字段已更新，请刷新窗口后重试');
        await backend.callEntity(id, trait, 'set_$field', {field: next});
      },
    );
  }

  /// 投影行 / 卡片：root 槽命中声明式 view 时整卡接管，否则回落到默认八槽卡框。
  Widget _buildRowFrame(WindowRow row, Density density, ViewMatcher matcher) {
    final backend = this.backend;
    final raw = row.value;
    final map = raw is Map ? raw.map((k, v) => MapEntry('$k', v)) : null;
    final id = _rowId(map?['id']);
    final schema = map?['schema'] is String ? map!['schema'] as String : null;
    final rawTraits = map?['traits'];
    final traits = _traitIds(rawTraits);
    final target = ViewTarget(
      id: id,
      schema: schema,
      projection: projection,
      traits: traits,
    );
    final data = ViewData(entityId: id, row: map);

    Widget embedded(String ref, Density embedDensity) => _LiveEmbeddedEntity(
      backend: backend!,
      matcher: matcher,
      ref: ref,
      density: embedDensity,
      catalog: catalog,
      onOpenEntity: onOpenEntity,
      depth: depth + 1,
    );
    Widget container(
      String projection,
      String? lens,
      Density itemDensity,
      List<Object?>? prefix,
    ) => _LiveContainerSlot(
      backend: backend!,
      matcher: matcher,
      projection: projection,
      lens: lens,
      prefix: prefix,
      itemDensity: itemDensity,
      catalog: catalog,
      onOpenEntity: onOpenEntity,
      depth: depth + 1,
    );

    final fallback = _DefaultRowFrame(
      key: ValueKey(row.key),
      row: row,
      density: density,
      onOpenEntity: onOpenEntity,
      matcher: matcher,
      target: target,
      data: data,
      pinnedViewId: pinnedViewId,
      catalog: catalog,
      backendForSlots: backend,
      onEmbed: embedded,
      onContainer: container,
      depth: depth,
    );
    if (backend == null) return fallback;
    if (pinnedViewId == kDefaultFrameLens) return fallback;

    final rootMatches = matcher.match(
      slot: 'root',
      density: density,
      schema: schema,
      projection: projection,
      traits: traits,
      pinnedViewId: pinnedViewId,
    );
    if (rootMatches.isEmpty) return fallback;

    return DeclarativeViewSlot(
      backend: backend,
      matcher: matcher,
      slot: 'root',
      density: density,
      target: target,
      data: data,
      fallback: fallback,
      pinnedViewId: pinnedViewId,
      catalog: catalog,
      onOpenEntity: onOpenEntity,
      onEmbed: embedded,
      onContainer: container,
      depth: depth,
    );
  }
}

/// 011 + 012 零插件覆盖值行渲染器：把任意投影行的 Map 稳定映射到八槽 `SynapFrame`。
class _DefaultRowFrame extends StatelessWidget {
  const _DefaultRowFrame({
    super.key,
    required this.row,
    required this.density,
    required this.onOpenEntity,
    this.matcher,
    this.target,
    this.data,
    this.pinnedViewId,
    this.catalog,
    this.onEmbed,
    this.onContainer,
    this.backendForSlots,
    this.depth = 0,
  });

  final WindowRow row;
  final Density density;
  final ValueChanged<String> onOpenEntity;
  final ViewMatcher? matcher;
  final ViewTarget? target;
  final ViewData? data;
  final String? pinnedViewId;
  final Map<String, dynamic>? catalog;
  final Widget Function(String ref, Density density)? onEmbed;
  final Widget Function(
    String projection,
    String? lens,
    Density itemDensity,
    List<Object?>? prefix,
  )?
  onContainer;
  final SynapBackend? backendForSlots;
  final int depth;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final v = row.value;

    if (v is! Map) {
      return SynapFrame(
        density: density,
        lead: Icon(Icons.notes_rounded, size: 16, color: t.textMuted),
        title: '$v',
        meta: [Text(row.key, style: t.textStyle(SynapTextRole.caption))],
      );
    }

    final map = v.map((k, val) => MapEntry('$k', val));
    final openId = _rowId(map['id']);
    final done = map['done'] is bool ? map['done'] as bool : null;

    // 标题优先取 title / name / 正文首行 / 首个标量 / row.key
    String? title;
    for (final k in const ['title', 'name', 'label']) {
      if (map[k] is String && (map[k] as String).trim().isNotEmpty) {
        title = (map[k] as String).trim();
        break;
      }
    }
    String? excerpt;
    for (final k in const ['excerpt', 'body', 'text', 'summary']) {
      if (map[k] is String && (map[k] as String).trim().isNotEmpty) {
        excerpt = (map[k] as String).trim();
        break;
      }
    }
    title ??= excerpt?.split('\n').first.trim();
    if (title == null || title.isEmpty) {
      for (final k in map.keys.toList()..sort()) {
        final val = map[k];
        if (val is String && val.trim().isNotEmpty) {
          title = val.trim();
          break;
        }
      }
    }
    title ??= row.key;

    // meta 槽：时间 + 稳定分类标量（kind/subject/status）+ 标签
    final meta = <Widget>[];
    final atMs = coveredTimestampMs(map);
    if (atMs != null) {
      meta.add(
        Text(formatTime(atMs), style: t.textStyle(SynapTextRole.caption)),
      );
    }
    for (final k in const ['kind', 'subject', 'status']) {
      final val = map[k];
      if (val is String && val.trim().isNotEmpty) {
        meta.add(
          SynapBadge(
            label: val,
            tone: k == 'kind' ? SynapTone.accent : SynapTone.neutral,
          ),
        );
      }
    }
    final tags = map['tags'];
    if (tags is List) {
      for (final tag in tags.whereType<String>()) {
        meta.add(SynapBadge(label: '#$tag', tone: SynapTone.neutral));
      }
    }

    // card 密度下把其余数值/短标量落到 figures 槽
    final figures = <Widget>[];
    if (density == Density.card) {
      const consumed = {
        'id',
        'title',
        'name',
        'label',
        'excerpt',
        'body',
        'text',
        'summary',
        'at_ms',
        'at',
        'kind',
        'subject',
        'status',
        'tags',
        'done',
      };
      final extraKeys = map.keys.where((k) => !consumed.contains(k)).toList()
        ..sort();
      for (final k in extraKeys.take(3)) {
        final val = map[k];
        if (val is num || val is bool) {
          figures.add(SynapMetric(label: prettify(k), value: '$val'));
        }
      }
    }

    Widget? bodyWidget =
        density == Density.card && excerpt != null && excerpt != title
        ? Text(
            excerpt,
            maxLines: 4,
            overflow: TextOverflow.ellipsis,
            style: t.textStyle(SynapTextRole.body),
          )
        : null;
    Widget? trailWidget = openId == null
        ? null
        : Icon(Icons.chevron_right_rounded, size: 17, color: t.textMuted);

    final matcher = this.matcher;
    final target = this.target;
    final viewData = data;
    if (backendForSlots != null &&
        matcher != null &&
        target != null &&
        viewData != null) {
      bool hasSlot(String slot) =>
          pinnedViewId != kDefaultFrameLens &&
          matcher
              .match(
                slot: slot,
                density: density,
                schema: target.schema,
                projection: target.projection,
                traits: target.traits,
                pinnedViewId: pinnedViewId,
              )
              .isNotEmpty;

      Widget slotWidget(String slot, Widget? fallback) => DeclarativeViewSlot(
        backend: backendForSlots!,
        depth: depth,
        matcher: matcher,
        slot: slot,
        density: density,
        target: target,
        data: viewData,
        fallback: fallback ?? const SizedBox.shrink(),
        pinnedViewId: pinnedViewId,
        catalog: catalog,
        onOpenEntity: onOpenEntity,
        onEmbed: onEmbed,
        onContainer: onContainer,
      );

      if (hasSlot('body')) bodyWidget = slotWidget('body', bodyWidget);
      if (hasSlot('trail')) trailWidget = slotWidget('trail', trailWidget);
    }

    return SynapFrame(
      density: density,
      lead: done != null
          ? Icon(
              done
                  ? Icons.check_circle_rounded
                  : Icons.radio_button_unchecked_rounded,
              size: 17,
              color: done ? t.ok : t.textMuted,
            )
          : Icon(Icons.article_outlined, size: 16, color: t.textMuted),
      title: title,
      titleStrikethrough: done == true,
      meta: meta,
      body: bodyWidget,
      figures: figures,
      trail: trailWidget,
      onTap: openId == null ? null : () => onOpenEntity(openId),
    );
  }
}
