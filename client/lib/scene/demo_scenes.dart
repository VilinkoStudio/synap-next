import 'package:flutter/material.dart';

import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'scene_model.dart';
import 'synap_frame.dart';

/// 场景舞台总路由：所有平台 100% 共享这一份内部页面代码，零平台分支。
///
/// 未来接入真实 `SynapBackend` + 声明式 `view` 解释器时，
/// 这里会从 `ViewRegistry` 与 `RangeStore` 装配同样的 `SynapFrame` 与标准容器。
class SceneStage extends StatelessWidget {
  const SceneStage({
    super.key,
    required this.state,
    required this.onQuickCapture,
    this.sceneId,
    this.entityId,
  });

  final String? sceneId;
  final String? entityId;
  final WorkspaceState state;
  final VoidCallback onQuickCapture;

  @override
  Widget build(BuildContext context) {
    // 若面包屑栈非空，说明用户点开了某个实体 → 推到 `Density.page`
    final pageEntity = sceneId == null ? state.currentPageEntity : entityId == null ? null : state.entityById(entityId!);
    if (pageEntity != null) {
      return _EntityPageStage(state: state, entity: pageEntity);
    }

    final scene = state.scenes.firstWhere((s) => s.id == sceneId, orElse: () => state.activeScene);
    final lens = state.activeLensFor(scene.id);

    return switch (scene.id) {
      'home' => _HomeScene(state: state, onQuickCapture: onQuickCapture),
      'today' => _TodayScene(state: state, onQuickCapture: onQuickCapture),
      'attention' => _AttentionScene(state: state),
      'ctx_japan' || 'ctx_synap' => _ContextScene(
          state: state,
          contextId: scene.entityId ?? scene.id,
          lens: lens,
          onQuickCapture: onQuickCapture,
        ),
      'notes' => _NotesScene(state: state, lens: lens),
      'todos' => _TodosScene(state: state, lens: lens),
      'weekly_budget' => _WeeklyBudgetScene(state: state, lens: lens),
      'coffee' => _CoffeeScene(state: state, lens: lens),
      _ => _HomeScene(state: state, onQuickCapture: onQuickCapture),
    };
  }
}

/// 公共实体渲染器：模拟 012 `host.embed(entity, density: ...)`。
///
/// 按 `ViewRegistry` 命中情况将专属插件槽位（如咖啡萃取曲线、星级、金额徽章）
/// 注入到宿主的唯一八槽卡框 `SynapFrame` 中；关闭 `preferPluginSlots` 即呈现
/// 卸掉定制 UI 后的自动降级效果。
Widget renderEntity({
  required BuildContext context,
  required WorkspaceState state,
  required DemoEntity entity,
  required Density density,
  bool preferPluginSlots = true,
  bool embedded = false,
  VoidCallback? onTap,
}) {
  final t = SynapTokens.of(context);
  final selected = state.inspectedEntityId == entity.id && state.inspectorOpen;

  // 1. lead 槽：Checkable 优先给勾选框，其余给柔和类型图标
  Widget lead;
  if (entity.done != null) {
    lead = SynapCheckbox(
      value: entity.done!,
      onChanged: (next) => state.toggleDone(entity.id, next),
    );
  } else {
    lead = Icon(
      _iconForSchema(entity.schemaId),
      size: density == Density.chip ? 14 : 17,
      color: _colorForSchema(entity.schemaId, t),
    );
  }

  // 2. meta 槽：时间 + 标签 + Attention 徽标
  final meta = <Widget>[
    Text(
      formatShortDate(entity.at),
      style: t.textStyle(SynapTextRole.caption),
    ),
    if (entity.attentionReason != null && entity.done != true)
      SynapBadge(
        label: entity.attentionReason!,
        tone: SynapTone.warn,
        icon: Icons.notifications_active_outlined,
      ),
    for (final tag in entity.tags)
      SynapBadge(label: '#$tag', tone: SynapTone.neutral),
  ];

  // 3. trail 槽：按插件特异性匹配（评分 / 金额 / 状态）
  Widget? trail;
  if (preferPluginSlots && entity.rating != null && density != Density.chip) {
    trail = SynapStarRating(
      value: entity.rating!,
      onChanged: (v) => state.setRating(entity.id, v),
    );
  } else if (entity.amountCny != null && density != Density.chip) {
    trail = SynapBadge(
      label: '¥${entity.amountCny!.toStringAsFixed(0)}',
      tone: SynapTone.accent,
    );
  }

  // 4. body & figures 槽：按紧耦合插件或通用正文渲染
  Widget? body;
  final figures = <Widget>[];
  if (density == Density.card || density == Density.page) {
    if (preferPluginSlots && entity.brewParams != null) {
      final p = entity.brewParams!;
      final curve = (p['curve'] as List?)?.cast<num>().map((e) => e.toDouble()).toList() ??
          const <double>[];
      body = Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              SynapMetric(label: '粉水比', value: '${p['ratio'] ?? '-'}'),
              SynapMetric(label: '水温', value: '${p['temp_c'] ?? '-'}', unit: '°C'),
              SynapMetric(label: '耗时', value: '${p['seconds'] ?? '-'}', unit: 's'),
            ],
          ),
          if (curve.isNotEmpty) ...[
            const SizedBox(height: 10),
            _SparklineBox(points: curve, label: '萃取流速曲线 · ${p['bean'] ?? ''}'),
          ],
          if (entity.body.isNotEmpty) ...[
            const SizedBox(height: 10),
            Text(
              entity.body,
              maxLines: density == Density.card ? 3 : null,
              overflow: density == Density.card ? TextOverflow.ellipsis : null,
              style: t.textStyle(SynapTextRole.body),
            ),
          ],
        ],
      );
    } else {
      // 通用默认降级：把量化字段直接落到 figures 槽，正文走普通段落
      if (entity.brewParams != null) {
        final p = entity.brewParams!;
        figures.addAll([
          SynapMetric(label: 'bean', value: '${p['bean'] ?? '-'}'),
          SynapMetric(label: 'ratio', value: '${p['ratio'] ?? '-'}'),
          SynapMetric(label: 'temp_c', value: '${p['temp_c'] ?? '-'}'),
          SynapMetric(label: 'seconds', value: '${p['seconds'] ?? '-'}'),
        ]);
      }
      if (entity.amountCny != null) {
        figures.add(SynapMetric(
          label: entity.expenseCategory ?? '支出',
          value: '¥${entity.amountCny!.toStringAsFixed(0)}',
        ));
      }
      if (entity.body.isNotEmpty) {
        body = Text(
          entity.body,
          maxLines: density == Density.card ? 4 : null,
          overflow: density == Density.card ? TextOverflow.ellipsis : null,
          style: t.textStyle(SynapTextRole.body),
        );
      }
    }
  }

  return SynapFrame(
    density: density,
    lead: lead,
    title: entity.title,
    titleStrikethrough: entity.done == true,
    meta: meta,
    body: body,
    figures: figures,
    trail: trail,
    selected: selected,
    embedded: embedded,
    onTap: onTap ?? () => (DemoPageNavigation.maybeOf(context)?.openEntity ?? state.openEntity)(entity.id),
  );
}

