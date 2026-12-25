import 'package:flutter/material.dart';

import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'view_types.dart';

/// 012 §二.2 宿主唯一默认八槽卡框（Frame）× 四档密度（chip / row / card / page）。
///
/// 完全平台无关：只用 Flutter 核心排版 + `SynapTokens` + `SynapKit`。
/// 无论是系统默认渲染，还是插件仅接管单个槽位（如 `body` 或 `trail`），
/// 视觉骨架与容量预算都由这里统一托住，保证任何场景、任何风格下都不会撑爆或失调。
class SynapFrame extends StatelessWidget {
  const SynapFrame({
    super.key,
    required this.density,
    this.lead,
    required this.title,
    this.titleBuilder,
    this.meta = const [],
    this.body,
    this.media,
    this.figures = const [],
    this.trail,
    this.children,
    this.onTap,
    this.selected = false,
    this.embedded = false,
    this.titleStrikethrough = false,
  });

  final Density density;
  final Widget? lead;
  final String title;
  final Widget Function(Widget fallback)? titleBuilder;

  Widget _title(Widget fallback) => titleBuilder?.call(fallback) ?? fallback;
  final List<Widget> meta;
  final Widget? body;
  final Widget? media;
  final List<Widget> figures;
  final Widget? trail;
  final Widget? children;
  final VoidCallback? onTap;
  final bool selected;
  final bool embedded;
  final bool titleStrikethrough;

  @override
  Widget build(BuildContext context) {
    return switch (density) {
      Density.chip => _buildChip(context),
      Density.row => _buildRow(context),
      Density.card => _buildCard(context),
      Density.page => _buildPage(context),
    };
  }

  /// `chip` 密度：仅开启 `lead · title`，用于正文内联引用、反向链接、紧凑胶囊。
  Widget _buildChip(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 5),
      radius: t.controlRadius,
      subtle: true,
      selected: selected,
      onTap: onTap,
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (lead != null) ...[lead!, const SizedBox(width: 6)],
          Flexible(
            child: _title(
              Text(
                title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w500,
                  color: t.textPrimary,
                  decoration: titleStrikethrough
                      ? TextDecoration.lineThrough
                      : null,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// `row` 密度：开启 `lead · title · meta(限容量) · trail`，用于列表、大纲、时间线。
  Widget _buildRow(BuildContext context) {
    final t = SynapTokens.of(context);
    final visibleMeta = _boundedMeta(meta, maxItems: 3, tokens: t);

    return SynapSurface(
      padding: EdgeInsets.symmetric(
        horizontal: embedded ? 6 : 12,
        vertical: embedded ? 9 : 10,
      ),
      selected: selected,
      embedded: embedded,
      onTap: onTap,
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          if (lead != null) ...[lead!, const SizedBox(width: 10)],
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                _title(
                  Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: t
                        .textStyle(SynapTextRole.title)
                        .copyWith(
                          fontSize: 14,
                          fontWeight: FontWeight.w500,
                          color: titleStrikethrough
                              ? t.textMuted
                              : t.textPrimary,
                          decoration: titleStrikethrough
                              ? TextDecoration.lineThrough
                              : null,
                        ),
                  ),
                ),
                if (visibleMeta.isNotEmpty) ...[
                  const SizedBox(height: 4),
                  Wrap(
                    spacing: 6,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: visibleMeta,
                  ),
                ],
              ],
            ),
          ),
          if (trail != null) ...[const SizedBox(width: 10), trail!],
        ],
      ),
    );
  }

  /// `card` 密度：全部槽位开启，body 限高摘要、figures 限 4 项、children 紧凑预览。
  /// 没有标题时正文就在标题的位置上，和 lead、trail 齐平。
  Widget _buildCard(BuildContext context) {
    final t = SynapTokens.of(context);
    final untitled = title.isEmpty && body != null;
    final visibleMeta = _boundedMeta(meta, maxItems: 4, tokens: t);
    final visibleFigures = figures.take(4).toList();

    return SynapSurface(
      padding: const EdgeInsets.all(14),
      selected: selected,
      onTap: onTap,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (lead != null) ...[
                Padding(padding: const EdgeInsets.only(top: 1), child: lead!),
                const SizedBox(width: 9),
              ],
              Expanded(
                child: _title(
                  untitled ? body! : Text(
                    title,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: t
                        .textStyle(SynapTextRole.title)
                        .copyWith(
                          color: titleStrikethrough
                              ? t.textMuted
                              : t.textPrimary,
                          decoration: titleStrikethrough
                              ? TextDecoration.lineThrough
                              : null,
                        ),
                  ),
                ),
              ),
              if (trail != null) ...[const SizedBox(width: 8), trail!],
            ],
          ),
          if (visibleMeta.isNotEmpty) ...[
            const SizedBox(height: 8),
            Wrap(
              spacing: 6,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: visibleMeta,
            ),
          ],
          if (media != null) ...[const SizedBox(height: 10), media!],
          if (body != null && !untitled) ...[
            const SizedBox(height: 10),
            body!,
          ],
          if (visibleFigures.isNotEmpty) ...[
            const SizedBox(height: 10),
            Wrap(spacing: 8, runSpacing: 8, children: visibleFigures),
          ],
          if (children != null) ...[const SizedBox(height: 10), children!],
        ],
      ),
    );
  }

  /// `page` 密度：主画布整页文档感排版（全文 + 完整 children 区）。
  Widget _buildPage(BuildContext context) {
    final t = SynapTokens.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.center,
          children: [
            if (lead != null) ...[lead!, const SizedBox(width: 12)],
            Expanded(
              child: _title(
                Text(
                  title,
                  style: t.pageTitleStyle.copyWith(
                    decoration: titleStrikethrough
                        ? TextDecoration.lineThrough
                        : null,
                  ),
                ),
              ),
            ),
            if (trail != null) ...[const SizedBox(width: 12), trail!],
          ],
        ),
        if (meta.isNotEmpty) ...[
          const SizedBox(height: 12),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: meta,
          ),
        ],
        if (media != null) ...[const SizedBox(height: 18), media!],
        if (figures.isNotEmpty) ...[
          const SizedBox(height: 18),
          Wrap(spacing: 10, runSpacing: 10, children: figures),
        ],
        if (body != null) ...[const SizedBox(height: 18), body!],
        if (children != null) ...[const SizedBox(height: 24), children!],
      ],
    );
  }

  /// 012 槽位容量预算：`meta` 溢出自动折为 `+N`，防止卡片被插件标签撑爆。
  List<Widget> _boundedMeta(
    List<Widget> items, {
    required int maxItems,
    required SynapTokens tokens,
  }) {
    if (items.length <= maxItems) return items;
    final extra = items.length - maxItems;
    return [
      ...items.take(maxItems),
      SynapBadge(label: '+$extra', tone: SynapTone.neutral),
    ];
  }
}
