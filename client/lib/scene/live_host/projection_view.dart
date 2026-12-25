part of '../live_host_views.dart';

/// ============================================================================
/// 2. 任意投影视图：RangeStore 实时窗口 + 零插件 SynapFrame(row / card) 渲染
/// ============================================================================
class LiveProjectionView extends StatefulWidget {
  const LiveProjectionView({
    super.key,
    required this.store,
    required this.onOpenEntity,
    required this.lens,
    this.page,
    this.catalog,
    this.showHeading = true,
    this.onLensChanged,
    this.preview = false,
    this.viewport,
  });

  final RangeStore store;
  final WorkspacePage? page;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String> onOpenEntity;
  final bool showHeading, preview;
  final ValueChanged<String>? onLensChanged;
  final String lens;
  final WorkspaceViewport? viewport;

  @override
  State<LiveProjectionView> createState() => _LiveProjectionViewState();
}

class _LiveProjectionViewState extends State<LiveProjectionView> {
  final ScrollController _scroll = ScrollController();
  ViewMatcher? _matcher;
  Map<String, dynamic>? _catalogRef;
  final _choice = SavedViewChoice();
  String? get _pinnedViewId {
    final saved = _choice.value;
    if (saved != null) return saved;
    final pinned = widget.page?.viewId;
    return pinned == null || pinned.isEmpty ? null : pinned;
  }

  void _choiceChanged() => setState(() {});

  @override
  void initState() {
    super.initState();
    _bindChoice();
    _choice.addListener(_choiceChanged);
    _scroll.addListener(_onScroll);
  }

  void _bindChoice() => _choice.bind(
    !widget.preview &&
            _publishes(widget.catalog, 'synap.settings/view_preferences')
        ? widget.store.backend
        : null,
    'projection/${widget.page?.id ?? widget.store.projection}',
  );

  @override
  void didUpdateWidget(LiveProjectionView oldWidget) {
    super.didUpdateWidget(oldWidget);
    _bindChoice();
  }

  @override
  void dispose() {
    _choice.dispose();
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    super.dispose();
  }

  void _onScroll() {
    final s = widget.store;
    if (s.loadingMore || !_scroll.hasClients) return;
    if (s.hasMore && _scroll.position.extentAfter < 600) s.loadMore();
    if (s.canLoadBefore && _scroll.position.extentBefore < 300) s.loadBefore();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final store = widget.store;
    final rows = store.rows;
    final projection = store.projection;
    final todayOnly = widget.page?.window == 'today';
    final lens = HostLens.parse(widget.lens);

    final catalog = widget.catalog;
    if (_matcher == null || _catalogRef != catalog) {
      _catalogRef = catalog;
      _matcher = ViewMatcher.fromCatalog(catalog);
    }
    final matcher = _matcher!;
    final backend = store.backend;
    final host = _ViewHost(
      backend: backend,
      matcher: matcher,
      catalog: catalog,
      open: widget.onOpenEntity,
      isCurrent: _bindingOf(
        widget.viewport,
        backend,
        () => mounted && identical(widget.store.backend, backend),
      ),
    );
    final lensDensity = lens.density;
    final lensMatches = matcher.match(
      density: lensDensity,
      projection: projection,
    );

    return _LiveWorkspaceScope(
      viewport: widget.preview ? null : widget.viewport,
      child: LayoutBuilder(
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
                                      widget.page?.title ?? projection,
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
                            if (store.disconnected == true) ...[
                              SynapButton(
                                label: '重连',
                                icon: Icons.sync_problem_rounded,
                                kind: SynapButtonKind.danger,
                                compact: true,
                                onPressed: store.reconnect,
                              ),
                              const SizedBox(width: 6),
                            ],
                            SynapIconButton(
                              icon: Icons.refresh_rounded,
                              tooltip: '刷新窗口',
                              onPressed: store.refresh,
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
                        if (store.error != null) ...[
                          const SizedBox(height: 8),
                          SynapBadge(
                            label: '读取/订阅异常：${store.error}',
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
                child: store.loading && rows.isEmpty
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
                                projection == workspaceTodos
                                    ? Icons.task_alt
                                    : Icons.edit_note_rounded,
                                size: 36,
                                color: t.accent,
                              ),
                              const SizedBox(height: 12),
                              Text(
                                todayOnly
                                    ? '今天还没有记录'
                                    : projection == workspaceTodos
                                    ? '没有未完成的待办'
                                    : '还没有记录',
                                style: t.textStyle(SynapTextRole.subtitle),
                              ),
                              if (!widget.preview &&
                                  (projection == 'sys/timeline' ||
                                      projection == workspaceTodos)) ...[
                                const SizedBox(height: 6),
                                Text(
                                  projection == workspaceTodos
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
                          child: _ProjectionRows(
                            host: host,
                            projection: projection,
                            pinnedViewId: _pinnedViewId,
                            storeKey: ObjectKey(store),
                            lens: lens,
                            rows: rows,
                            controller: _scroll,
                            onLoadMore: store.hasMore ? store.loadMore : null,
                            onLensChanged: widget.onLensChanged == null
                                ? null
                                : (lens) => widget.onLensChanged!(lens.name),
                          ),
                        ),
                      ),
              ),
            ],
          );
        },
      ),
    );
  }
}