IconData _iconForSchema(String schemaId) {
  if (schemaId.startsWith('finance/')) return Icons.payments_outlined;
  if (schemaId.startsWith('coffee/')) return Icons.coffee_outlined;
  if (schemaId.startsWith('std/context')) return Icons.folder_special_outlined;
  if (schemaId.startsWith('std/task')) return Icons.check_circle_outline_rounded;
  return Icons.article_outlined;
}

Color _colorForSchema(String schemaId, SynapTokens t) {
  if (schemaId.startsWith('finance/')) return t.ok;
  if (schemaId.startsWith('coffee/')) return t.warn;
  if (schemaId.startsWith('std/context')) return t.accent;
  return t.textMuted;
}

/// ============================================================================
/// 1. 首页概览：根布局实体的 `page` 展开，子视图实例以 `card` 密度排成磁贴
/// ============================================================================
class _HomeScene extends StatelessWidget {
  const _HomeScene({required this.state, required this.onQuickCapture});

  final WorkspaceState state;
  final VoidCallback onQuickCapture;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final openTodos = state.allEntities.where((e) => e.done == false).take(4).toList();
    final attention = state.allEntities
        .where((e) => e.attentionReason != null && e.done != true)
        .take(3)
        .toList();
    final recentNotes = state.allEntities
        .where((e) => e.schemaId == 'std/note@1')
        .take(3)
        .toList();
    final japan = state.entityById('ctx_japan');
    final activeCtx = state.activeContext;

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: 1120,
      children: [
        // 问候标题（所有新建统一走底部悬浮终端）
        Text('首页概览', style: t.pageTitleStyle),
        const SizedBox(height: 6),
        Text(
          '按类型生产，按情景消费 · 以下每个磁贴都是独立视图实例的 card 密度呈现',
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        const SizedBox(height: 18),

        // 活跃情景氛围条
        if (activeCtx != null) ...[
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
            onTap: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)(activeCtx.id),
            child: Row(
              children: [
                Container(
                  width: 8,
                  height: 8,
                  decoration: BoxDecoration(
                    color: t.ok,
                    shape: BoxShape.circle,
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    '活跃情景已开启：${activeCtx.title} · 新记下的任何内容会自动归入该情景',
                    style: TextStyle(fontSize: 13.5, color: t.textPrimary),
                  ),
                ),
                const SizedBox(width: 8),
                SynapButton(
                  label: '进入情景',
                  kind: SynapButtonKind.ghost,
                  compact: true,
                  onPressed: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)(activeCtx.id),
                ),
              ],
            ),
          ),
          const SizedBox(height: 18),
        ],

        // 响应式磁贴网格
        LayoutBuilder(
          builder: (context, constraints) {
            final cols = constraints.maxWidth >= 860
                ? 2
                : 1;
            final tiles = <Widget>[
              // 磁贴 1：日本旅行情景摘要卡
              if (japan != null)
                _HomeTile(
                  icon: Icons.flight_takeoff_rounded,
                  title: japan.title,
                  badge: japan.stage ?? '情景',
                  badgeTone: SynapTone.ok,
                  onOpen: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)('ctx_japan'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        japan.body,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: t.textStyle(SynapTextRole.body),
                      ),
                      const SizedBox(height: 12),
                      Wrap(
                        spacing: 8,
                        runSpacing: 8,
                        children: [
                          SynapMetric(
                            label: '成员记录',
                            value: '${japan.memberIds.length}',
                            unit: '条',
                          ),
                          SynapMetric(
                            label: '累计花销',
                            value: '¥${_contextExpenseTotal(state, 'ctx_japan').toStringAsFixed(0)}',
                          ),
                        ],
                      ),
                    ],
                  ),
                ),

              // 磁贴 2：待办清单磁贴
              _HomeTile(
                icon: Icons.check_circle_outline_rounded,
                title: '待办清单',
                badge: '${openTodos.length} 未完成',
                badgeTone: SynapTone.accent,
                onOpen: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)('todos'),
                child: Column(
                  children: [
                    if (openTodos.isEmpty)
                      Padding(
                        padding: const EdgeInsets.symmetric(vertical: 12),
                        child: Text('今日待办已全部清空', style: t.textStyle(SynapTextRole.caption)),
                      )
                    else
                      for (var i = 0; i < openTodos.length; i++) ...[
                        if (i > 0) const SynapDivider(),
                        renderEntity(
                          context: context,
                          state: state,
                          entity: openTodos[i],
                          density: Density.row,
                          embedded: true,
                        ),
                      ],
                  ],
                ),
              ),

              // 磁贴 3：待处理（跨插件 Attention 接缝）
              _HomeTile(
                icon: Icons.inbox_outlined,
                title: '待处理 · Attention',
                badge: '${attention.length} 项',
                badgeTone: SynapTone.warn,
                onOpen: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)('attention'),
                child: Column(
                  children: [
                    for (var i = 0; i < attention.length; i++) ...[
                      if (i > 0) const SynapDivider(),
                      renderEntity(
                        context: context,
                        state: state,
                        entity: attention[i],
                        density: Density.row,
                        embedded: true,
                      ),
                    ],
                  ],
                ),
              ),

              // 磁贴 4：近期随手记
              _HomeTile(
                icon: Icons.sticky_note_2_outlined,
                title: '近期随手记',
                badge: '${recentNotes.length} 篇',
                badgeTone: SynapTone.neutral,
                onOpen: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)('notes'),
                child: Column(
                  children: [
                    for (var i = 0; i < recentNotes.length; i++) ...[
                      if (i > 0) const SynapDivider(),
                      renderEntity(
                        context: context,
                        state: state,
                        entity: recentNotes[i],
                        density: Density.row,
                        embedded: true,
                      ),
                    ],
                  ],
                ),
              ),
            ];

            if (cols == 1) {
              return Column(
                children: [
                  for (var i = 0; i < tiles.length; i++) ...[
                    if (i > 0) const SizedBox(height: 14),
                    tiles[i],
                  ],
                ],
              );
            }

            final left = <Widget>[];
            final right = <Widget>[];
            for (var i = 0; i < tiles.length; i++) {
              (i.isEven ? left : right).add(tiles[i]);
            }
            return Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(
                  child: Column(
                    children: [
                      for (var i = 0; i < left.length; i++) ...[
                        if (i > 0) const SizedBox(height: 14),
                        left[i],
                      ],
                    ],
                  ),
                ),
                const SizedBox(width: 14),
                Expanded(
                  child: Column(
                    children: [
                      for (var i = 0; i < right.length; i++) ...[
                        if (i > 0) const SizedBox(height: 14),
                        right[i],
                      ],
                    ],
                  ),
                ),
              ],
            );
          },
        ),
      ],
    );
  }
}

