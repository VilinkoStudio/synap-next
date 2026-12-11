import 'dart:convert';

import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/synap_backend.dart';
import '../design/synap_kit.dart';
import '../design/synap_logo.dart';
import '../design/synap_tokens.dart';
import '../store/range_store.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart'
    show fieldLabel, formatTime, isHlc, isTypedRef, prettify, refIdOf, shortId;
import 'scene_model.dart';
import 'synap_frame.dart';

/// 纯 Flutter 宿主默认渲染兜底（零 UI 插件、直接消费真实 `SynapBackend` + `RangeStore`）。
///
/// 严格对齐：
/// - 011 默认视图：列表只读投影覆盖值，详情按实际 Trait 渲染并保留宿主检查区；
/// - 012 默认八槽卡框：所有行/卡片/详情统一走 `SynapFrame` × 四档密度；
/// - 全平台零分支：只依赖 `SynapTokens` + `SynapKit`。
class LiveHostStage extends StatelessWidget {
  const LiveHostStage({
    super.key,
    required this.session,
    required this.onOpenSettings,
    required this.onSwitchToDemo,
  });

  final LiveSessionController session;
  final VoidCallback onOpenSettings;
  final VoidCallback onSwitchToDemo;

  Future<void> _createNew(BuildContext context, {String? initialSchema}) async {
    final backend = session.backend;
    if (backend == null) return;
    final id = await openCreateForm(context, backend, session.catalog);
    if (id != null && context.mounted) {
      session.openEntity(id);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);

    if (session.connecting) {
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            CircularProgressIndicator(strokeWidth: 2.5, color: t.accent),
            const SizedBox(height: 12),
            Text(
              session.mode == BackendMode.localFfi
                  ? '正在打开本地内置库…'
                  : '正在连接远端节点 ${session.nodeUrl}…',
              style: t.textStyle(SynapTextRole.subtitle),
            ),
          ],
        ),
      );
    }

    if (session.error != null || session.backend == null) {
      return Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 480),
          child: Padding(
            padding: const EdgeInsets.all(24),
            child: SynapSurface(
              padding: const EdgeInsets.all(20),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Icon(Icons.cloud_off_rounded, size: 20, color: t.warn),
                      const SizedBox(width: 8),
                      Text('暂未连接到 Synap 后端',
                          style: t.textStyle(SynapTextRole.title)),
                    ],
                  ),
                  const SizedBox(height: 10),
                  Text(
                    session.error ?? '尚未初始化后端连接。',
                    style: t.textStyle(SynapTextRole.caption)
                        .copyWith(height: 1.55),
                  ),
                  const SizedBox(height: 16),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      SynapButton(
                        label: '重试连接',
                        icon: Icons.refresh_rounded,
                        kind: SynapButtonKind.primary,
                        compact: true,
                        onPressed: session.connect,
                      ),
                      SynapButton(
                        label: '连接设置',
                        icon: Icons.tune_rounded,
                        kind: SynapButtonKind.secondary,
                        compact: true,
                        onPressed: onOpenSettings,
                      ),
                      SynapButton(
                        label: '切到离线演示模式',
                        kind: SynapButtonKind.ghost,
                        compact: true,
                        onPressed: onSwitchToDemo,
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ),
      );
    }

    // 1. 面包屑栈非空 → 实体详情（Density.page，默认 Trait 兜底渲染）
    final entityId = session.currentEntityId;
    if (entityId != null) {
      return LiveEntityPageView(
        key: ValueKey(entityId),
        backend: session.backend!,
        entityId: entityId,
        onOpenEntity: session.openEntity,
      );
    }

    // 2. 无投影空库 → 居中起步引导页
    final activeProjection = session.activeView;
    if (activeProjection == null) {
      return _LiveEmptyWelcome(
        session: session,
        onOpenSettings: onOpenSettings,
        onSwitchToDemo: onSwitchToDemo,
      );
    }

    // 3. 任意投影视图（RangeStore 实时订阅 + 列表/卡片 Lens 切换）
    return _LiveProjectionView(
      session: session,
      projection: activeProjection,
      lens: session.projectionLens,
      onCreateNew: () => _createNew(context),
    );
  }
}

