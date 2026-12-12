part of '../live_host_views.dart';

/// 纯 Flutter 宿主默认渲染兜底（零 UI 插件、直接消费真实 `SynapBackend` + `RangeStore`）。
///
/// 严格对齐：
/// - 011 默认视图：列表只读投影覆盖值，详情按实际 Trait 渲染并保留宿主检查区；
/// - 012 默认八槽卡框：所有行/卡片/详情统一走 `SynapFrame` × 四档密度；
/// - 全平台零分支：只依赖 `SynapTokens` + `SynapKit`。
class LiveHostStage extends StatelessWidget {
  const LiveHostStage({
    super.key,
    this.showProjectionHeading = true,
    this.onEntityTitle,
    required this.session,
    required this.onOpenSettings,
    required this.onSeedDemo,
  });

  final bool showProjectionHeading;
  final ValueChanged<String>? onEntityTitle;
  final LiveSessionController session;
  final VoidCallback onOpenSettings;
  final Future<void> Function() onSeedDemo;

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
                      Text(
                        '暂未连接到 Synap 后端',
                        style: t.textStyle(SynapTextRole.title),
                      ),
                    ],
                  ),
                  const SizedBox(height: 10),
                  Text(
                    session.error ?? '尚未初始化后端连接。',
                    style: t
                        .textStyle(SynapTextRole.caption)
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
        onTitle: onEntityTitle,
        catalog: session.catalog,
        onOpenEntity: session.openEntity,
      );
    }

    // 2. 无投影空库 → 居中起步引导页
    final page = session.pageById(session.activeView);
    final activeProjection = page?.projection ?? session.activeView;
    if (activeProjection == null) {
      return _LiveEmptyWelcome(
        session: session,
        onOpenSettings: onOpenSettings,
        onSeedDemo: onSeedDemo,
      );
    }

    // 3. 任意投影视图（RangeStore 实时订阅 + 宿主容器 Lens）
    return LiveProjectionView(
      session: session,
      projection: activeProjection,
      page: page,
      lens: session.projectionLens,
      showHeading: showProjectionHeading,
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
    required this.onSeedDemo,
  });

  final LiveSessionController session;
  final VoidCallback onOpenSettings;
  final Future<void> Function() onSeedDemo;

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
                style: t
                    .textStyle(SynapTextRole.subtitle)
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
                          Text(
                            '连接已有远端节点',
                            style: t.textStyle(SynapTextRole.title),
                          ),
                          const SizedBox(height: 2),
                          Text(
                            '指向正在运行的 synap-node（如 http://127.0.0.1:8790）直接浏览真实数据',
                            style: t.textStyle(SynapTextRole.caption),
                          ),
                        ],
                      ),
                    ),
                    Icon(
                      Icons.chevron_right_rounded,
                      size: 18,
                      color: t.textMuted,
                    ),
                  ],
                ),
              ),
              const SizedBox(height: 10),
              SynapSurface(
                padding: const EdgeInsets.all(14),
                onTap: () => onSeedDemo(),
                child: Row(
                  children: [
                    Icon(Icons.auto_awesome_outlined, size: 20, color: t.ok),
                    const SizedBox(width: 12),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            '载入演示工作区',
                            style: t.textStyle(SynapTextRole.title),
                          ),
                          const SizedBox(height: 2),
                          Text(
                            '往当前库写入两个情景与几条随手记：时间线、情景目录与终端全走真实链路，可随时删除',
                            style: t.textStyle(SynapTextRole.caption),
                          ),
                        ],
                      ),
                    ),
                    Icon(
                      Icons.chevron_right_rounded,
                      size: 18,
                      color: t.textMuted,
                    ),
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
