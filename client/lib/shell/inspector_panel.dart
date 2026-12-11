import 'package:flutter/material.dart';

import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/demo_scenes.dart';
import '../scene/scene_model.dart';

/// 右侧上下文 / 检查面板（003「旁边」槽位 + 011 宿主检查面 + 012 匹配候选）。
///
/// 默认收起以保持现代笔记画布克制；需要时从右侧滑出，
/// 展示当前对象或场景的 Trait 能力、命中的插件视图、所属情景与反向链接。
class InspectorPanel extends StatelessWidget {
  const InspectorPanel({
    super.key,
    required this.state,
    required this.onClose,
  });

  final WorkspaceState state;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final entity = state.inspectedEntity;
    final contexts = state.scenes.where((s) => s.isContext).toList();

    return Container(
      color: t.sidebarBg,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SizedBox(
            height: t.toolbarHeight,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14),
              child: Row(
                children: [
                  Text('上下文与检查', style: t.textStyle(SynapTextRole.title)),
                  const Spacer(),
                  SynapIconButton(
                    icon: Icons.close_rounded,
                    tooltip: '收起面板',
                    size: 17,
                    onPressed: onClose,
                  ),
                ],
              ),
            ),
          ),
          const SynapDivider(),
          Expanded(
            child: entity == null
                ? _SceneOverviewInspector(state: state)
                : ListView(
                    padding: const EdgeInsets.all(14),
                    children: [
                      Text('当前对象', style: t.sectionLabelStyle),
                      const SizedBox(height: 8),
                      SynapSurface(
                        padding: const EdgeInsets.all(12),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(entity.title,
                                style: t.textStyle(SynapTextRole.title)),
                            const SizedBox(height: 6),
                            Wrap(
                              spacing: 6,
                              runSpacing: 6,
                              children: [
                                SynapBadge(
                                    label: entity.schemaId,
                                    tone: SynapTone.accent),
                                SynapBadge(
                                    label: formatShortDate(entity.at),
                                    tone: SynapTone.neutral),
                              ],
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(height: 18),

                      // 012 匹配到的视图候选
                      Text('ViewRegistry 匹配（012）', style: t.sectionLabelStyle),
                      const SizedBox(height: 8),
                      _MatchedViewsBox(entity: entity),
                      const SizedBox(height: 18),

                      // Trait 能力清单
                      Text('具备的 Trait (${entity.traits.length})',
                          style: t.sectionLabelStyle),
                      const SizedBox(height: 8),
                      Wrap(
                        spacing: 6,
                        runSpacing: 6,
                        children: [
                          for (final tr in entity.traits)
                            SynapBadge(label: tr, tone: SynapTone.neutral),
                        ],
                      ),

                      // 所属情景开关（非情景实体可动态归集）
                      if (entity.schemaId != 'std/context@1') ...[
                        const SizedBox(height: 18),
                        Text('所属情景', style: t.sectionLabelStyle),
                        const SizedBox(height: 8),
                        for (final c in contexts)
                          Padding(
                            padding: const EdgeInsets.only(bottom: 6),
                            child: SynapSurface(
                              padding: const EdgeInsets.symmetric(
                                  horizontal: 10, vertical: 6),
                              child: Row(
                                children: [
                                  if (c.dotColor != null) ...[
                                    Container(
                                      width: 8,
                                      height: 8,
                                      decoration: BoxDecoration(
                                        color: c.dotColor,
                                        shape: BoxShape.circle,
                                      ),
                                    ),
                                    const SizedBox(width: 8),
                                  ],
                                  Expanded(
                                    child: Text(c.title,
                                        style: t.textStyle(
                                            SynapTextRole.subtitle)),
                                  ),
                                  SynapSwitch(
                                    value: entity.contextIds.contains(c.id),
                                    onChanged: (_) =>
                                        state.toggleMembership(entity.id, c.id),
                                  ),
                                ],
                              ),
                            ),
                          ),
                      ],

                      // 反向链接
                      if (entity.backlinkIds.isNotEmpty) ...[
                        const SizedBox(height: 18),
                        Text('反向链接 (${entity.backlinkIds.length})',
                            style: t.sectionLabelStyle),
                        const SizedBox(height: 8),
                        Wrap(
                          spacing: 6,
                          runSpacing: 6,
                          children: [
                            for (final id in entity.backlinkIds)
                              if (state.entityById(id) != null)
                                renderEntity(
                                  context: context,
                                  state: state,
                                  entity: state.entityById(id)!,
                                  density: Density.chip,
                                ),
                          ],
                        ),
                      ],
                    ],
                  ),
          ),
        ],
      ),
    );
  }
}

class _MatchedViewsBox extends StatelessWidget {
  const _MatchedViewsBox({required this.entity});

  final DemoEntity entity;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final bodyViews = ViewRegistry.defaultRegistry
        .candidatesFor(entity, ViewSlot.body, Density.card);
    final trailViews = ViewRegistry.defaultRegistry
        .candidatesFor(entity, ViewSlot.trail, Density.card);
    final rootViews = ViewRegistry.defaultRegistry
        .candidatesFor(entity, ViewSlot.root, Density.card);

    final all = [...bodyViews, ...trailViews, ...rootViews];
    return SynapSurface(
      padding: const EdgeInsets.all(10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (var i = 0; i < all.length; i++) ...[
            if (i > 0) const Padding(
              padding: EdgeInsets.symmetric(vertical: 6),
              child: SynapDivider(),
            ),
            Row(
              children: [
                SynapBadge(
                  label: all[i].slot.name,
                  tone: all[i].specificity > 0
                      ? SynapTone.accent
                      : SynapTone.neutral,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(all[i].label,
                          style: TextStyle(
                              fontSize: 12.5,
                              fontWeight: FontWeight.w500,
                              color: t.textPrimary)),
                      Text(all[i].id,
                          style: t.textStyle(SynapTextRole.code)
                              .copyWith(fontSize: 11, color: t.textMuted)),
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

class _SceneOverviewInspector extends StatelessWidget {
  const _SceneOverviewInspector({required this.state});

  final WorkspaceState state;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final scene = state.activeScene;
    return ListView(
      padding: const EdgeInsets.all(14),
      children: [
        Text('当前场景', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSurface(
          padding: const EdgeInsets.all(12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(scene.title, style: t.textStyle(SynapTextRole.title)),
              const SizedBox(height: 6),
              SynapBadge(
                label: scene.projectionName,
                tone: SynapTone.accent,
                icon: Icons.dataset_outlined,
              ),
              const SizedBox(height: 8),
              Text(scene.subtitle, style: t.textStyle(SynapTextRole.caption)),
            ],
          ),
        ),
        const SizedBox(height: 18),
        Text('设计边界提示', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSurface(
          padding: const EdgeInsets.all(12),
          child: Text(
            '左侧导航与顶栏由平台规范外壳承载；中间画布全部由平台无关的场景与 012 插件卡框渲染。'
            '点击画布中的任意记录，这里会即时显示它的 Trait 能力与匹配候选。',
            style: t.textStyle(SynapTextRole.caption).copyWith(height: 1.6),
          ),
        ),
      ],
    );
  }
}
