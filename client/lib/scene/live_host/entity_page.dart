part of '../live_host_views.dart';

/// ============================================================================
/// 3. 零插件默认实体详情页（011 + 012 `SynapFrame(density: Density.page)`）
/// ============================================================================
class LiveEntityPageView extends StatefulWidget {
  const LiveEntityPageView({
    super.key,
    required this.backend,
    required this.entityId,
    required this.onOpenEntity,
    this.catalog,
    this.onTitle,
  });

  final ValueChanged<String>? onTitle;
  final SynapBackend backend;
  final String entityId;
  final ValueChanged<String> onOpenEntity;
  final Map<String, dynamic>? catalog;

  @override
  State<LiveEntityPageView> createState() => _LiveEntityPageViewState();
}

class _LiveEntityPageViewState extends State<LiveEntityPageView> {
  Map<String, dynamic>? _entity;
  Map<String, dynamic>? _schema;
  final Map<String, Map<String, dynamic>> _traitDefs = {};
  String? _error;
  bool _saving = false;
  bool _showHostPanel = false;

  late ViewMatcher _matcher = ViewMatcher.fromCatalog(widget.catalog);
  final _choice = SavedViewChoice();
  String? get _pinnedViewId => _choice.value;
  void _choiceChanged() => setState(() {});

  /// 扩展里（`part` 文件）不能直接调 `State.setState`，统一走这里。
  void _update(VoidCallback fn) => setState(fn);

  @override
  void initState() {
    super.initState();
    _bindChoice();
    _choice.addListener(_choiceChanged);
    _load();
  }

  void _bindChoice() {
    final projections = widget.catalog?['projections'] as List? ?? [];
    final supported = projections.any(
      (p) => p is Map && p['name'] == 'synap.settings/view_preferences',
    );
    _choice.bind(
      supported ? widget.backend : null,
      'entity/${widget.entityId}',
    );
  }

  @override
  void dispose() {
    _choice.dispose();
    super.dispose();
  }

  @override
  void didUpdateWidget(LiveEntityPageView oldWidget) {
    super.didUpdateWidget(oldWidget);
    _bindChoice();
    if (oldWidget.catalog != widget.catalog) {
      _matcher = ViewMatcher.fromCatalog(widget.catalog);
    }
  }

