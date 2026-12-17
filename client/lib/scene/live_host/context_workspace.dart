part of '../live_host_views.dart';

/// ============================================================================
/// 情景工作区：标题 / 正文 / 标签就地编辑 + 成员行 + 底部场景终端。
/// ============================================================================
class ContextWorkspaceView extends StatefulWidget {
  const ContextWorkspaceView({
    super.key,
    required this.session,
    required this.contextId,
    this.ai,
    this.onOpenEntity,
  });

  final LiveSessionController session;
  final String contextId;
  final AiController? ai;
  final ValueChanged<String>? onOpenEntity;

  @override
  State<ContextWorkspaceView> createState() => _ContextWorkspaceViewState();
}

class _ContextWorkspaceViewState extends State<ContextWorkspaceView> {
  final _title = TextEditingController();
  final _body = TextEditingController();
  final _tags = TextEditingController();
  final _handledApplied = <String>{};
  final _statuses = <String, String>{};

  Map<String, dynamic>? _entity;
  String? _error;
  bool _loading = true;
  bool _saving = false;
  int? _knownMemberCount;
  Map<String, dynamic>? _catalog;
  ViewMatcher? _matcher;
  int _loadVersion = 0;

  SynapBackend? get _backend => widget.session.backend;

  @override
  void initState() {
    super.initState();
    widget.ai?.addListener(_aiChanged);
    widget.session.addListener(_sessionChanged);
    _knownMemberCount = widget.session
        .contextById(widget.contextId)
        ?.memberCount;
    _rememberStatuses();
    _load();
  }

  @override
  void didUpdateWidget(ContextWorkspaceView old) {
    super.didUpdateWidget(old);
    if (old.ai != widget.ai) {
      old.ai?.removeListener(_aiChanged);
      widget.ai?.addListener(_aiChanged);
      _rememberStatuses();
    }
    if (old.session != widget.session) {
      old.session.removeListener(_sessionChanged);
      widget.session.addListener(_sessionChanged);
    }
    if (old.contextId != widget.contextId || old.session != widget.session) {
      _entity = null;
      _loading = true;
      _handledApplied.clear();
      _knownMemberCount = widget.session
          .contextById(widget.contextId)
          ?.memberCount;
      _load();
    }
  }

  @override
  void dispose() {
    widget.ai?.removeListener(_aiChanged);
    widget.session.removeListener(_sessionChanged);
    _title.dispose();
    _body.dispose();
    _tags.dispose();
    super.dispose();
  }

  void _sessionChanged() {
    final nextCount = widget.session.contextById(widget.contextId)?.memberCount;
    if (nextCount != null && nextCount != _knownMemberCount) {
      _knownMemberCount = nextCount;
      _load();
    }
  }

  void _rememberStatuses() {
    _statuses
      ..clear()
      ..addEntries(
        (widget.ai?.entries ?? const <LiveAiEntry>[]).map(
          (entry) => MapEntry(entry.id, entry.status),
        ),
      );
  }

  Future<void> _load() async {
    final version = ++_loadVersion;
    final backend = _backend;
    if (backend == null) return;
    try {
      final entity = await backend.getEntity(widget.contextId);
      if (!mounted || version != _loadVersion || !identical(backend, _backend))
        return;
      final traits = entity['traits'] is Map
          ? (entity['traits'] as Map).map((k, v) => MapEntry('$k', v))
          : const <String, dynamic>{};
      final titled = traits['std/Titled@1'];
      final hasText = traits['std/HasText@1'];
      final tagged = traits['std/Tagged@1'];
      setState(() {
        _entity = entity;
        _error = null;
        _loading = false;
        _title.text = titled is Map && titled['title'] is String
            ? titled['title'] as String
            : '';
        _body.text = hasText is Map && hasText['body'] is String
            ? hasText['body'] as String
            : '';
        _tags.text = tagged is Map && tagged['tags'] is List
            ? (tagged['tags'] as List).whereType<String>().join('，')
            : '';
      });
    } catch (error) {
      if (mounted && version == _loadVersion && identical(backend, _backend)) {
        setState(() {
          _error = '$error';
          _loading = false;
        });
      }
    }
  }

