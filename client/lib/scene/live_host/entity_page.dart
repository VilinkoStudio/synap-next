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
    this.viewport,
  });

  final ValueChanged<String>? onTitle;
  final bool showStreamHeading;
  final SynapBackend backend;
  final String entityId;
  final ValueChanged<String> onOpenEntity;
  final Map<String, dynamic>? catalog;

  /// 页面为该根实体固定的初始视图；用户在本页 SavedViewChoice 里改选后优先。
  final String? pinnedViewId;
  final WorkspaceViewport? viewport;

  @override
  State<LiveEntityPageView> createState() => _LiveEntityPageViewState();
}

const _recordChanged = '页面已换成另一条记录，这里的内容没有保存';

class _LiveEntityPageViewState extends State<LiveEntityPageView> {
  Map<String, dynamic>? _entity;
  Map<String, dynamic>? _schema;
  final Map<String, Map<String, dynamic>> _traitDefs = {};
  String? _error;

  /// 正在进行的保存。换目标会清掉它，迟到的旧保存就解不了新目标的锁。
  Object? _save;
  bool get _saving => _save != null;
  bool _showHostPanel = false;
  bool _editingBody = false;
  String? _bodyEditError;
  final TextEditingController _bodyEditCtrl = TextEditingController();
  String _selection = '';
  int _loadVersion = 0;
  String? _verifiedContextId;