class _HomeTile extends StatelessWidget {
  const _HomeTile({
    required this.icon,
    required this.title,
    required this.badge,
    required this.badgeTone,
    required this.onOpen,
    required this.child,
  });

  final IconData icon;
  final String title;
  final String badge;
  final SynapTone badgeTone;
  final VoidCallback onOpen;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(icon, size: 17, color: t.accent),
              const SizedBox(width: 8),
              Expanded(
                child: Text(title, style: t.textStyle(SynapTextRole.title)),
              ),
              SynapBadge(label: badge, tone: badgeTone),
              const SizedBox(width: 6),
              SynapIconButton(
                icon: Icons.arrow_forward_rounded,
                tooltip: '展开整页',
                size: 16,
                onPressed: onOpen,
              ),
            ],
          ),
          const SizedBox(height: 12),
          child,
        ],
      ),
    );
  }
}

/// ============================================================================
/// 2. 情景场景（Context）：一份由结构化碎片拼成的现代文档，而不是仪表盘拼盘
/// ============================================================================
class _ContextScene extends StatelessWidget {
  const _ContextScene({
    required this.state,
    required this.contextId,
    required this.lens,
    required this.onQuickCapture,
  });

  final WorkspaceState state;
  final String contextId;
  final String lens;
  final VoidCallback onQuickCapture;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final ctx = state.entityById(contextId);
    if (ctx == null) return const SizedBox.shrink();