/// ============================================================================
/// 1. 全新空库起步引导（003 §七）：避免新用户面对一片空白无所适从
/// ============================================================================
class _LiveEmptyWelcome extends StatelessWidget {
  const _LiveEmptyWelcome({
    required this.session,
    required this.onOpenSettings,
    required this.onSwitchToDemo,
  });

  final LiveSessionController session;
  final VoidCallback onOpenSettings;
  final VoidCallback onSwitchToDemo;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(28),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 540),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              const SynapLogoMark(size: 56),
              const SizedBox(height: 16),
              Text('欢迎来到 Synap', style: t.pageTitleStyle),
              const SizedBox(height: 8),
              Text(
                '当前库（${session.serverName}）还没有任何投影页面。'
                '待内核内置时间流（sys/timeline）或装入插件后，这里会自动直接进入你的记录流。',
                textAlign: TextAlign.center,
                style: t.textStyle(SynapTextRole.subtitle)
                    .copyWith(height: 1.55),
              ),
              const SizedBox(height: 24),
              SynapSurface(
                padding: const EdgeInsets.all(14),
                onTap: onOpenSettings,
                child: Row(
                  children: [
                    Icon(Icons.dns_outlined, size: 20, color: t.accent),
                    const SizedBox(width: 12),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text('连接已有远端节点',
                              style: t.textStyle(SynapTextRole.title)),
                          const SizedBox(height: 2),
                          Text('指向正在运行的 synap-node（如 http://127.0.0.1:8790）直接浏览真实数据',
                              style: t.textStyle(SynapTextRole.caption)),
                        ],
                      ),
                    ),
                    Icon(Icons.chevron_right_rounded,
                        size: 18, color: t.textMuted),
                  ],
                ),
              ),
              const SizedBox(height: 10),
              SynapSurface(
                padding: const EdgeInsets.all(14),
                onTap: onSwitchToDemo,
                child: Row(
                  children: [
                    Icon(Icons.auto_awesome_outlined, size: 20, color: t.ok),
                    const SizedBox(width: 12),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text('先体验离线示例工作区',
                              style: t.textStyle(SynapTextRole.title)),
                          const SizedBox(height: 2),
                          Text('预览今日、待办、情景文档、每周账单与底部场景终端的完整交互',
                              style: t.textStyle(SynapTextRole.caption)),
                        ],
                      ),
                    ),
                    Icon(Icons.chevron_right_rounded,
                        size: 18, color: t.textMuted),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// ============================================================================
/// 2. 任意投影视图：RangeStore 实时窗口 + 零插件 SynapFrame(row / card) 渲染
/// ============================================================================
class _LiveProjectionView extends StatefulWidget {
  const _LiveProjectionView({
    required this.session,
    required this.projection,
    required this.lens,
    required this.onCreateNew,
  });

  final LiveSessionController session;
  final String projection;
  final String lens;
  final VoidCallback onCreateNew;

  @override
  State<_LiveProjectionView> createState() => _LiveProjectionViewState();
}

class _LiveProjectionViewState extends State<_LiveProjectionView> {
  final ScrollController _scroll = ScrollController();

  @override
  void initState() {
    super.initState();
    _scroll.addListener(_onScroll);
  }

  @override
  void dispose() {
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    super.dispose();
  }

