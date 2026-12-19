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
    this.showStreamHeading = true,
    this.pinnedViewId,
  });

  final ValueChanged<String>? onTitle;
  final bool showStreamHeading;
  final SynapBackend backend;
  final String entityId;
  final ValueChanged<String> onOpenEntity;
  final Map<String, dynamic>? catalog;

  /// 页面为该根实体固定的初始视图；用户在本页 SavedViewChoice 里改选后优先。
  final String? pinnedViewId;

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
  String _selection = '';
  int _loadVersion = 0;

  late ViewMatcher _matcher = ViewMatcher.fromCatalog(widget.catalog);
  final _choice = SavedViewChoice();
  String? get _pinnedViewId {
    final saved = _choice.value;
    if (saved != null) return saved;
    final pinned = widget.pinnedViewId;
    return pinned == null || pinned.isEmpty ? null : pinned;
  }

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
    if (oldWidget.entityId != widget.entityId ||
        !identical(oldWidget.backend, widget.backend) ||
        oldWidget.catalog != widget.catalog) {
      _entity = null;
      _error = null;
      _traitDefs.clear();
      _saving = false;
      _showHostPanel = false;
      _load();
    }
  }

  Future<void> _load() async {
    final version = ++_loadVersion;
    final backend = widget.backend;
    bool current() => mounted && version == _loadVersion;
    try {
      final entity = await backend.getEntity(widget.entityId);
      if (!current()) return;
      Map<String, dynamic>? schema;
      if (entity['schema'] is String) {
        try {
          schema = await backend.schemaInfo(entity['schema'] as String);
        } catch (_) {}
        if (!current()) return;
      }
      final traits = entity['traits'];
      if (traits is Map) {
        for (final id in traits.keys.map((e) => '$e')) {
          if (_traitDefs.containsKey(id)) continue;
          try {
            final definition = await backend.traitInfo(id);
            if (current()) _traitDefs[id] = definition;
          } catch (_) {}
          if (!current()) return;
        }
      }
      if (!mounted) return;
      final titled = traits is Map ? traits['std/Titled@1'] : null;
      final title = titled is Map ? titled['title'] : null;
      if (title is String && title.isNotEmpty) {
        widget.onTitle?.call(title);
      } else if (traits is Map) {
        if (traits['std/HasText@1'] is Map) {
          widget.onTitle?.call('记录详情');
        } else if (traits['std/Checkable@1'] is Map) {
          widget.onTitle?.call('事项详情');
        }
      }
      setState(() {
        _entity = entity;
        _selection = '';
        _schema = schema;
        _error = null;
      });
    } catch (e) {
      if (current()) setState(() => _error = '$e');
    }
  }

  Future<void> _call(
    String trait,
    String method,
    Map<String, dynamic> args,
    String okMsg,
  ) async {
    final source = _entity;
    setState(() => _saving = true);
    try {
      await widget.backend.callEntity(widget.entityId, trait, method, args);
      if (!mounted || source != _entity) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text(okMsg)),
      );
      await _load();
    } catch (e) {
      if (!mounted || source != _entity) return;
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
    return _canWriteRecord(e) && _schema != null;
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

    final title = titled is Map ? titled['title'] : null;
    final hasTitle = title is String && title.trim().isNotEmpty;
    final untitledText = !hasTitle && hasText is Map;
    final titleStr = hasTitle
        ? title.trim()
        : untitledText
        ? '随手记'
        : checkable is Map
        ? '待办事项'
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

    final projections = widget.catalog?['projections'];
    final showMembers =
        traits['std/Context@1']?['members'] is List &&
        projections is List &&
        projections.any((p) => p is Map && p['name'] == _membersProjection);
    final remainingTraits = Map<String, dynamic>.of(traits)
      ..remove('std/Titled@1')
      ..remove('std/HasText@1')
      ..remove('std/Checkable@1')
      ..remove('std/Tagged@1')
      ..remove('std/Temporal@1');
    if (showMembers) remainingTraits.remove('std/Context@1');
    final attributes = remainingTraits['std/Attributes@1'];
    final properties = attributes is Map ? attributes['attributes'] : null;
    if (properties is Map) remainingTraits.remove('std/Attributes@1');
    final attached = remainingTraits['std/AttachedTo@1'];
    final sourceId = attached is Map ? refIdOf(attached['subject']) : null;
    if (sourceId != null) remainingTraits.remove('std/AttachedTo@1');
    final history = entity['history'];
    final latest = history is List && history.isNotEmpty ? history.first : null;
    final updated = latest is Map ? latest['at_ms'] : null;

    final meta = <Widget>[
      if (sourceId != null)
        SynapButton(
          label: '打开来源',
          icon: Icons.link_rounded,
          compact: true,
          onPressed: () => widget.onOpenEntity(sourceId),
        ),
      if (untitledText && temporal == null && updated is int)
        Text(formatTime(updated), style: t.textStyle(SynapTextRole.caption)),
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
      traits: _traitValues(traits).keys.toList(),
    );
    final data = ViewData(
      entityId: widget.entityId,
      traits: traits,
      beforeCall: (trait, _) async {
        if (!_writable ||
            _saving ||
            !identical(_entity, entity) ||
            !target.traits.contains(trait)) {
          throw StateError('该记录不可写或已变化');
        }
      },
      afterCall: () async {
        if (mounted && identical(_entity, entity)) await _load();
      },
    );
    final matcher = _matcher;

    final editBody = bodyStr != null && _writable && !_saving
        ? SynapButton(
            label: '编辑正文',
            icon: Icons.edit_outlined,
            kind: SynapButtonKind.ghost,
            compact: true,
            onPressed: () => _editDialog(
              '编辑正文',
              bodyStr,
              onSave: (v) =>
                  _call('std/HasText@1', 'set_body', {'body': v}, '正文已更新'),
            ),
          )
        : null;
    final defaultBody = bodyStr == null
        ? null
        : Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (!untitledText) ...[
                Row(
                  children: [
                    Text('正文', style: t.sectionLabelStyle),
                    const Spacer(),
                    ?editBody,
                  ],
                ),
                const SizedBox(height: 8),
              ],
              SelectableText(
                bodyStr,
                onSelectionChanged: (selection, _) {
                  _selection = selection.isValid && !selection.isCollapsed
                      ? selection.textInside(bodyStr).trim()
                      : '';
                },
                style: t
                    .textStyle(SynapTextRole.body)
                    .copyWith(height: 1.75, fontSize: untitledText ? 17 : null),
              ),
            ],
          );

    final defaultTrail = untitledText
        ? editBody
        : _writable && !_saving && titled is Map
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

    final composition = _ViewComposition(
      _ViewHost(
        backend: widget.backend,
        matcher: matcher,
        catalog: widget.catalog,
        open: widget.onOpenEntity,
      ),
      Density.page,
      target,
      data,
      pinned: _pinnedViewId,
    );
    final lensMatches = composition.matches;
    final pageFrame = composition.frame(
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
      done: done == true,
      trail: defaultTrail,
      meta: meta,
      body: defaultBody,
      content: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _RecordUses(
            key: ObjectKey(entity),
            host: composition.children,
            backend: widget.backend,
            sourceId: widget.entityId,
            source: entity,
            traits: traits,
            catalog: widget.catalog,
            writable: _writable && !_saving,
            selection: () => _selection,
            onOpenEntity: widget.onOpenEntity,
          ),
          if (showMembers) ...[
            _LiveContainerSlot(
              host: composition.children,
              projection: _membersProjection,
              prefix: [
                {r'$ref': widget.entityId},
              ],
              itemDensity: Density.row,
              header: (_, count, partial) => Text(
                partial ? '成员 · 当前显示 $count' : '成员 · $count',
                style: t.sectionLabelStyle,
              ),
            ),
            const SizedBox(height: 12),
          ],
          if (properties is Map && properties.isNotEmpty) ...[
            Text('属性', style: t.sectionLabelStyle),
            for (final item in properties.entries)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Expanded(
                      child: Text(
                        '${item.key}',
                        style: t.textStyle(SynapTextRole.caption),
                      ),
                    ),
                    Expanded(
                      flex: 2,
                      child: _SynapValueWidget(
                        value: item.value,
                        onOpenEntity: widget.onOpenEntity,
                      ),
                    ),
                  ],
                ),
              ),
          ],
          if (remainingTraits.isNotEmpty) ...[
            Text('更多信息', style: t.sectionLabelStyle),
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
        ],
      ),
    );

    Widget ordinary(Widget body) => SynapScrollCanvas(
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
        body,
        const SizedBox(height: 16),
        _buildHostCheckPanel(entity),
      ],
    );

    // A full-height group replaces the scroll canvas only when the chosen
    // root explicitly declares it. Never open the fallback windows in parallel.
    final root = PageTabs.root(lensMatches, _pinnedViewId);
    if (root == null ||
        traits['std/Context@1']?['members'] is! List ||
        unknownPlugin ||
        heads != 1) {
      return ordinary(composition.root(pageFrame));
    }
    return FutureBuilder<Map<String, dynamic>?>(
      key: ValueKey((
        ObjectKey(widget.backend),
        matcher,
        root,
        widget.entityId,
      )),
      future: matcher.loadAst(widget.backend, root),
      builder: (context, snapshot) {
        if (snapshot.connectionState != ConnectionState.done) {
          return const Center(child: CircularProgressIndicator());
        }
        if (!snapshot.hasData) return ordinary(pageFrame);
        final group = PageTabs.bind(snapshot.data, data);
        if (group == null) return ordinary(composition.root(pageFrame));
        return _SceneStream(
          host: composition.children,
          title: widget.showStreamHeading ? titleStr : null,
          tabs: group.tabs,
          lens: lensMatches.length > 1 || _pinnedViewId != null
              ? _LensMenu(
                  matches: lensMatches,
                  pinnedViewId: _pinnedViewId,
                  onPick: _choice.select,
                )
              : null,
        );
      },
    );
  }
}