    final members = [
      for (final id in ctx.memberIds)
        if (state.entityById(id) != null) state.entityById(id)!,
    ];
    final expenses = members.where((e) => e.amountCny != null).toList();
    final isActive = state.activeContextId == contextId;

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: 780,
      children: [
        // 顶部元信息条
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            if (ctx.stage != null)
              SynapBadge(label: '阶段 · ${ctx.stage}', tone: SynapTone.accent),
            SynapBadge(label: '${members.length} 条记录', tone: SynapTone.neutral),
            for (final tag in ctx.tags)
              SynapBadge(label: '#$tag', tone: SynapTone.neutral),
          ],
        ),
        const SizedBox(height: 12),

        // 标题与「活跃情景」开关
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(child: Text(ctx.title, style: t.pageTitleStyle)),
            const SizedBox(width: 12),
            SynapButton(
              label: isActive ? '活跃情景中' : '设为活跃情景',
              icon: isActive
                  ? Icons.radio_button_checked_rounded
                  : Icons.radio_button_unchecked_rounded,
              kind: isActive ? SynapButtonKind.primary : SynapButtonKind.secondary,
              compact: true,
              onPressed: () => state.toggleActiveContext(contextId),
            ),
          ],
        ),
        const SizedBox(height: 14),

        // 用户自己写的正文（阅读呼吸感）
        Text(
          ctx.body,
          style: t.textStyle(SynapTextRole.body).copyWith(fontSize: 15, height: 1.75),
        ),
        const SizedBox(height: 22),

        // 内嵌活集合插件卡（012 §四：聚合实体留在自己的位置，不搬运下方原始记录）
        if (expenses.isNotEmpty) ...[
          _ExpenseSummaryCollectionCard(expenses: expenses),
          const SizedBox(height: 24),
        ],

        // 成员流头部
        Row(
          children: [
            Text(
              lens == 'timeline' ? '时间线成员流' : '情景记录流（保留真实发生顺序）',
              style: t.sectionLabelStyle,
            ),
            const Spacer(),
            SynapButton(
              label: '记入本情景',
              icon: Icons.add_rounded,
              kind: SynapButtonKind.ghost,
              compact: true,
              onPressed: () {
                if (!isActive && DemoPageNavigation.maybeOf(context)==null) state.toggleActiveContext(contextId);
                onQuickCapture();
              },
            ),
          ],
        ),
        const SizedBox(height: 10),

        // 两种视角：文档流（card/row 混合呼吸排版）vs 时间线（带左侧时间刻度线）
        if (lens == 'timeline')
          for (var i = 0; i < members.length; i++)
            _TimelineEntry(
              entity: members[i],
              isLast: i == members.length - 1,
              child: renderEntity(
                context: context,
                state: state,
                entity: members[i],
                density: Density.row,
              ),
            )
        else
          for (var i = 0; i < members.length; i++) ...[
            if (i > 0) const SizedBox(height: 10),
            renderEntity(
              context: context,
              state: state,
              entity: members[i],
              density: members[i].body.isNotEmpty || members[i].brewParams != null
                  ? Density.card
                  : Density.row,
            ),
          ],
      ],
    );
  }
}

class _ExpenseSummaryCollectionCard extends StatelessWidget {
  const _ExpenseSummaryCollectionCard({required this.expenses});