  void _onScroll() {
    final s = widget.session.store;
    if (s == null || s.loadingMore || !_scroll.hasClients) return;
    if (s.hasMore && _scroll.position.extentAfter < 600) s.loadMore();
    if (s.canLoadBefore && _scroll.position.extentBefore < 300) s.loadBefore();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final store = widget.session.store;
    final rows = store?.rows ?? const <WindowRow>[];
    final isCard = widget.lens == 'card';

    return LayoutBuilder(
      builder: (context, constraints) {
        final hPad = constraints.maxWidth < 600 ? 16.0 : 32.0;
        final maxWidth = isCard ? 1120.0 : 820.0;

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
                                Text(widget.projection,
                                    style: t.pageTitleStyle),
                                const SizedBox(height: 4),
                                Text(
                                  '默认投影渲染（只读覆盖值，滚动零 getEntity）· 已加载 ${rows.length} 条',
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
                          strokeWidth: 2.5, color: t.accent),
                    )
                  : rows.isEmpty
                      ? Center(
                          child: Padding(
                            padding: const EdgeInsets.all(24),
                            child: Text(
                              '该投影当前没有记录',
                              style: t.textStyle(SynapTextRole.subtitle),
                            ),
                          ),
                        )
                      : isCard
                          ? _buildCardList(
                              context, rows, store, hPad, maxWidth)
                          : _buildRowList(context, rows, store, hPad, maxWidth),
            ),
          ],
        );
      },
    );
  }

  Widget _buildRowList(
    BuildContext context,
    List<WindowRow> rows,
    RangeStore store,
    double hPad,
    double maxWidth,
  ) {
    return ListView.builder(
      controller: _scroll,
      padding: EdgeInsets.fromLTRB(hPad, 4, hPad, 64),
      itemCount: rows.length + (store.hasMore ? 1 : 0),
      findChildIndexCallback: (key) {
        final vk = key as ValueKey<String>?;
        if (vk == null) return null;
        final i = rows.indexWhere((r) => r.key == vk.value);
        return i < 0 ? null : i;
      },
      itemBuilder: (context, i) {
        if (i >= rows.length) {
          return const Padding(
            padding: EdgeInsets.all(16),
            child: Center(child: CircularProgressIndicator(strokeWidth: 2)),
          );
        }
        final row = rows[i];
        return Center(
          key: ValueKey(row.key),
          child: ConstrainedBox(
            constraints: BoxConstraints(maxWidth: maxWidth),
            child: Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: _DefaultRowFrame(
                row: row,
                density: Density.row,
                onOpenEntity: widget.session.openEntity,
              ),
            ),
          ),
        );
      },
    );
  }

  Widget _buildCardList(
    BuildContext context,
    List<WindowRow> rows,
    RangeStore store,
    double hPad,
    double maxWidth,
  ) {
    return SingleChildScrollView(
      controller: _scroll,
      padding: EdgeInsets.fromLTRB(hPad, 4, hPad, 64),
      child: Center(
        child: ConstrainedBox(
          constraints: BoxConstraints(maxWidth: maxWidth),
          child: LayoutBuilder(
            builder: (context, constraints) {
              final cols = constraints.maxWidth >= 900
                  ? 3
                  : constraints.maxWidth >= 560
                      ? 2
                      : 1;
              if (cols == 1) {
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (var i = 0; i < rows.length; i++) ...[
                      if (i > 0) const SizedBox(height: 10),
                      _DefaultRowFrame(
                        key: ValueKey(rows[i].key),
                        row: rows[i],
                        density: Density.card,
                        onOpenEntity: widget.session.openEntity,
                      ),
                    ],
                  ],
                );
              }
              final columns = List.generate(cols, (_) => <Widget>[]);
              for (var i = 0; i < rows.length; i++) {
                columns[i % cols].add(
                  _DefaultRowFrame(
                    key: ValueKey(rows[i].key),
                    row: rows[i],
                    density: Density.card,
                    onOpenEntity: widget.session.openEntity,
                  ),
                );
              }
              return Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  for (var c = 0; c < cols; c++) ...[
                    if (c > 0) const SizedBox(width: 12),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          for (var j = 0; j < columns[c].length; j++) ...[
                            if (j > 0) const SizedBox(height: 12),
                            columns[c][j],
                          ],
                        ],
                      ),
                    ),
                  ],
                ],
              );
            },
          ),
        ),
      ),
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
  });

  final WindowRow row;
  final Density density;
  final ValueChanged<String> onOpenEntity;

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
    final openId = refIdOf(map['id']);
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
    final atMs = map['at_ms'];
    if (atMs is int) {
      meta.add(Text(formatTime(atMs), style: t.textStyle(SynapTextRole.caption)));
    } else if (isHlc(map['at'])) {
      final ms = (map['at'][r'$hlc'] as List).first;
      if (ms is int) {
        meta.add(Text(formatTime(ms), style: t.textStyle(SynapTextRole.caption)));
      }
    }
    for (final k in const ['kind', 'subject', 'status']) {
      final val = map[k];
      if (val is String && val.trim().isNotEmpty) {
        meta.add(SynapBadge(
          label: val,
          tone: k == 'kind' ? SynapTone.accent : SynapTone.neutral,
        ));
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
      body: density == Density.card && excerpt != null && excerpt != title
          ? Text(
              excerpt,
              maxLines: 4,
              overflow: TextOverflow.ellipsis,
              style: t.textStyle(SynapTextRole.body),
            )
          : null,
      figures: figures,
      trail: openId == null
          ? null
          : Icon(Icons.chevron_right_rounded, size: 17, color: t.textMuted),
      onTap: openId == null ? null : () => onOpenEntity(openId),
    );
  }
}

