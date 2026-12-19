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
    required this.viewport,
    required this.onOpenSettings,
    required this.onSeedDemo,
  });

  final bool showProjectionHeading;
  final ValueChanged<String>? onEntityTitle;
  final LiveSessionController session;
  final WorkspaceViewport viewport;
  final VoidCallback onOpenSettings;
  final Future<void> Function() onSeedDemo;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: viewport,
    builder: (context, _) => _buildStage(context),
  );

  Widget _buildStage(BuildContext context) {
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

    final workspace = viewport.workspace;
    final page = viewport.currentPage;

    // 1. 当前页是一个实体页，或实体详情栈非空 → 统一实体详情页。
    //    根实体来自页面目标，详情栈只表达从它进入的后续记录。
    final rootEntityId = page?.entityId;
    final entityId = viewport.currentEntityId ?? rootEntityId;
    if (entityId != null) {
      return LiveEntityPageView(
        key: ValueKey((entityId, viewport.binding)),
        backend: session.backend!,
        entityId: entityId,
        onTitle: onEntityTitle,
        showStreamHeading: showProjectionHeading,
        catalog: session.catalog,
        onOpenEntity: viewport.openEntity,
        pinnedViewId: viewport.currentEntityId == null ? page?.viewId : null,
        viewport: viewport,
      );
    }

    // 页面可以全部隐藏；不能把公开投影当成候补入口。
    final projection = page?.projection;
    if (projection == null) {
      return _LiveEmptyWelcome(
        session: session,
        workspace: workspace,
        onOpenSettings: onOpenSettings,
        onSeedDemo: onSeedDemo,
      );
    }

    // 数据窗口已经按页面的 prefix/window 定界。
    return LiveProjectionView(
      key: ObjectKey(viewport.store),
      catalog: session.catalog,
      page: page,
      store: viewport.store!,
      lens: viewport.projectionLens,
      showHeading: showProjectionHeading,
      onOpenEntity: viewport.openEntity,
      onLensChanged: viewport.setProjectionLens,
      viewport: viewport,
    );
  }
}

class _LiveEmptyWelcome extends StatelessWidget {
  const _LiveEmptyWelcome({
    required this.session,
    required this.workspace,
    required this.onOpenSettings,
    required this.onSeedDemo,
  });

  final LiveSessionController session;
  final WorkspaceController workspace;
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
              Text(
                workspace.allPages.isEmpty ? '还没有页面' : '没有固定的页面',
                style: t.pageTitleStyle,
              ),
              const SizedBox(height: 8),
              Text(
                workspace.allPages.isEmpty
                    ? '新建一个情景，或从已保存的记录创建页面。'
                    : '从目录打开未列出的页面，或把常用页面重新固定。隐藏页面不会删除记录。',
                textAlign: TextAlign.center,
                style: t.textStyle(SynapTextRole.body),
              ),
              const SizedBox(height: 24),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                alignment: WrapAlignment.center,
                children: [
                  SynapButton(
                    label: '设置',
                    icon: Icons.tune_rounded,
                    onPressed: onOpenSettings,
                  ),
                  if (workspace.allPages.isEmpty &&
                      session.projections.contains(workspacePages))
                    SynapButton(
                      label: '载入演示工作区',
                      icon: Icons.layers_outlined,
                      onPressed: onSeedDemo,
                    ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}