  final List<DemoEntity> expenses;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final byCat = <String, double>{};
    var total = 0.0;
    for (final e in expenses) {
      final v = e.amountCny ?? 0;
      total += v;
      final cat = e.expenseCategory ?? '其他';
      byCat[cat] = (byCat[cat] ?? 0) + v;
    }
    final entries = byCat.entries.toList()
      ..sort((a, b) => b.value.compareTo(a.value));

    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(Icons.bar_chart_rounded, size: 17, color: t.accent),
              const SizedBox(width: 8),
              Expanded(child: Text('内嵌集合插件 · 花费汇总', style: t.textStyle(SynapTextRole.title))),
              SynapBadge(label: '活查询 · ${expenses.length} 笔', tone: SynapTone.ok),
            ],
          ),
          const SizedBox(height: 12),
          Row(
            crossAxisAlignment: CrossAxisAlignment.baseline,
            textBaseline: TextBaseline.alphabetic,
            children: [
              Text(
                '¥${total.toStringAsFixed(0)}',
                style: TextStyle(
                  fontSize: 24,
                  fontWeight: FontWeight.w700,
                  color: t.textPrimary,
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
              ),
              const SizedBox(width: 8),
              Expanded(child: Text('按类别自动聚合（原始账单保留在下方时间顺序中）',
                  style: t.textStyle(SynapTextRole.caption))),
            ],
          ),
          const SizedBox(height: 14),
          for (final entry in entries) ...[
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Row(
                children: [
                  SizedBox(
                    width: 48,
                    child: Text(entry.key, style: t.textStyle(SynapTextRole.caption)),
                  ),
                  Expanded(
                    child: ClipRRect(
                      borderRadius: BorderRadius.circular(4),
                      child: LinearProgressIndicator(
                        value: total == 0 ? 0 : (entry.value / total).clamp(0.05, 1.0),
                        minHeight: 8,
                        backgroundColor: t.border,
                        color: t.accent,
                      ),
                    ),
                  ),
                  const SizedBox(width: 10),
                  SizedBox(
                    width: 64,
                    child: Text(
                      '¥${entry.value.toStringAsFixed(0)}',
                      textAlign: TextAlign.right,
                      style: TextStyle(
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                        color: t.textPrimary,
                        fontFeatures: const [FontFeature.tabularFigures()],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _TimelineEntry extends StatelessWidget {
  const _TimelineEntry({
    required this.entity,
    required this.isLast,
    required this.child,
  });

  final DemoEntity entity;
  final bool isLast;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return IntrinsicHeight(
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SizedBox(
            width: 86,
            child: Padding(
              padding: const EdgeInsets.only(top: 12, right: 10),
              child: Text(
                '${entity.at.month}/${entity.at.day} '
                '${entity.at.hour.toString().padLeft(2, '0')}:'
                '${entity.at.minute.toString().padLeft(2, '0')}',
                textAlign: TextAlign.right,
                style: t.textStyle(SynapTextRole.caption),
              ),
            ),
          ),
          SizedBox(
            width: 18,
            child: Column(
              children: [
                Container(
                  margin: const EdgeInsets.only(top: 15),
                  width: 8,
                  height: 8,
                  decoration: BoxDecoration(
                    color: t.accent,
                    shape: BoxShape.circle,
                  ),
                ),
                if (!isLast)
                  Expanded(
                    child: Container(
                      width: 1.5,
                      margin: const EdgeInsets.symmetric(vertical: 4),
                      color: t.border,
                    ),
                  ),
              ],
            ),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Padding(
              padding: const EdgeInsets.only(bottom: 10),
              child: child,
            ),
          ),
        ],
      ),
    );
  }
}

/// ============================================================================
/// 3. 随手记场景：瀑布流（card 密度）↔ 紧凑列表（row 密度）Lens 切换
/// ============================================================================
class _NotesScene extends StatefulWidget {
  const _NotesScene({required this.state, required this.lens});

  final WorkspaceState state;
  final String lens;

  @override
  State<_NotesScene> createState() => _NotesSceneState();
}

class _NotesSceneState extends State<_NotesScene> {
  String? _selectedTag;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final allNotes = widget.state.allEntities
        .where((e) => e.schemaId == 'std/note@1')
        .toList()
      ..sort((a, b) => b.at.compareTo(a.at));

    final tags = <String>{
      for (final n in allNotes) ...n.tags,
    }.toList()
      ..sort();

    final filtered = _selectedTag == null
        ? allNotes
        : allNotes.where((e) => e.tags.contains(_selectedTag)).toList();

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: widget.lens == 'waterfall' ? 1120 : 800,
      children: [
        Text('随手记', style: t.pageTitleStyle),
        const SizedBox(height: 6),
        Text(
          '同一组 std/HasText 实体，由顶栏 Lens 切换瀑布流（card）与紧凑列表（row）',
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        const SizedBox(height: 14),
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            SynapBadge(
              label: '全部 (${allNotes.length})',
              tone: _selectedTag == null ? SynapTone.accent : SynapTone.neutral,
              onTap: () => setState(() => _selectedTag = null),
            ),
            for (final tag in tags)
              SynapBadge(
                label: '#$tag',
                tone: _selectedTag == tag ? SynapTone.accent : SynapTone.neutral,
                onTap: () => setState(
                  () => _selectedTag = _selectedTag == tag ? null : tag,
                ),
              ),
          ],
        ),
        const SizedBox(height: 16),
        if (widget.lens == 'list')
          for (var i = 0; i < filtered.length; i++) ...[
            if (i > 0) const SizedBox(height: 8),
            renderEntity(
              context: context,
              state: widget.state,
              entity: filtered[i],
              density: Density.row,
            ),
          ]
        else
          _ResponsiveMasonry(
            itemCount: filtered.length,
            itemBuilder: (context, i) => renderEntity(
              context: context,
              state: widget.state,
              entity: filtered[i],
              density: Density.card,
            ),
          ),
      ],
    );
  }
}

/// ============================================================================
/// 4. 待办清单场景：清单（row）↔ 看板（Kanban 列）Lens 切换
/// ============================================================================
class _TodosScene extends StatelessWidget {
  const _TodosScene({required this.state, required this.lens});

  final WorkspaceState state;
  final String lens;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final todos = state.allEntities.where((e) => e.done != null).toList()
      ..sort((a, b) => b.at.compareTo(a.at));
    final open = todos.where((e) => e.done == false).toList();
    final done = todos.where((e) => e.done == true).toList();

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: lens == 'kanban' ? 1160 : 780,
      children: [
        Text('待办清单', style: t.pageTitleStyle),
        const SizedBox(height: 6),
        Text(
          '勾选状态全局同步：在首页、情景页或看板里修改，所有视角即时响应',
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        const SizedBox(height: 18),
        if (lens == 'kanban')
          LayoutBuilder(
            builder: (context, constraints) {
              final cols = [
                ('todo', '待处理', SynapTone.neutral),
                ('doing', '进行中', SynapTone.accent),
                ('done', '已完成', SynapTone.ok),
              ];
              final narrow = constraints.maxWidth < 740;
              final widgets = [
                for (final (colKey, colTitle, tone) in cols)
                  _KanbanColumn(
                    title: colTitle,
                    tone: tone,
                    items: todos.where((e) {
                      final st = e.status ?? (e.done == true ? 'done' : 'todo');
                      return st == colKey;
                    }).toList(),
                    state: state,
                    colKey: colKey,
                  ),
              ];
              if (narrow) {
                return Column(
                  children: [
                    for (var i = 0; i < widgets.length; i++) ...[
                      if (i > 0) const SizedBox(height: 12),
                      widgets[i],
                    ],
                  ],
                );
              }
              return Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  for (var i = 0; i < widgets.length; i++) ...[
                    if (i > 0) const SizedBox(width: 12),
                    Expanded(child: widgets[i]),
                  ],
                ],
              );
            },
          )
        else ...[
          Text('未完成 (${open.length})', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          for (var i = 0; i < open.length; i++) ...[
            if (i > 0) const SizedBox(height: 8),
            renderEntity(
              context: context,
              state: state,
              entity: open[i],
              density: Density.row,
            ),
          ],
          if (done.isNotEmpty) ...[
            const SizedBox(height: 22),
            Text('已完成 (${done.length})', style: t.sectionLabelStyle),
            const SizedBox(height: 8),
            for (var i = 0; i < done.length; i++) ...[
              if (i > 0) const SizedBox(height: 8),
              renderEntity(
                context: context,
                state: state,
                entity: done[i],
                density: Density.row,
              ),
            ],
          ],
        ],
      ],
    );
  }
}

class _KanbanColumn extends StatelessWidget {
  const _KanbanColumn({
    required this.title,
    required this.tone,
    required this.items,
    required this.state,
    required this.colKey,
  });