/// ============================================================================
/// 3. 零插件默认实体详情页（011 + 012 `SynapFrame(density: Density.page)`）
/// ============================================================================
class LiveEntityPageView extends StatefulWidget {
  const LiveEntityPageView({
    super.key,
    required this.backend,
    required this.entityId,
    required this.onOpenEntity,
  });

  final SynapBackend backend;
  final String entityId;
  final ValueChanged<String> onOpenEntity;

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

  @override
  void initState() {
    super.initState();
    _load();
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
        SnackBar(
          behavior: SnackBarBehavior.floating,
          content: Text('写入失败：$e'),
        ),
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
      return _LiveScrollCanvas(
        maxWidth: 760,
        children: [
          SynapSurface(
            subtle: true,
            child: Text('这条记录已删除（墓碑仍保留以防断链）。',
                style: t.textStyle(SynapTextRole.body)),
          ),
          const SizedBox(height: 16),
          _buildHostCheckPanel(entity),
        ],
      );
    }

    if (entity['error'] is String) {
      return _LiveScrollCanvas(
        maxWidth: 760,
        children: [
          SynapSurface(
            subtle: true,
            child: Text('所属插件未加载，仅显示宿主原始证据：${entity['error']}',
                style: t.textStyle(SynapTextRole.body)),
          ),
          const SizedBox(height: 16),
          _buildHostCheckPanel(entity),
        ],
      );
    }

    final traits =
        (entity['traits'] as Map? ?? {}).map((k, v) => MapEntry('$k', v));
    final titled = traits['std/Titled@1'];
    final hasText = traits['std/HasText@1'];
    final checkable = traits['std/Checkable@1'];
    final tagged = traits['std/Tagged@1'];
    final temporal = traits['std/Temporal@1'];

    final titleStr = (titled is Map &&
            titled['title'] is String &&
            (titled['title'] as String).trim().isNotEmpty)
        ? (titled['title'] as String).trim()
        : (hasText is Map &&
                hasText['body'] is String &&
                (hasText['body'] as String).trim().isNotEmpty)
            ? (hasText['body'] as String).trim().split('\n').first
            : '记录 ${shortId(widget.entityId)}…';