  Future<void> _call(
    String trait,
    String method,
    Map<String, dynamic> args,
    String ok,
  ) async {
    final backend = _backend;
    if (backend == null || _saving) return;
    setState(() => _saving = true);
    try {
      await backend.callEntity(widget.contextId, trait, method, args);
      if (!mounted || !identical(backend, _backend)) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text(ok)),
      );
      await _load();
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          behavior: SnackBarBehavior.floating,
          content: Text('写入失败：$error'),
        ),
      );
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  List<String> get _tagsValue => _tags.text
      .split(RegExp(r'[,，]'))
      .map((tag) => tag.trim())
      .where((tag) => tag.isNotEmpty)
      .toList();

  /// 终端草稿应用后，把这一轮新建的实体并进当前情景。
  void _aiChanged() {
    final ai = widget.ai;
    if (ai == null) return;
    final previous = Map<String, String>.of(_statuses);
    _rememberStatuses();
    final fresh = ai.entries.where(
      (entry) =>
          entry.sceneId == widget.contextId &&
          entry.status == 'applied' &&
          previous[entry.id] != 'applied' &&
          _handledApplied.add(entry.id),
    );
    final ids = <String>{
      for (final entry in fresh) ...[
        ...entry.outputs.where((id) => id.isNotEmpty && id != widget.contextId),
        for (final sample
            in (entry.changes?['entities']?['sample'] as List? ?? const []))
          if (sample is Map &&
              sample['before'] == null &&
              sample['id'] is String &&
              sample['id'] != widget.contextId)
            sample['id'] as String,
      ],
    };
    if (ids.isEmpty) return;
    _attachMembers(ids.toList());
  }

  Future<void> _attachMembers(List<String> ids) async {
    final backend = _backend;
    if (backend == null) return;
    try {
      for (final id in ids) {
        if (!mounted || !identical(backend, _backend)) return;
        await backend.callEntity(
          widget.contextId,
          'std/Context@1',
          'add_member',
          {
            'member': {r'$ref': id},
          },
        );
      }
      if (mounted) await _load();
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          behavior: SnackBarBehavior.floating,
          content: Text('成员入情景失败：$error'),
        ),
      );
    }
  }

  Widget _fieldLabel(String text) =>
      Text(text, style: SynapTokens.of(context).sectionLabelStyle);

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (_loading) {
      return Center(
        child: CircularProgressIndicator(strokeWidth: 2.5, color: t.accent),
      );
    }
    if (_error != null) {
      return Center(
        child: Text('读取失败：$_error', style: t.textStyle(SynapTextRole.subtitle)),
      );
    }
    final entity = _entity;
    if (entity == null) return const SizedBox.shrink();
    final traits = entity['traits'] is Map
        ? (entity['traits'] as Map).map((k, v) => MapEntry('$k', v))
        : const <String, dynamic>{};
    final contextTrait = traits['std/Context@1'];
    final members = contextTrait is Map && contextTrait['members'] is List
        ? [
            for (final ref in contextTrait['members'] as List)
              if (refIdOf(ref) case final id?) id,
          ]
        : const <String>[];
    final catalog = widget.session.catalog;
    if (!identical(catalog, _catalog) || _matcher == null) {
      _catalog = catalog;
      _matcher = ViewMatcher.fromCatalog(catalog);
    }
    final matcher = _matcher!;
    final open = widget.onOpenEntity ?? widget.session.openEntity;
    final backend = _backend;
    if (backend == null) return const SizedBox.shrink();
    final host = _ViewHost(
      backend: backend,
      matcher: matcher,
      catalog: catalog,
      open: open,
    );
    final composition = _ViewComposition(
      host,
      Density.page,
      ViewTarget(
        id: widget.contextId,
        schema: entity['schema'] as String?,
        traits: _traitValues(traits).keys.toList(),
      ),
      ViewData(entityId: widget.contextId, traits: traits),
    );
    final hasMembers = widget.session.projections.contains(_membersProjection);
    final childHost = composition.children;

    return SynapScrollCanvas(
      maxWidth: 780,
      children: [
        composition.root(
          composition.frame(
            title: _title.text.trim().isEmpty ? '情景' : _title.text,
            body: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    Expanded(child: _fieldLabel('标题')),
                    if (_saving)
                      Text('保存中…', style: t.textStyle(SynapTextRole.caption)),
                  ],
                ),
                const SizedBox(height: 6),
                SynapTextField(
                  controller: _title,
                  hintText: '情景标题',
                  onSubmitted: (_) {
                    if (_title.text.trim().isNotEmpty) {
                      _call('std/Titled@1', 'set_title', {
                        'title': _title.text.trim(),
                      }, '标题已更新');
                    }
                  },
                ),
                const SizedBox(height: 18),
                _fieldLabel('简介'),
                const SizedBox(height: 6),
                SynapTextField(
                  controller: _body,
                  hintText: '这个情景在收纳什么',
                  minLines: 2,
                  maxLines: 5,
                ),
                Align(
                  alignment: Alignment.centerRight,
                  child: SynapButton(
                    label: '保存简介',
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: _saving
                        ? null
                        : () => _call('std/HasText@1', 'set_body', {
                            'body': _body.text,
                          }, '简介已更新'),
                  ),
                ),
                const SizedBox(height: 12),
                _fieldLabel('标签（逗号分隔，首个标签决定侧栏分组）'),
                const SizedBox(height: 6),
                SynapTextField(
                  controller: _tags,
                  hintText: '日常，工作',
                  onSubmitted: (_) => _call('std/Tagged@1', 'set_tags', {
                    'tags': _tagsValue,
                  }, '标签已更新'),
                ),
                Align(
                  alignment: Alignment.centerRight,
                  child: SynapButton(
                    label: '保存标签',
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: _saving
                        ? null
                        : () => _call('std/Tagged@1', 'set_tags', {
                            'tags': _tagsValue,
                          }, '标签已更新'),
                  ),
                ),
              ],
            ),
            content: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _fieldLabel('成员 · ${members.length}'),
                const SizedBox(height: 8),
                if (hasMembers)
                  _LiveContainerSlot(
                    host: childHost,
                    projection: _membersProjection,
                    prefix: [
                      {r'$ref': widget.contextId},
                    ],
                    itemDensity: Density.row,
                  )
                else if (members.isNotEmpty)
                  // Old catalogs expose only the relation, never fabricate a projection.
                  HostContainer(
                    lens: HostLens.row,
                    embedded: true,
                    rows: [
                      for (final id in members)
                        WindowRow(key: id, value: {r'$ref': id}),
                    ],
                    buildRow: (row, density) {
                      final id = refIdOf(row.value)!;
                      return SynapFrame(
                        density: density,
                        title: '打开成员 ${shortId(id)}',
                        onTap: () => open(id),
                      );
                    },
                  )
                else
                  Text('还没有成员。', style: t.textStyle(SynapTextRole.caption)),
              ],
            ),
          ),
        ),
      ],
    );
  }
}