  final String title;
  final SynapTone tone;
  final List<DemoEntity> items;
  final WorkspaceState state;
  final String colKey;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      subtle: true,
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              SynapBadge(label: title, tone: tone),
              const SizedBox(width: 8),
              Text('${items.length}', style: t.textStyle(SynapTextRole.caption)),
            ],
          ),
          const SizedBox(height: 10),
          if (items.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 18),
              child: Center(
                child: Text('暂无条目', style: t.textStyle(SynapTextRole.caption)),
              ),
            )
          else
            for (var i = 0; i < items.length; i++) ...[
              if (i > 0) const SizedBox(height: 8),
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  renderEntity(
                    context: context,
                    state: state,
                    entity: items[i],
                    density: Density.card,
                  ),
                  const SizedBox(height: 4),
                  Align(
                    alignment: Alignment.centerRight,
                    child: Wrap(
                      spacing: 4,
                      children: [
                        if (colKey != 'todo')
                          SynapButton(
                            label: '移至待处理',
                            kind: SynapButtonKind.ghost,
                            compact: true,
                            onPressed: () =>
                                state.setTodoStatus(items[i].id, 'todo'),
                          ),
                        if (colKey != 'doing')
                          SynapButton(
                            label: '进行中',
                            kind: SynapButtonKind.ghost,
                            compact: true,
                            onPressed: () =>
                                state.setTodoStatus(items[i].id, 'doing'),
                          ),
                        if (colKey != 'done')
                          SynapButton(
                            label: '完成',
                            kind: SynapButtonKind.ghost,
                            compact: true,
                            onPressed: () =>
                                state.setTodoStatus(items[i].id, 'done'),
                          ),
                      ],
                    ),
                  ),
                ],
              ),
            ],
        ],
      ),
    );
  }
}

/// ============================================================================
/// 5. 紧耦合插件视图示例（012 §六.2 `coffee/brew@1`）与自动降级对比
/// ============================================================================
class _CoffeeScene extends StatelessWidget {
  const _CoffeeScene({required this.state, required this.lens});

  final WorkspaceState state;
  final String lens;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final brews = state.allEntities
        .where((e) => e.schemaId == 'coffee/brew@1')
        .toList()
      ..sort((a, b) => b.at.compareTo(a.at));
    final usePlugin = lens != 'fallback';

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: 1060,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('咖啡冲煮记录', style: t.pageTitleStyle),
                  const SizedBox(height: 6),
                  Text(
                    usePlugin
                        ? '当前使用紧耦合插件视图（coffee/brew_card@1 接管 body + brew_rating@1 接管 trail）'
                        : '已切换为「默认八槽卡框」：模拟未装定制 UI 插件时的 012 优雅降级效果',
                    style: t.textStyle(SynapTextRole.subtitle),
                  ),
                ],
              ),
            ),
          ],
        ),
        const SizedBox(height: 18),
        _ResponsiveMasonry(
          itemCount: brews.length,
          itemBuilder: (context, i) => renderEntity(
            context: context,
            state: state,
            entity: brews[i],
            density: Density.card,
            preferPluginSlots: usePlugin,
          ),
        ),
      ],
    );
  }
}

/// ============================================================================
/// 6. 今天 & 待处理场景
/// ============================================================================
class _TodayScene extends StatelessWidget {
  const _TodayScene({required this.state, required this.onQuickCapture});

  final WorkspaceState state;
  final VoidCallback onQuickCapture;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final now = DateTime.now();
    final recent = state.allEntities
        .where((e) => e.schemaId != 'std/context@1')
        .where((e) => now.difference(e.at).inHours <= 36)
        .toList()
      ..sort((a, b) => b.at.compareTo(a.at));

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: 780,
      children: [
        Text('今天 · ${now.month}月${now.day}日', style: t.pageTitleStyle),
        const SizedBox(height: 6),
        Text('隐式时间情景 · 汇集近期发生的记录与待办',
            style: t.textStyle(SynapTextRole.subtitle)),
        const SizedBox(height: 20),
        for (var i = 0; i < recent.length; i++) ...[
          if (i > 0) const SizedBox(height: 10),
          renderEntity(
            context: context,
            state: state,
            entity: recent[i],
            density: recent[i].body.isNotEmpty ? Density.card : Density.row,
          ),
        ],
      ],
    );
  }
}

class _AttentionScene extends StatelessWidget {
  const _AttentionScene({required this.state});