    final bodyStr =
        hasText is Map && hasText['body'] is String ? hasText['body'] as String : null;
    final done =
        checkable is Map && checkable['done'] is bool ? checkable['done'] as bool : null;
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
      for (final tag in tags) SynapBadge(label: '#$tag', tone: SynapTone.neutral),
      if (_writable && !_saving && tagged is Map)
        SynapBadge(
          label: '编辑标签',
          icon: Icons.edit_outlined,
          tone: SynapTone.neutral,
          onTap: () => _editDialog(
            '编辑标签（逗号分隔）',
            tags.join('，'),
            maxLines: 2,
            onSave: (v) => _call(
              'std/Tagged@1',
              'set_tags',
              {
                'tags': v
                    .split(RegExp(r'[,，]'))
                    .map((e) => e.trim())
                    .where((e) => e.isNotEmpty)
                    .toList(),
              },
              '标签已更新',
            ),
          ),
        ),
    ];

    return _LiveScrollCanvas(
      maxWidth: 780,
      children: [
        SynapFrame(
          density: Density.page,
          lead: done == null
              ? null
              : SynapCheckbox(
                  value: done,
                  onChanged: !_writable || _saving
                      ? null
                      : (next) => _call(
                            'std/Checkable@1',
                            'set_done',
                            {'done': next},
                            next ? '已标记完成' : '已重新打开',
                          ),
                ),
          title: titleStr,
          titleStrikethrough: done == true,
          trail: _writable && !_saving && titled is Map
              ? SynapIconButton(
                  icon: Icons.edit_outlined,
                  tooltip: '编辑标题',
                  onPressed: () => _editDialog(
                    '编辑标题',
                    titleStr,
                    maxLines: 2,
                    onSave: (v) => _call(
                      'std/Titled@1',
                      'set_title',
                      {'title': v.trim()},
                      '标题已更新',
                    ),
                  ),
                )
              : null,
          meta: meta,
          body: bodyStr == null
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
                              onSave: (v) => _call(
                                'std/HasText@1',
                                'set_body',
                                {'body': v},
                                '正文已更新',
                              ),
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
                ),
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
        ),
      ],
    );
  }

  Widget _buildHostCheckPanel(Map<String, dynamic> entity) {
    final t = SynapTokens.of(context);
    final fields = entity['fields'];
    final history = entity['history'];

    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          MouseRegion(
            cursor: SystemMouseCursors.click,
            child: GestureDetector(
              onTap: () => setState(() => _showHostPanel = !_showHostPanel),
              child: Row(
                children: [
                  Icon(
                    _showHostPanel
                        ? Icons.keyboard_arrow_down_rounded
                        : Icons.keyboard_arrow_right_rounded,
                    size: 18,
                    color: t.textMuted,
                  ),
                  const SizedBox(width: 6),
                  Text('宿主原始证据检查区（fields / history / JSON）',
                      style: t.textStyle(SynapTextRole.subtitle)),
                ],
              ),
            ),
          ),
          if (_showHostPanel) ...[
            const SizedBox(height: 12),
            if (fields is Map && fields.isNotEmpty) ...[
              Text('FIELDS', style: t.sectionLabelStyle),
              const SizedBox(height: 6),
              for (final k in fields.keys.map((e) => '$e').toList()..sort())
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      SizedBox(
                        width: 112,
                        child: Text(
                          k,
                          style: t.textStyle(SynapTextRole.code)
                              .copyWith(color: t.textMuted),
                        ),
                      ),
                      Expanded(
                        child: _SynapValueWidget(
                          value: fields[k],
                          onOpenEntity: widget.onOpenEntity,
                        ),
                      ),
                    ],
                  ),
                ),
            ],
            if (history is List && history.isNotEmpty) ...[
              const SizedBox(height: 10),
              Text('HISTORY (${history.length})', style: t.sectionLabelStyle),
              const SizedBox(height: 6),
              for (final h in history.whereType<Map>())
                Padding(
                  padding: const EdgeInsets.only(bottom: 4),
                  child: Text(
                    '${'${h['block']}'.substring(0, '${h['block']}'.length.clamp(0, 12))} · '
                    '${h['at_ms'] is int ? formatTime(h['at_ms'] as int) : ''}'
                    '${h['deleted'] == true ? ' · 已删除' : ''}',
                    style: t.textStyle(SynapTextRole.code)
                        .copyWith(fontSize: 11.5, color: t.textSecondary),
                  ),
                ),
            ],
            const SizedBox(height: 10),
            Text('RAW JSON', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            SelectableText(
              const JsonEncoder.withIndent('  ').convert(entity),
              style: t.textStyle(SynapTextRole.code).copyWith(fontSize: 11.5),
            ),
          ],
        ],
      ),
    );
  }
}

class _LiveTraitCard extends StatelessWidget {
  const _LiveTraitCard({
    required this.traitId,
    required this.traitDef,
    required this.value,
    required this.onOpenEntity,
  });

  final String traitId;
  final Map<String, dynamic>? traitDef;
  final dynamic value;
  final ValueChanged<String> onOpenEntity;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final doc = traitDef?['doc'];
    final header = doc is String && doc.isNotEmpty ? doc : traitId;

    return SynapSurface(
      padding: const EdgeInsets.all(14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(header, style: t.textStyle(SynapTextRole.title)),
              ),
              if (header != traitId)
                SynapBadge(label: traitId, tone: SynapTone.neutral),
            ],
          ),
          const SizedBox(height: 10),
          if (value is Map && value.containsKey('error'))
            Text('抽取失败：${value['error']}',
                style: t.textStyle(SynapTextRole.caption)
                    .copyWith(color: t.danger))
          else if (value is Map)
            for (final k in value.keys.map((e) => '$e').toList()..sort())
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SizedBox(
                      width: 104,
                      child: Text(
                        fieldLabel(traitId, k),
                        style: t.textStyle(SynapTextRole.caption),
                      ),
                    ),
                    Expanded(
                      child: _SynapValueWidget(
                        value: value[k],
                        onOpenEntity: onOpenEntity,
                      ),
                    ),
                  ],
                ),
              )
          else
            _SynapValueWidget(value: value, onOpenEntity: onOpenEntity),
        ],
      ),
    );
  }
}