  Future<void> _load() async {
    try {
      final entity = await widget.backend.getEntity(widget.entityId);
      Map<String, dynamic>? schema;
      if (entity['schema'] is String) {
        try {
          schema = await widget.backend.schemaInfo(entity['schema'] as String);
        } catch (_) {}
      }
      final traits = entity['traits'];
      if (traits is Map) {
        for (final id in traits.keys.map((e) => '$e')) {
          if (_traitDefs.containsKey(id)) continue;
          try {
            _traitDefs[id] = await widget.backend.traitInfo(id);
          } catch (_) {}
        }
      }
      if (!mounted) return;
      final titled = traits is Map ? traits['std/Titled@1'] : null;
      final title = titled is Map ? titled['title'] : null;
      if (title is String && title.isNotEmpty) widget.onTitle?.call(title);
      setState(() {
        _entity = entity;
        _schema = schema;
        _error = null;
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _call(
    String trait,
    String method,
    Map<String, dynamic> args,
    String okMsg,
  ) async {
    setState(() => _saving = true);
    try {
      await widget.backend.callEntity(widget.entityId, trait, method, args);
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text(okMsg)),
      );
      await _load();
    } catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text('写入失败：$e')),
      );
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  bool get _writable {
    final e = _entity;
    if (e == null) return false;
    if (e['deleted'] == true) return false;
    if ((e['heads'] as int? ?? 1) != 1) return false;
    return true;
  }

  Future<void> _editDialog(
    String title,
    String initial, {
    int maxLines = 8,
    required Future<void> Function(String) onSave,
  }) async {
    await showDialog<void>(
      context: context,
      builder: (_) => _LiveTextEditDialog(
        title: title,
        initial: initial,
        maxLines: maxLines,
        onSave: onSave,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (_error != null) {
      return Center(
        child: Text('读取失败：$_error', style: t.textStyle(SynapTextRole.subtitle)),
      );
    }
    final entity = _entity;
    if (entity == null) {
      return Center(
        child: CircularProgressIndicator(strokeWidth: 2.5, color: t.accent),
      );
    }

    if (entity['deleted'] == true) {
      return SynapScrollCanvas(
        maxWidth: 760,
        children: [
          SynapSurface(
            subtle: true,
            child: Text(
              '这条记录已删除（墓碑仍保留以防断链）。',
              style: t.textStyle(SynapTextRole.body),
            ),
          ),
          const SizedBox(height: 16),
          _buildHostCheckPanel(entity),
        ],
      );
    }

    if (entity['error'] is String) {
      return SynapScrollCanvas(
        maxWidth: 760,
        children: [
          SynapSurface(
            subtle: true,
            child: Text(
              '所属插件未加载，仅显示宿主原始证据：${entity['error']}',
              style: t.textStyle(SynapTextRole.body),
            ),
          ),
          const SizedBox(height: 16),
          _buildHostCheckPanel(entity),
        ],
      );
    }

    final traits = (entity['traits'] as Map? ?? {}).map(
      (k, v) => MapEntry('$k', v),
    );
    final titled = traits['std/Titled@1'];
    final hasText = traits['std/HasText@1'];
    final checkable = traits['std/Checkable@1'];
    final tagged = traits['std/Tagged@1'];
    final temporal = traits['std/Temporal@1'];

    final titleStr =
        (titled is Map &&
            titled['title'] is String &&
            (titled['title'] as String).trim().isNotEmpty)
        ? (titled['title'] as String).trim()
        : (hasText is Map &&
              hasText['body'] is String &&
              (hasText['body'] as String).trim().isNotEmpty)
        ? (hasText['body'] as String).trim().split('\n').first
        : '记录 ${shortId(widget.entityId)}…';

    final bodyStr = hasText is Map && hasText['body'] is String
        ? hasText['body'] as String
        : null;
    final done = checkable is Map && checkable['done'] is bool
        ? checkable['done'] as bool
        : null;
    final tags = tagged is Map && tagged['tags'] is List
        ? (tagged['tags'] as List).whereType<String>().toList()
        : const <String>[];
    final heads = entity['heads'] as int? ?? 1;
    final unknownPlugin = entity['schema'] is String && _schema == null;

    final remainingTraits = Map<String, dynamic>.of(traits)
      ..remove('std/Titled@1')
      ..remove('std/HasText@1')
      ..remove('std/Checkable@1')
      ..remove('std/Tagged@1')
      ..remove('std/Temporal@1');

    final meta = <Widget>[
      if (entity['schema'] is String)
        SynapBadge(label: '${entity['schema']}', tone: SynapTone.accent),
      if (temporal is Map && isHlc(temporal['at']))
        Text(
          formatTime((temporal['at'][r'$hlc'] as List).first as int),
          style: t.textStyle(SynapTextRole.caption),
        ),
      if (heads != 1)
        const SynapBadge(label: '多 Head 分叉 · 只读', tone: SynapTone.warn),
      if (unknownPlugin)
        const SynapBadge(label: '定义未加载 · 只读', tone: SynapTone.warn),
      for (final tag in tags)
        SynapBadge(label: '#$tag', tone: SynapTone.neutral),
      if (_writable && !_saving && tagged is Map)
        SynapBadge(
          label: '编辑标签',
          icon: Icons.edit_outlined,
          tone: SynapTone.neutral,
          onTap: () => _editDialog(
            '编辑标签（逗号分隔）',
            tags.join('，'),
            maxLines: 2,
            onSave: (v) => _call('std/Tagged@1', 'set_tags', {
              'tags': v
                  .split(RegExp(r'[,，]'))
                  .map((e) => e.trim())
                  .where((e) => e.isNotEmpty)
                  .toList(),
            }, '标签已更新'),
          ),
        ),
    ];

    final schemaId = entity['schema'] is String
        ? entity['schema'] as String
        : null;
    final target = ViewTarget(
      id: widget.entityId,
      schema: schemaId,
      traits: traits.keys.toList(),
    );
    final data = ViewData(entityId: widget.entityId, traits: traits);
    final matcher = _matcher;

    final defaultBody = bodyStr == null
        ? null
        : Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Text('正文', style: t.sectionLabelStyle),
                  const Spacer(),
                  if (_writable && !_saving)
                    SynapButton(
                      label: '编辑正文',
                      icon: Icons.edit_outlined,
                      kind: SynapButtonKind.ghost,
                      compact: true,
                      onPressed: () => _editDialog(
                        '编辑正文',
                        bodyStr,
                        onSave: (v) => _call('std/HasText@1', 'set_body', {
                          'body': v,
                        }, '正文已更新'),
                      ),
                    ),
                ],
              ),
              const SizedBox(height: 8),
              SelectableText(
                bodyStr,
                style: t.textStyle(SynapTextRole.body).copyWith(height: 1.75),
              ),
            ],
          );