  final WorkspaceState state;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final drafts = state.attentionTerminalEntries;
    final items = state.allEntities
        .where((e) => e.attentionReason != null && e.done != true)
        .toList()
      ..sort((a, b) => b.at.compareTo(a.at));

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: 780,
      children: [
        Text('待处理', style: t.pageTitleStyle),
        const SizedBox(height: 6),
        Text('跨插件共享接缝：AI 待审阅草稿、记账待核实、读书待整理统一汇总',
            style: t.textStyle(SynapTextRole.subtitle)),
        const SizedBox(height: 20),
        if (drafts.isNotEmpty) ...[
          Text('AI 草稿待审阅 (${drafts.length})', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          for (var i = 0; i < drafts.length; i++) ...[
            if (i > 0) const SizedBox(height: 8),
            SynapSurface(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      SynapBadge(
                        label: '草稿 ${drafts[i].draftId ?? ''}',
                        tone: SynapTone.warn,
                        icon: Icons.fact_check_outlined,
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          drafts[i].draftTitle ?? drafts[i].body,
                          style: t.textStyle(SynapTextRole.title),
                        ),
                      ),
                    ],
                  ),
                  if (drafts[i].summary != null) ...[
                    const SizedBox(height: 6),
                    Text(drafts[i].summary!,
                        style: t.textStyle(SynapTextRole.caption)),
                  ],
                  const SizedBox(height: 10),
                  Row(
                    children: [
                      SynapButton(
                        label: '应用',
                        icon: Icons.check_rounded,
                        kind: SynapButtonKind.primary,
                        compact: true,
                        onPressed: () =>
                            state.applyTerminalDraft(drafts[i].id),
                      ),
                      const SizedBox(width: 6),
                      SynapButton(
                        label: '前往所属场景',
                        kind: SynapButtonKind.secondary,
                        compact: true,
                        onPressed: () =>
                            (DemoPageNavigation.maybeOf(context)?.openScene ?? state.selectScene)(drafts[i].sceneId),
                      ),
                      const Spacer(),
                      SynapButton(
                        label: '丢弃',
                        kind: SynapButtonKind.ghost,
                        compact: true,
                        onPressed: () =>
                            state.dismissTerminalEntry(drafts[i].id),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
          const SizedBox(height: 22),
        ],
        if (items.isEmpty && drafts.isEmpty)
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(24),
            child: Center(
              child: Text('所有需要关注的事项都已处理完毕',
                  style: t.textStyle(SynapTextRole.subtitle)),
            ),
          )
        else ...[
          if (items.isNotEmpty) ...[
            Text('跨插件提醒 (${items.length})', style: t.sectionLabelStyle),
            const SizedBox(height: 8),
          ],
          for (var i = 0; i < items.length; i++) ...[
            if (i > 0) const SizedBox(height: 10),
            renderEntity(
              context: context,
              state: state,
              entity: items[i],
              density: Density.card,
            ),
          ],
        ],
      ],
    );
  }
}

/// ============================================================================
/// 6.5 每周账单：纯投影驱动动态计算的看板场景（无需独立“小程序/工具”概念）
/// ============================================================================
class _WeeklyBudgetScene extends StatelessWidget {
  const _WeeklyBudgetScene({required this.state, required this.lens});

  final WorkspaceState state;
  final String lens;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final expenses = state.allEntities
        .where((e) => e.amountCny != null)
        .toList()
      ..sort((a, b) => b.at.compareTo(a.at));
    final total =
        expenses.fold<double>(0, (acc, e) => acc + (e.amountCny ?? 0));
    final avg = expenses.isEmpty ? 0.0 : total / expenses.length;

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: lens == 'board' ? 980 : 780,
      children: [
        Text('每周账单', style: t.pageTitleStyle),
        const SizedBox(height: 6),
        Text(
          '由 finance/weekly_summary 投影实时驱动 · 在底部终端直接敲“午饭 48”即刻入账并重算看板',
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        const SizedBox(height: 18),
        if (lens == 'board') ...[
          Wrap(
            spacing: 10,
            runSpacing: 10,
            children: [
              SynapMetric(
                label: '本周累计支出',
                value: '¥${total.toStringAsFixed(0)}',
              ),
              SynapMetric(
                label: '记录笔数',
                value: '${expenses.length}',
                unit: '笔',
              ),
              SynapMetric(
                label: '单笔均值',
                value: '¥${avg.toStringAsFixed(0)}',
              ),
            ],
          ),
          const SizedBox(height: 16),
          if (expenses.isNotEmpty)
            _ExpenseSummaryCollectionCard(expenses: expenses),
          const SizedBox(height: 22),
          Text('近期流水 (${expenses.length})', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
        ],
        for (var i = 0; i < expenses.length; i++) ...[
          if (i > 0) const SizedBox(height: 8),
          renderEntity(
            context: context,
            state: state,
            entity: expenses[i],
            density: Density.row,
          ),
        ],
      ],
    );
  }
}

/// ============================================================================
/// 7. 实体详情页（012：任意记录推到 `Density.page`）
/// ============================================================================
class _EntityPageStage extends StatefulWidget {
  const _EntityPageStage({required this.state, required this.entity});

  final WorkspaceState state;
  final DemoEntity entity;

  @override
  State<_EntityPageStage> createState() => _EntityPageStageState();
}

class _EntityPageStageState extends State<_EntityPageStage> {
  bool _editing = false;
  late TextEditingController _bodyCtrl;

  @override
  void initState() {
    super.initState();
    _bodyCtrl = TextEditingController(text: widget.entity.body);
  }