/// 011 规范值渲染：支持 `$ref` 胶囊跳转、`$hlc` 时间格式化、标量、列表与嵌套 Map。
class _SynapValueWidget extends StatelessWidget {
  const _SynapValueWidget({
    required this.value,
    required this.onOpenEntity,
  });

  final dynamic value;
  final ValueChanged<String> onOpenEntity;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final v = value;
    if (v == null) return Text('-', style: t.textStyle(SynapTextRole.caption));
    if (v is bool) {
      return SynapBadge(
        label: v ? '是' : '否',
        tone: v ? SynapTone.ok : SynapTone.neutral,
      );
    }
    if (v is num) {
      return Text(
        '$v',
        style: t.textStyle(SynapTextRole.body).copyWith(
          fontFeatures: const [FontFeature.tabularFigures()],
        ),
      );
    }
    if (v is String) {
      return SelectableText(v, style: t.textStyle(SynapTextRole.body));
    }
    if (isTypedRef(v)) {
      final ref = refIdOf(v)!;
      return SynapBadge(
        label: '记录 ${shortId(ref)}…',
        icon: Icons.link_rounded,
        tone: SynapTone.accent,
        onTap: () => onOpenEntity(ref),
      );
    }
    if (isHlc(v)) {
      final ms = (v[r'$hlc'] as List).first;
      if (ms is int) {
        return Text(formatTime(ms), style: t.textStyle(SynapTextRole.body));
      }
    }
    if (v is List) {
      if (v.isEmpty) {
        return Text('空列表', style: t.textStyle(SynapTextRole.caption));
      }
      if (v.every((e) => e is String)) {
        return Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final s in v.cast<String>())
              SynapBadge(label: s, tone: SynapTone.neutral),
          ],
        );
      }
      if (v.every(isTypedRef)) {
        return Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final e in v)
              _SynapValueWidget(value: e, onOpenEntity: onOpenEntity),
          ],
        );
      }
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (final item in v.take(6))
            Padding(
              padding: const EdgeInsets.only(bottom: 4),
              child: _SynapValueWidget(value: item, onOpenEntity: onOpenEntity),
            ),
          if (v.length > 6)
            Text('…还有 ${v.length - 6} 项',
                style: t.textStyle(SynapTextRole.caption)),
        ],
      );
    }
    return SelectableText('$v', style: t.textStyle(SynapTextRole.code));
  }
}

class _LiveScrollCanvas extends StatelessWidget {
  const _LiveScrollCanvas({required this.maxWidth, required this.children});

  final double maxWidth;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final hPad = constraints.maxWidth < 600 ? 16.0 : 32.0;
        return SingleChildScrollView(
          padding: EdgeInsets.fromLTRB(hPad, 24, hPad, 64),
          child: Center(
            child: ConstrainedBox(
              constraints: BoxConstraints(maxWidth: maxWidth),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: children,
              ),
            ),
          ),
        );
      },
    );
  }
}

class _LiveTextEditDialog extends StatefulWidget {
  const _LiveTextEditDialog({
    required this.title,
    required this.initial,
    required this.maxLines,
    required this.onSave,
  });

  final String title;
  final String initial;
  final int maxLines;
  final Future<void> Function(String) onSave;

  @override
  State<_LiveTextEditDialog> createState() => _LiveTextEditDialogState();
}

class _LiveTextEditDialogState extends State<_LiveTextEditDialog> {
  late final TextEditingController _ctrl =
      TextEditingController(text: widget.initial);
  String? _err;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(widget.title),
      content: SizedBox(
        width: 520,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            SynapTextField(
              controller: _ctrl,
              maxLines: widget.maxLines,
              autofocus: true,
            ),
            if (_err != null) ...[
              const SizedBox(height: 8),
              Text(_err!, style: const TextStyle(color: Colors.red)),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          label: '取消',
          kind: SynapButtonKind.ghost,
          compact: true,
          onPressed: () => Navigator.pop(context),
        ),
        SynapButton(
          label: '保存',
          kind: SynapButtonKind.primary,
          compact: true,
          onPressed: () async {
            try {
              await widget.onSave(_ctrl.text);
              if (mounted) Navigator.pop(context);
            } catch (e) {
              if (mounted) setState(() => _err = '$e');
            }
          },
        ),
      ],
    );
  }
}