/// 列表、嵌套容器、流式卡片、挂载和显式嵌入都从这里画一个目标：
/// 同一套证据、视图选择和默认卡框，入口只决定密度和自己多出的控件。
extension _TargetPresentation on _ViewHost {
  /// [beforeCall] 由持有额外约束的入口给出，缺省按行上的证据核对。
  Widget present(
    _Evidence target,
    Density density, {
    String? pinned,
    _AttachmentRows attached = const {},
    Widget? lead,
    Widget? trail,
    Future<void> Function(String trait, String method)? beforeCall,
  }) {
    // 流式行在列表里也按卡片密度展开，读完整摘录。
    final given = target.isStream && density == Density.row
        ? Density.card
        : density;
    final id = target.id;
    if (id != null && ancestors.contains(id)) return link(id, given);
    final composition = _ViewComposition(
      this,
      given,
      target,
      pinned: pinned,
      beforeCall: beforeCall ?? _rowGuard(this, target),
    );
    final frame = composition.root(
      _DefaultRowFrame(
        composition: composition,
        doneAction: target.isStream || target.projection == workspaceTodos
            ? _rowAction(this, target, 'done')
            : null,
        lead: lead,
        trail: trail,
      ),
    );
    if (target.isStream) {
      return _StreamRowChrome(
        host: this,
        row: target,
        attachments: attached[id] ?? const [],
        child: frame,
      );
    }
    if (target.projection == _membersProjection && target.fields != null) {
      return _MemberRowChrome(host: this, row: target, child: frame);
    }
    return frame;
  }
}

class _DefaultRowFrame extends StatelessWidget {
  const _DefaultRowFrame({
    required this.composition,
    this.lead,
    this.trail,
    this.doneAction,
  });
  final _ViewComposition composition;
  final HostRowAction? doneAction;
  final Widget? lead;
  final Widget? trail;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final density = composition.density;
    final onOpenEntity = composition.host.open;
    final row = composition.target;
    final map = row.fields;
    if (map == null) return composition.frame(title: '${row.scalar}');
    final openId = row.id;
    final traits = row.traits;
    final projection = row.projection;
    final stream = row.isStream;
    final check =
        traits[_checkable]?['done'] ??
        (projection == 'sys/timeline' ? map['done'] : null);
    final done = check is bool ? check : null;
    final isTodo = projection == workspaceTodos;
    final subject = isTodo ? row.subject : null;

    String? title = _firstLine(traits['std/Titled@1']?['title']);
    title ??=
        _firstLine(map['title']) ??
        _firstLine(map['name']) ??
        _firstLine(map['label']);
    final body = traits['std/HasText@1']?['body'] ?? row.preview?['excerpt'];
    String? excerpt = body is String ? body : null;
    if (stream) {
      final raw = map['excerpt'];
      if (raw is String && raw.trim().isNotEmpty) excerpt = raw;
    }
    for (final k in const ['excerpt', 'body', 'text', 'summary']) {
      if (excerpt != null) break;
      final value = map[k];
      if (value is String && value.trim().isNotEmpty) excerpt = value.trim();
    }
    title ??= _firstLine(excerpt);
    if (stream) title ??= '记录';
    if (isTodo) {
      title ??= row.sourceLabel ?? (subject == null ? '无标题待办' : '来源暂无预览');
    }
    if (projection == _attachmentsProjection) {
      title ??= done == null ? '关联记录' : '待办事项';
    }
    if (projection == 'sys/timeline' ||
        projection == _membersProjection ||
        projection == null) {
      title ??= done != null
          ? (done ? '已完成的事项' : '待办事项')
          : projection == _membersProjection && row.preview == null
          ? '成员暂无预览'
          : '记录';
    }
    if (title == null) {
      final fields =
          map.keys.where((key) => key != 'traits' && key != 'schema').toList()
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
            label: k == 'kind' && map['kind_label'] is String
                ? map['kind_label'] as String
                : val,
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
      final consumed = {
        'id',
        'kind_label',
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
        if (stream) ...['context', 'previous', 'source', 'schema'],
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

    final showExcerpt =
        excerpt != null &&
        excerpt != title &&
        (stream || density == Density.card || density == Density.page);
    final isFullBody = stream || density == Density.page;
    final bodyWidget = showExcerpt
        ? SynapMarkdownView(
            data: excerpt,
            compact: !isFullBody,
            maxLines: isFullBody ? null : 4,
            baseStyle: t.textStyle(SynapTextRole.body),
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