  @override
  void didUpdateWidget(covariant _EntityPageStage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.entity.id != widget.entity.id) {
      _editing = false;
      _bodyCtrl.text = widget.entity.body;
    }
  }

  @override
  void dispose() {
    _bodyCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final e = widget.entity;
    final backlinks = [
      for (final id in e.backlinkIds)
        if (widget.state.entityById(id) != null) widget.state.entityById(id)!,
    ];

    return SynapScrollCanvas(
      bottomPadding: 72,
      maxWidth: 760,
      children: [
        // 顶部返回与编辑动作
        Row(
          children: [
            SynapBadge(label: e.schemaId, tone: SynapTone.neutral),
            const SizedBox(width: 8),
            Text(formatMonthDayTime(e.at), style: t.textStyle(SynapTextRole.caption)),
            const Spacer(),
            if (!_editing)
              SynapButton(
                label: '编辑正文',
                icon: Icons.edit_outlined,
                kind: SynapButtonKind.ghost,
                compact: true,
                onPressed: () {
                  _bodyCtrl.text = e.body;
                  setState(() => _editing = true);
                },
              )
            else ...[
              SynapButton(
                label: '取消',
                kind: SynapButtonKind.ghost,
                compact: true,
                onPressed: () => setState(() => _editing = false),
              ),
              const SizedBox(width: 6),
              SynapButton(
                label: '保存',
                kind: SynapButtonKind.primary,
                compact: true,
                onPressed: () {
                  widget.state.updateBody(e.id, _bodyCtrl.text);
                  setState(() => _editing = false);
                },
              ),
            ],
          ],
        ),
        const SizedBox(height: 14),
        if (_editing) ...[
          Text(e.title, style: t.pageTitleStyle),
          const SizedBox(height: 16),
          SynapTextField(
            controller: _bodyCtrl,
            maxLines: 8,
            autofocus: true,
            hintText: '写下记录正文…',
          ),
        ] else
          renderEntity(
            context: context,
            state: widget.state,
            entity: e,
            density: Density.page,
            onTap: null,
          ),

        // 所属情景胶囊
        if (e.contextIds.isNotEmpty) ...[
          const SizedBox(height: 28),
          const SynapDivider(),
          const SizedBox(height: 14),
          Text('所属情景', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final cid in e.contextIds)
                if (widget.state.entityById(cid) != null)
                  renderEntity(
                    context: context,
                    state: widget.state,
                    entity: widget.state.entityById(cid)!,
                    density: Density.chip,
                    onTap: () => (DemoPageNavigation.maybeOf(context)?.openScene ?? widget.state.selectScene)(cid),
                  ),
            ],
          ),
        ],

        // 反向链接区（012 children 槽的 chip 嵌入）
        if (backlinks.isNotEmpty) ...[
          const SizedBox(height: 22),
          Text('反向链接 (${backlinks.length})', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final b in backlinks)
                renderEntity(
                  context: context,
                  state: widget.state,
                  entity: b,
                  density: Density.chip,
                ),
            ],
          ),
        ],
      ],
    );
  }
}

/// ============================================================================
/// 通用现代笔记排版容器 & 插件迷你图表
/// ============================================================================

/// 轻量两列/三列瀑布流排布（零第三方依赖）。
class _ResponsiveMasonry extends StatelessWidget {
  const _ResponsiveMasonry({
    required this.itemCount,
    required this.itemBuilder,
  });

  final int itemCount;
  final IndexedWidgetBuilder itemBuilder;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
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
              for (var i = 0; i < itemCount; i++) ...[
                if (i > 0) const SizedBox(height: 12),
                itemBuilder(context, i),
              ],
            ],
          );
        }
        final columns = List.generate(cols, (_) => <Widget>[]);
        for (var i = 0; i < itemCount; i++) {
          columns[i % cols].add(itemBuilder(context, i));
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
    );
  }
}

/// 012 `ui.sparkline` 原子件演示（用于咖啡萃取曲线）。
class _SparklineBox extends StatelessWidget {
  const _SparklineBox({required this.points, required this.label});

  final List<double> points;
  final String label;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Container(
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(label, style: t.textStyle(SynapTextRole.caption)),
          const SizedBox(height: 6),
          SizedBox(
            height: 36,
            width: double.infinity,
            child: CustomPaint(
              painter: _SparklinePainter(points: points, color: t.accent),
            ),
          ),
        ],
      ),
    );
  }
}

class _SparklinePainter extends CustomPainter {
  _SparklinePainter({required this.points, required this.color});

  final List<double> points;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (points.length < 2) return;
    final line = Path();
    final fill = Path();
    final step = size.width / (points.length - 1);

    for (var i = 0; i < points.length; i++) {
      final x = i * step;
      final y = size.height * (1 - points[i].clamp(0.05, 0.98));
      if (i == 0) {
        line.moveTo(x, y);
        fill.moveTo(x, size.height);
        fill.lineTo(x, y);
      } else {
        final prevX = (i - 1) * step;
        final prevY = size.height * (1 - points[i - 1].clamp(0.05, 0.98));
        final midX = (prevX + x) / 2;
        line.cubicTo(midX, prevY, midX, y, x, y);
        fill.cubicTo(midX, prevY, midX, y, x, y);
      }
    }
    fill.lineTo(size.width, size.height);
    fill.close();

    canvas.drawPath(
      fill,
      Paint()
        ..color = color.withValues(alpha: 0.14)
        ..style = PaintingStyle.fill,
    );
    canvas.drawPath(
      line,
      Paint()
        ..color = color
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2
        ..strokeCap = StrokeCap.round,
    );
  }

  @override
  bool shouldRepaint(covariant _SparklinePainter old) =>
      old.points != points || old.color != color;
}

double _contextExpenseTotal(WorkspaceState state, String contextId) {
  final ctx = state.entityById(contextId);
  if (ctx == null) return 0;
  var sum = 0.0;
  for (final id in ctx.memberIds) {
    sum += state.entityById(id)?.amountCny ?? 0;
  }
  return sum;
}


class DemoPageNavigation extends InheritedWidget {
  const DemoPageNavigation({super.key, required this.openScene, required this.openEntity, required super.child});
  final ValueChanged<String> openScene;
  final ValueChanged<String> openEntity;
  static DemoPageNavigation? maybeOf(BuildContext context) => context.getInheritedWidgetOfExactType<DemoPageNavigation>();
  @override
  bool updateShouldNotify(DemoPageNavigation oldWidget) => false;
}