    final defaultTrail = _writable && !_saving && titled is Map
        ? SynapIconButton(
            icon: Icons.edit_outlined,
            tooltip: '编辑标题',
            onPressed: () => _editDialog(
              '编辑标题',
              titleStr,
              maxLines: 2,
              onSave: (v) => _call('std/Titled@1', 'set_title', {
                'title': v.trim(),
              }, '标题已更新'),
            ),
          )
        : null;

    bool hasSlot(String slot) =>
        _pinnedViewId != kDefaultFrameLens &&
        matcher
            .match(
              slot: slot,
              density: Density.page,
              schema: schemaId,
              traits: target.traits,
              pinnedViewId: _pinnedViewId,
            )
            .isNotEmpty;

    Widget slotWidget(String slot, Widget? fallback) => DeclarativeViewSlot(
      backend: widget.backend,
      matcher: matcher,
      slot: slot,
      density: Density.page,
      target: target,
      data: data,
      fallback: fallback ?? const SizedBox.shrink(),
      pinnedViewId: _pinnedViewId,
      catalog: widget.catalog,
      onOpenEntity: widget.onOpenEntity,
      onEmbed: (ref, density) => _LiveEmbeddedEntity(
        backend: widget.backend,
        matcher: matcher,
        ref: ref,
        density: density,
        catalog: widget.catalog,
        onOpenEntity: widget.onOpenEntity,
        depth: 1,
      ),
      onContainer: (projection, lens, itemDensity, prefix) =>
          _LiveContainerSlot(
            backend: widget.backend,
            matcher: matcher,
            projection: projection,
            lens: lens,
            prefix: prefix,
            itemDensity: itemDensity,
            catalog: widget.catalog,
            onOpenEntity: widget.onOpenEntity,
            depth: 1,
          ),
    );

    // 同槽多候选 + 「默认八槽卡框」进入 Lens 菜单（012 §三.1）。
    final lensMatches = <ViewMatch>[];
    final seenLens = <String>{};
    for (final slot in const ['root', 'body', 'trail']) {
      for (final match in matcher.match(
        slot: slot,
        density: Density.page,
        schema: schemaId,
        traits: target.traits,
        pinnedViewId: _pinnedViewId,
      )) {
        if (seenLens.add(match.meta.id)) lensMatches.add(match);
      }
    }

    Widget pageFrame = SynapFrame(
      density: Density.page,
      lead: done == null
          ? null
          : SynapCheckbox(
              value: done,
              onChanged: !_writable || _saving
                  ? null
                  : (next) => _call('std/Checkable@1', 'set_done', {
                      'done': next,
                    }, next ? '已标记完成' : '已重新打开'),
            ),
      title: titleStr,
      titleStrikethrough: done == true,
      trail: hasSlot('trail')
          ? slotWidget('trail', defaultTrail)
          : defaultTrail,
      meta: meta,
      body: hasSlot('body') ? slotWidget('body', defaultBody) : defaultBody,
      children: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (remainingTraits.isNotEmpty) ...[
            Text('其他 Trait 能力（默认兜底展示）', style: t.sectionLabelStyle),
            const SizedBox(height: 10),
            for (final id in remainingTraits.keys.toList()..sort()) ...[
              _LiveTraitCard(
                traitId: id,
                traitDef: _traitDefs[id],
                value: remainingTraits[id],
                onOpenEntity: widget.onOpenEntity,
              ),
              const SizedBox(height: 10),
            ],
          ],
          const SizedBox(height: 8),
          _buildHostCheckPanel(entity),
        ],
      ),
    );

    final rootTakeover = hasSlot('root');
    if (rootTakeover) {
      pageFrame = slotWidget('root', pageFrame);
    }

    return SynapScrollCanvas(
      maxWidth: 780,
      children: [
        if (lensMatches.isNotEmpty)
          Align(
            alignment: Alignment.centerRight,
            child: _LensMenu(
              matches: lensMatches,
              pinnedViewId: _pinnedViewId,
              onPick: _choice.select,
            ),
          ),
        if (lensMatches.isNotEmpty) const SizedBox(height: 8),
        pageFrame,
        if (rootTakeover) ...[
          const SizedBox(height: 16),
          _buildHostCheckPanel(entity),
        ],
      ],
    );
  }
}