  /// 取不到的根视图每次重建都会重试。已经退回普通页面的就留在普通页面，
  /// 不用加载圈替掉正在读写的内容。
  Object? _failedRoot;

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
    _choice.bind(
      _publishes(widget.catalog, 'synap.settings/view_preferences')
          ? widget.backend
          : null,
      'entity/${widget.entityId}',
    );
  }

  @override
  void dispose() {
    _bodyEditCtrl.dispose();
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
        oldWidget.catalog != widget.catalog ||
        !identical(oldWidget.viewport, widget.viewport)) {
      _entity = null;
      _error = null;
      _traitDefs.clear();
      _save = null;
      _showHostPanel = false;
      _editingBody = false;
      _bodyEditError = null;
      _verifiedContextId = null;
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
      unawaited(_resolveMembership(version));
    } catch (e) {
      if (current()) setState(() => _error = '$e');
    }
  }

  Future<void> _resolveMembership(int version) async {
    final viewport = widget.viewport;
    final workspace = viewport?.workspace;
    final origin = viewport?.origin;
    String? next;
    final pageEntity = viewport?.currentPage?.entityId;
    if (viewport != null &&
        workspace != null &&
        origin != null &&
        workspace.isBoundTo(widget.backend) &&
        origin.isCurrent &&
        pageEntity != null &&
        pageEntity != widget.entityId) {
      try {
        if (await isIdentifiedMember(
          backend: widget.backend,
          contextId: pageEntity,
          memberId: widget.entityId,
        )) {
          next = pageEntity;
        }
      } catch (_) {}
    }
    if (!mounted ||
        version != _loadVersion ||
        !identical(widget.viewport, viewport) ||
        (origin != null && !origin.isCurrent)) {
      return;
    }
    if (_verifiedContextId != next) {
      setState(() => _verifiedContextId = next);
    }
  }

  bool get _boundWorkspace {
    final viewport = widget.viewport;
    return viewport != null && viewport.workspace.isBoundTo(widget.backend);
  }

  bool _canOfferDelete(Map<String, dynamic> entity) {
    final viewport = widget.viewport;
    return _boundWorkspace &&
        viewport!.workspace.canDelete(widget.entityId) &&
        _schema != null &&
        entityAllowsDeletion(entity) &&
        !_saving;
  }

  Future<void> _confirmDelete(Map<String, dynamic> entity) async {
    final viewport = widget.viewport;
    final workspace = viewport?.workspace;
    if (viewport == null || workspace == null || !_canOfferDelete(entity)) {
      return;
    }
    final origin = viewport.origin;
    final generation = workspace.generation;
    final backend = widget.backend;
    final entityId = widget.entityId;
    bool currentTarget() =>
        mounted &&
        identical(_entity, entity) &&
        identical(widget.viewport, viewport) &&
        origin.isCurrent &&
        workspace.isBoundTo(backend) &&
        workspace.generation == generation;
    final target = deletionTargetOf(entity);
    final confirmed = await confirmDeletion(
      context,
      target,
      title: deletionTitleOf(entity, entityId),
    );
    if (!confirmed || !currentTarget()) return;
    try {
      final current = await backend.getEntity(entityId);
      if (!currentTarget()) return;
      if (current['schema'] != entity['schema'] ||
          deletionTargetOf(current) != target ||
          !entityAllowsDeletion(current) ||
          !workspace.canDelete(entityId)) {
        throw StateError('当前记录不能删除');
      }
      await workspace.deleteEntity(entityId);
    } catch (e) {
      if (!mounted || !currentTarget()) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text('删除失败：$e')),
      );
    }
  }

  Future<void> _confirmRemove(Map<String, dynamic> entity) async {
    final viewport = widget.viewport;
    final workspace = viewport?.workspace;
    final contextId = _verifiedContextId;
    if (viewport == null ||
        workspace == null ||
        contextId == null ||
        !_boundWorkspace) {
      return;
    }
    final origin = viewport.origin;
    final generation = workspace.generation;
    final backend = widget.backend;
    final entityId = widget.entityId;
    bool currentTarget() =>
        mounted &&
        identical(_entity, entity) &&
        identical(widget.viewport, viewport) &&
        origin.isCurrent &&
        workspace.isBoundTo(backend) &&
        workspace.generation == generation;
    final confirmed = await confirmDeletion(
      context,
      DeleteTarget.membership,
      title: deletionTitleOf(entity, entityId),
    );
    if (!confirmed || !currentTarget()) return;
    try {
      if (!await isIdentifiedMember(
        backend: backend,
        contextId: contextId,
        memberId: entityId,
      )) {
        throw StateError('成员关系已变化，请重新打开');
      }
      if (!currentTarget() || _verifiedContextId != contextId) return;
      await workspace.removeFromContext(contextId, entityId);
      if (!mounted || !currentTarget()) return;
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          behavior: SnackBarBehavior.floating,
          content: Text('已移出情景'),
        ),
      );
      unawaited(_resolveMembership(_loadVersion));
    } catch (e) {
      if (!mounted || !currentTarget()) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text('移出失败：$e')),
      );
    }
  }

  /// 不常用的和会丢东西的操作收在这里，不和正文抢注意力。
  Widget? _moreActions(
    Map<String, dynamic> entity, {
    VoidCallback? onEditTags,
  }) {
    final danger = SynapTokens.of(context).danger;
    final items = <Widget>[
      if (onEditTags != null)
        MenuItemButton(
          leadingIcon: const Icon(Icons.sell_outlined),
          onPressed: onEditTags,
          child: const Text('编辑标签'),
        ),
      if (_verifiedContextId != null && _boundWorkspace && !_saving)
        MenuItemButton(
          leadingIcon: const Icon(Icons.playlist_remove),
          onPressed: () => _confirmRemove(entity),
          child: Text(DeleteTarget.membership.label),
        ),
      if (_canOfferDelete(entity))
        MenuItemButton(
          leadingIcon: Icon(Icons.delete_outline, color: danger),
          onPressed: () => _confirmDelete(entity),
          child: Text(
            deletionTargetOf(entity).label,
            style: TextStyle(color: danger),
          ),
        ),
    ];
    if (items.isEmpty) return null;
    return MenuAnchor(
      consumeOutsideTap: true,
      alignmentOffset: const Offset(-120, 4),
      menuChildren: items,
      builder: (_, controller, _) => SynapIconButton(
        icon: Icons.more_horiz_rounded,
        tooltip: '更多操作',
        active: controller.isOpen,
        onPressed: () =>
            controller.isOpen ? controller.close() : controller.open(),
      ),
    );
  }

  Future<void> _call(
    String trait,
    String method,
    Map<String, dynamic> args,
    String okMsg,
  ) async {
    if (!_writable || _saving) return;
    final current = _openedRecord();
    final source = _entity;
    final save = Object();
    setState(() => _save = save);
    try {
      await widget.backend.callEntity(widget.entityId, trait, method, args);
      if (!mounted || !current() || source != _entity) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text(okMsg)),
      );
      await _load();
    } catch (e) {
      if (!mounted || !current() || source != _entity) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(behavior: SnackBarBehavior.floating, content: Text('写入失败：$e')),
      );
    } finally {
      _finish(save);
    }
  }

  void _finish(Object save) {
    if (mounted && identical(_save, save)) setState(() => _save = null);
  }

  /// 对话框和全屏编辑打开时的那条记录是否还在这一页上。同 ID 换库不算；
  /// 刷新目录或重读同一条记录不影响。
  bool Function() _openedRecord() {
    final backend = widget.backend;
    final entityId = widget.entityId;
    final bound = _bindingOf(widget.viewport, backend, () => mounted);
    return () =>
        mounted &&
        bound() &&
        identical(widget.backend, backend) &&
        widget.entityId == entityId;
  }

  bool get _writable {
    final e = _entity;
    if (e == null || (widget.viewport != null && !_boundWorkspace)) {
      return false;
    }
    return _canWriteRecord(e) && _schema != null;
  }

  void _startBodyEdit(String currentBody) {
    if (!_writable || _saving) return;
    setState(() {
      _bodyEditCtrl.value = TextEditingValue(
        text: currentBody,
        selection: TextSelection.collapsed(offset: currentBody.length),
      );
      _bodyEditError = null;
      _editingBody = true;
    });
  }

  void _cancelBodyEdit() {
    if (_saving) return;
    setState(() {
      _editingBody = false;
      _bodyEditError = null;
    });
  }

  Future<void> _saveBodyEdit() async {
    if (!_writable || _saving) return;
    final current = _openedRecord();
    final source = _entity;
    final nextBody = _bodyEditCtrl.text;
    final save = Object();
    setState(() {
      _save = save;
      _bodyEditError = null;
    });
    try {
      await widget.backend.callEntity(
        widget.entityId,
        'std/HasText@1',
        'set_body',
        {'body': nextBody},
      );
      if (!mounted || !current() || source != _entity) return;
      setState(() {
        _editingBody = false;
        _bodyEditError = null;
      });
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          behavior: SnackBarBehavior.floating,
          content: Text('正文已更新'),
        ),
      );
      await _load();
    } catch (e) {
      if (!mounted || !current() || source != _entity) return;
      setState(() => _bodyEditError = '写入失败：$e');
    } finally {
      _finish(save);
    }
  }

  Future<void> _openBodyFocusEditor(String titleStr) async {
    final isCurrent = _openedRecord();
    // 详情页可能在全屏路由之前销毁。路由独占控制器，退场动画结束后再释放。
    final editor = TextEditingController.fromValue(_bodyEditCtrl.value);
    final route = MaterialPageRoute<bool>(
      fullscreenDialog: true,
      builder: (ctx) {
        final t = SynapTokens.of(ctx);
        // 记录换掉后不关编辑器，写下的内容还能复制走。
        void save() => isCurrent() && _writable && !_saving
            ? Navigator.pop(ctx, true)
            : ScaffoldMessenger.of(ctx).showSnackBar(
                const SnackBar(
                  behavior: SnackBarBehavior.floating,
                  content: Text(_recordChanged),
                ),
              );
        return Scaffold(
          backgroundColor: t.canvasBg,
          appBar: AppBar(
            title: Text(
              titleStr.isEmpty ? '专注编辑正文' : titleStr,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: t.textStyle(SynapTextRole.title),
            ),
            leading: IconButton(
              tooltip: '退出全屏',
              icon: const Icon(Icons.close_fullscreen_rounded),
              onPressed: () => Navigator.pop(ctx, false),
            ),
            actions: [
              Padding(
                padding: const EdgeInsets.only(right: 12),
                child: SynapButton(
                  label: '保存',
                  kind: SynapButtonKind.primary,
                  compact: true,
                  onPressed: save,
                ),
              ),
            ],
          ),
          body: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 860),
              child: Padding(
                padding: const EdgeInsets.all(16),
                child: SynapMarkdownEditor(
                  controller: editor,
                  expand: true,
                  autofocus: true,
                  hintText: '写下正文，支持 Markdown…',
                  onSubmit: save,
                  onCancel: () => Navigator.pop(ctx, false),
                ),
              ),
            ),
          ),
        );
      },
    );
    unawaited(route.completed.then((_) => editor.dispose()));
    final result = await Navigator.of(context).push(route);
    if (!isCurrent()) return;
    _bodyEditCtrl.value = editor.value;
    if (result == true) await _saveBodyEdit();
  }

  Future<void> _editDialog(
    String title,
    String initial, {
    int maxLines = 8,
    required Future<void> Function(String) onSave,
  }) async {
    final isCurrent = _openedRecord();
    await showDialog<void>(
      context: context,
      builder: (_) => _LiveTextEditDialog(
        title: title,
        initial: initial,
        maxLines: maxLines,
        onSave: (text) async {
          if (!isCurrent() || !_writable || _saving) {
            throw StateError(_recordChanged);
          }
          await onSave(text);
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) => _LiveWorkspaceScope(
    viewport: widget.viewport,
    child: _buildEntityPage(context),
  );

  Widget _buildEntityPage(BuildContext context) {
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

    final showMembers =
        traits['std/Context@1']?['members'] is List &&
        _publishes(widget.catalog, _membersProjection);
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
        _TimeStamp(updated, clock: true),
      if (temporal is Map && isHlc(temporal['at']))
        _TimeStamp(
          (temporal['at'][r'$hlc'] as List).first as int,
          clock: true,
        ),
      if (heads != 1)
        const SynapBadge(label: '多 Head 分叉 · 只读', tone: SynapTone.warn),
      if (unknownPlugin)
        const SynapBadge(label: '定义未加载 · 只读', tone: SynapTone.warn),
      for (final tag in tags)
        SynapBadge(label: '#$tag', tone: SynapTone.neutral),
    ];
    final editTags = _writable && !_saving && tagged is Map
        ? () => _editDialog(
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
          )
        : null;

    final target = _Evidence.entity(widget.entityId, entity);
    final matcher = _matcher;

    final canEditBody = bodyStr != null && _writable && !_saving;
    final editBody = canEditBody && !_editingBody
        ? SynapButton(
            label: '编辑正文',
            icon: Icons.edit_outlined,
            kind: SynapButtonKind.ghost,
            compact: true,
            onPressed: () => _startBodyEdit(bodyStr),
          )
        : null;
    final defaultBody = bodyStr == null
        ? null
        : _editingBody && _writable
        ? Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Text('编辑正文', style: t.sectionLabelStyle),
                  const Spacer(),
                  SynapButton(
                    label: '专注全屏',
                    icon: Icons.open_in_full_rounded,
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: _saving
                        ? null
                        : () => _openBodyFocusEditor(titleStr),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              SynapMarkdownEditor(
                controller: _bodyEditCtrl,
                autofocus: true,
                minHeight: 180,
                hintText: '写下正文，支持 Markdown…',
                onSubmit: _saveBodyEdit,
                onCancel: _cancelBodyEdit,
              ),
              if (_bodyEditError != null) ...[
                const SizedBox(height: 8),
                Text(
                  _bodyEditError!,
                  style: t
                      .textStyle(SynapTextRole.caption)
                      .copyWith(color: t.danger),
                ),
              ],
              const SizedBox(height: 10),
              Row(
                children: [
                  Text(
                    'Ctrl+Enter 保存 · Esc 取消',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                  const Spacer(),
                  SynapButton(
                    label: '取消',
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: _saving ? null : _cancelBodyEdit,
                  ),
                  const SizedBox(width: 8),
                  SynapButton(
                    label: _saving ? '保存中…' : '保存',
                    kind: SynapButtonKind.primary,
                    compact: true,
                    onPressed: _saving ? null : _saveBodyEdit,
                  ),
                ],
              ),
            ],
          )
        : Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              GestureDetector(
                behavior: HitTestBehavior.translucent,
                onDoubleTap: canEditBody ? () => _startBodyEdit(bodyStr) : null,
                child: SynapMarkdownView(
                  data: bodyStr,
                  selectable: true,
                  onSelectionChanged: (text) => _selection = text,
                  baseStyle: t
                      .textStyle(SynapTextRole.body)
                      .copyWith(
                        height: 1.75,
                        fontSize: untitledText ? 17 : null,
                      ),
                ),
              ),
            ],
          );

    final editTitle = !untitledText && _writable && !_saving && titled is Map
        ? SynapIconButton(
            icon: Icons.drive_file_rename_outline_rounded,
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
    final more = _moreActions(entity, onEditTags: editTags);
    final trail = editBody == null && editTitle == null && more == null
        ? null
        : Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 2,
            children: [?editBody, ?editTitle, ?more],
          );

    final backend = widget.backend;
    final composition = _ViewComposition(
      _ViewHost(
        backend: backend,
        matcher: matcher,
        catalog: widget.catalog,
        open: widget.onOpenEntity,
        isCurrent: _bindingOf(
          widget.viewport,
          backend,
          () => mounted && identical(widget.backend, backend),
        ),
      ),
      Density.page,
      target,
      pinned: _pinnedViewId,
      beforeCall: (trait, _) async {
        if (!_writable ||
            _saving ||
            !identical(_entity, entity) ||
            !target.capabilities.contains(trait)) {
          throw StateError('该记录不可写或已变化');
        }
      },
      afterCall: () async {
        if (mounted && identical(_entity, entity)) await _load();
      },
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
      anchorTitle: true,
      trail: trail,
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
              header: (_, count, partial) => _SectionLabel(
                partial ? '成员 · 当前显示 $count' : '成员 · $count',
              ),
            ),
            const SizedBox(height: 20),
          ],
          if (properties is Map && properties.isNotEmpty) ...[
            const _SectionLabel('属性'),
            for (final item in properties.entries)
              Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: SynapLayout.inset,
                  vertical: 6,
                ),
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
            const _SectionLabel('更多信息'),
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
      maxWidth: SynapLayout.column,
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
        const SizedBox(height: 24),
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
    final slot = (ObjectKey(widget.backend), matcher, root, widget.entityId);
    return FutureBuilder<Map<String, dynamic>?>(
      key: ValueKey(slot),
      future: matcher.loadAst(widget.backend, root),
      builder: (context, snapshot) {
        if (snapshot.connectionState != ConnectionState.done &&
            _failedRoot != slot) {
          return Center(
            child: CircularProgressIndicator(strokeWidth: 2.5, color: t.accent),
          );
        }
        if (!snapshot.hasData) {
          _failedRoot = slot;
          return ordinary(pageFrame);
        }
        final group = PageTabs.bind(snapshot.data, composition.data);
        if (group == null) return ordinary(composition.root(pageFrame));
        return _SceneStream(
          host: composition.children,
          title: widget.showStreamHeading ? titleStr : null,
          tabs: group.tabs,
          actions: more,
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
