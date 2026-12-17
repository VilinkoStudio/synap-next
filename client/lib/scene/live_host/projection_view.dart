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
      host: _ViewHost(
        backend: widget.previewBackend ?? widget.session.backend,
        matcher: matcher,
        catalog: catalog,
        open: widget.onOpenEntity ?? widget.session.openEntity,
      ),
      projection: widget.projection,
      pinnedViewId: _pinnedViewId,
    );
    final lensDensity = lens.density;
    final lensMatches = matcher.match(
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
                                if (rows.isNotEmpty)
                                  Text(
                                    '${rows.length} 条',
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
                      child: SingleChildScrollView(
                        padding: const EdgeInsets.all(24),
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Icon(
                              widget.projection == workspaceTodos
                                  ? Icons.task_alt
                                  : Icons.edit_note_rounded,
                              size: 36,
                              color: t.accent,
                            ),
                            const SizedBox(height: 12),
                            Text(
                              todayOnly
                                  ? '今天还没有记录'
                                  : widget.projection == workspaceTodos
                                  ? '没有未完成的待办'
                                  : '还没有记录',
                              style: t.textStyle(SynapTextRole.subtitle),
                            ),
                            if (widget.previewBackend == null &&
                                (widget.projection == 'sys/timeline' ||
                                    widget.projection == workspaceTodos)) ...[
                              const SizedBox(height: 6),
                              Text(
                                widget.projection == workspaceTodos
                                    ? '打开一条记录，给它添加勾选。'
                                    : '写下一句话，按回车记下。',
                                textAlign: TextAlign.center,
                                style: t.textStyle(SynapTextRole.caption),
                              ),
                            ],
                          ],
                        ),
                      ),
                    )
                  : Center(
                      child: ConstrainedBox(
                        constraints: BoxConstraints(maxWidth: maxWidth),
                        child: renderer.container(
                          key: ObjectKey(store),
                          lens: lens,
                          rows: rows,
                          controller: _scroll,
                          onLoadMore: store.hasMore ? store.loadMore : null,
                          onLensChanged: (lens) =>
                              (widget.onLensChanged ??
                              widget.session.setProjectionLens)(lens.name),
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

class _ProjectionRowRenderer {
  const _ProjectionRowRenderer({
    required this.host,
    required this.projection,
    this.pinnedViewId,
  });
  final _ViewHost host;
  final String? projection;
  final String? pinnedViewId;

  Widget container({
    required Key key,
    required HostLens lens,
    required List<WindowRow> rows,
    ScrollController? controller,
    bool embedded = false,
    Density? itemDensity,
    VoidCallback? onLoadMore,
    ValueChanged<HostLens>? onLensChanged,
  }) {
    Widget layout(_PreviewRows covers) => HostContainer(
      key: key,
      lens: lens,
      rows: rows,
      controller: controller,
      embedded: embedded,
      itemDensity: itemDensity,
      onLoadMore: onLoadMore,
      onLensChanged: onLensChanged,
      rowAction: action,
      buildRow: (row, density) => build(row, density, covers: covers),
    );
    final projections = host.catalog?['projections'];
    final backend = host.backend;
    final density = itemDensity ?? lens.density;
    final needsEntity =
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
    if (backend == null ||
        (!needsEntity && projection != workspaceTodos) ||
        projections is! List ||
        !projections.any((p) => p is Map && p['name'] == _previewProjection)) {
      return layout(const {});
    }
    final ids = <String>{};
    for (final row in rows) {
      final value = row.value;
      if (value is! Map) continue;
      if (!needsEntity && _firstLine(value['title']) != null) continue;
      final id = refIdOf(value[needsEntity ? 'id' : 'subject']);
      if (id != null && !host.ancestors.contains(id)) ids.add(id);
    }
    if (ids.isEmpty) return layout(const {});
    return _ReferencePreviews(backend: backend, ids: ids, builder: layout);
  }

  HostRowAction? action(WindowRow row, String field) {
    final backend = host.backend;
    final map = row.value;
    if (backend == null || map is! Map) return null;
    final id = refIdOf(map['id']);
    final value = map[field];
    final trait = switch (field) {
      'done' when value is bool => 'std/Checkable@1',
      'reason' when value is String => 'std/Attention@1',
      'title' when value is String => 'std/Titled@1',
      'body' when value is String => 'std/HasText@1',
      _ => null,
    };
    if (id == null || trait == null) return null;
    final declared = map['traits'];
    if (host.ancestors.contains(id) ||
        !(declared is List
            ? declared.contains(trait)
            : _coveredTraits(projection, map).containsKey(trait))) {
      return null;
    }
    return (
      entityId: id,
      quickLabel: value is bool ? (value ? '重新打开' : '标记完成') : null,
      moveTo: (next) async {
        // 写入前只校验行本身的 Trait、当前值与 Heads，不使用来源预览。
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

  Widget build(
    WindowRow row,
    Density density, {
    _PreviewRows covers = const {},
    Widget? lead,
    Widget? trail,
    Future<void> Function(String, String)? beforeCall,
  }) {
    final raw = row.value;
    final map = raw is Map ? raw.cast<String, dynamic>() : null;
    final id = refIdOf(map?['id']);
    if (id != null && host.ancestors.contains(id)) {
      return host.link(id, density);
    }
    // Todo previews are indexed by source. A todo can itself be a source of
    // another row; that must never replace its own projection evidence.
    final cover = id == null || projection == workspaceTodos
        ? null
        : covers[id];
    final schema = cover?['schema'] ?? map?['schema'];
    final traits = _coveredTraits(projection, cover ?? map ?? const {});
    final declared = map?['traits'];
    final target = ViewTarget(
      id: id,
      projection: projection,
      schema: schema is String ? schema : null,
      traits: declared is List
          ? declared.whereType<String>().toList()
          : traits.keys.toList(),
    );
    final backend = host.backend;
    Future<void> validate(String trait, String method) async {
      final current = await backend!.getEntity(id!);
      final values = _traitValues(current['traits']);
      if (current['deleted'] == true ||
          current['error'] != null ||
          current['writable'] == false ||
          current['stale'] == true ||
          (current['heads'] ?? 1) != 1 ||
          !values.containsKey(trait) ||
          (trait == 'std/Checkable@1' &&
              map?['done'] is bool &&
              values[trait]['done'] != map?['done'])) {
        throw StateError('记录已变化或不可写');
      }
      if (projection == 'std/attachments' &&
          refIdOf(values['std/AttachedTo@1']?['subject']) !=
              refIdOf(map?['subject'])) {
        throw StateError('挂载关系已变化');
      }
    }

    final data = ViewData(
      entityId: id,
      row: projection == null ? null : map,
      traits: traits,
      beforeCall:
          beforeCall ?? (id == null || backend == null ? null : validate),
    );
    final composition = _ViewComposition(
      host,
      density,
      target,
      data,
      pinned: pinnedViewId,
    );
    final subject = projection == workspaceTodos
        ? refIdOf(map?['subject'])
        : null;
    return composition.root(
      _DefaultRowFrame(
        composition: composition,
        row: row,
        cover: cover,
        sourceLabel: subject == null ? null : _sourceLabel(covers[subject]),
        doneAction: projection == workspaceTodos ? action(row, 'done') : null,
        lead: lead,
        trail: trail,
        projection: projection,
      ),
    );
  }
}

class _DefaultRowFrame extends StatelessWidget {
  const _DefaultRowFrame({
    required this.composition,
    required this.row,
    required this.projection,
    this.cover,
    this.sourceLabel,
    this.lead,
    this.trail,
    this.doneAction,
  });
  final _ViewComposition composition;
  final WindowRow row;
  final String? projection;
  final Map<String, dynamic>? cover;
  final String? sourceLabel;
  final HostRowAction? doneAction;
  final Widget? lead;
  final Widget? trail;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final density = composition.density;
    final onOpenEntity = composition.host.open;
    final map = row.value;
    if (map is! Map) return composition.frame(title: '${row.value}');
    final openId = composition.data.entityId;
    final traits = composition.data.traits;
    final check =
        traits['std/Checkable@1']?['done'] ??
        (projection == 'sys/timeline' ? map['done'] : null);
    final done = check is bool ? check : null;
    final isTodo = projection == workspaceTodos;
    final subject = isTodo ? refIdOf(map['subject']) : null;

    String? title = _firstLine(traits['std/Titled@1']?['title']);
    title ??=
        _firstLine(map['title']) ??
        _firstLine(map['name']) ??
        _firstLine(map['label']);
    final body = traits['std/HasText@1']?['body'] ?? cover?['excerpt'];
    String? excerpt = body is String ? body : null;
    for (final k in const ['excerpt', 'body', 'text', 'summary']) {
      if (excerpt != null) break;
      final value = map[k];
      if (value is String && value.trim().isNotEmpty) excerpt = value.trim();
    }
    title ??= _firstLine(excerpt);
    if (isTodo) title ??= sourceLabel ?? (subject == null ? '无标题待办' : '来源暂无预览');
    if (projection == 'std/attachments') {
      title ??= done == null ? '关联记录' : '待办事项';
    }
    if (projection == 'sys/timeline' ||
        projection == _membersProjection ||
        projection == null) {
      title ??= done != null
          ? (done ? '已完成的事项' : '待办事项')
          : projection == _membersProjection && cover == null
          ? '成员暂无预览'
          : '记录';
    }
    if (title == null) {
      final fields =
          map.keys
              .whereType<String>()
              .where((key) => key != 'traits' && key != 'schema')
              .toList()
            ..sort();
      title = fields
          .where(
            (key) => map[key] is String || map[key] is num || map[key] is bool,
          )
          .take(3)
          .map((key) => '${prettify(key)}：${map[key]}')
          .join(' · ');
      if (title.isEmpty) title = '记录';
    }

    // meta 槽：时间 + 稳定分类标量（kind/subject/status）+ 标签
    final meta = <Widget>[];
    final atMs = coveredTimestampMs(map);
    if (subject != null) {
      meta.add(
        SynapButton(
          label: '打开来源',
          icon: Icons.link_rounded,
          kind: SynapButtonKind.ghost,
          compact: true,
          onPressed: () => onOpenEntity(subject),
        ),
      );
    }
    // 待办投影用 0 表示没有时间。
    if (atMs != null && !(isTodo && atMs == 0)) {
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
    final tags = traits['std/Tagged@1']?['tags'] ?? map['tags'];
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
      final extraKeys =
          map.keys
              .whereType<String>()
              .where((k) => !consumed.contains(k))
              .toList()
            ..sort();
      for (final k in extraKeys.take(3)) {
        final val = map[k];
        if (val is num || val is bool) {
          figures.add(SynapMetric(label: prettify(k), value: '$val'));
        }
      }
    }

    final bodyWidget =
        (density == Density.card || density == Density.page) &&
            excerpt != null &&
            excerpt != title
        ? Text(
            excerpt,
            maxLines: density == Density.page ? null : 4,
            overflow: TextOverflow.ellipsis,
            style: t.textStyle(SynapTextRole.body),
          )
        : null;
    final trailWidget =
        trail ??
        (openId == null
            ? null
            : Icon(Icons.chevron_right_rounded, size: 17, color: t.textMuted));
    final checkIcon = done == true
        ? Icons.check_circle_rounded
        : Icons.radio_button_unchecked_rounded;
    final leading =
        lead ??
        switch (doneAction) {
          final action? => _TodoCheckButton(
            key: ValueKey((
              ObjectKey(composition.host.backend),
              action.entityId,
            )),
            action: action,
            done: done!,
            icon: checkIcon,
          ),
          null when done != null => Icon(
            checkIcon,
            size: 17,
            color: done ? t.ok : t.textMuted,
          ),
          null => Icon(Icons.article_outlined, size: 16, color: t.textMuted),
        };
    return composition.frame(
      title: title,
      lead: leading,
      done: done == true,
      meta: meta,
      body: bodyWidget,
      figures: figures,
      trail: trailWidget,
      onTap: openId == null ? null : () => onOpenEntity(openId),
    );
  }
}

class _TodoCheckButton extends StatefulWidget {
  const _TodoCheckButton({
    required super.key,
    required this.action,
    required this.done,
    required this.icon,
  });

  final HostRowAction action;
  final bool done;
  final IconData icon;

  @override
  State<_TodoCheckButton> createState() => _TodoCheckButtonState();
}

class _TodoCheckButtonState extends State<_TodoCheckButton> {
  bool _saving = false;

  Future<void> _toggle() async {
    if (_saving) return;
    setState(() => _saving = true);
    try {
      await widget.action.moveTo(!widget.done);
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('写入失败：$error')));
      }
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) => SynapIconButton(
    icon: _saving ? Icons.hourglass_top_rounded : widget.icon,
    tooltip: widget.action.quickLabel,
    active: widget.done,
    onPressed: _toggle,
  );
}
