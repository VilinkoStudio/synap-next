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
    this.stamp,
    this.children,
    this.onTap,
    this.selected = false,
    this.flat = false,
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

  /// 宿主给出的时间。不是插件槽位：插件接管行尾时它仍在。
  final Widget? stamp;
  final Widget? children;
  final VoidCallback? onTap;
  final bool selected;

  /// `card` 密度不画卡片，平铺成流里的一段。
  final bool flat;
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

  /// `row` 密度：开启 `lead · title · meta(限容量) · stamp · trail`，
  /// 用于列表、大纲、时间线。行平铺在内容列里，不各自成卡。
  Widget _buildRow(BuildContext context) => _line(context, titleLines: 1);

  /// 一条平铺的记录：第一行是勾选/圆点、标题、标签和时间，正文接在标题下面。
  /// 列表行只有第一行；情景流里的记录连同正文一起铺开。
  Widget _line(
    BuildContext context, {
    required int titleLines,
    List<Widget> below = const [],
  }) {
    final t = SynapTokens.of(context);
    return SynapSurface(
      padding: EdgeInsets.fromLTRB(
        lead == null
            ? SynapLayout.inset
            : SynapLayout.inset - SynapLayout.leadGap,
        below.isEmpty ? 7 : 10,
        SynapLayout.inset,
        below.isEmpty ? 7 : 14,
      ),
      selected: selected,
      embedded: true,
      onTap: onTap,
      child: LayoutBuilder(
        builder: (context, constraints) {
          final wide = constraints.maxWidth >= SynapBreakpoints.dialogNarrow;
          final visibleMeta = _boundedMeta(
            meta,
            maxItems: wide ? 3 : 4,
            tokens: t,
          );
          final bare = title.isEmpty && body != null && flat;
          final heading = bare
              ? body!
              : Text(
                  title,
                  maxLines: titleLines,
                  overflow: TextOverflow.ellipsis,
                  style: t
                      .textStyle(SynapTextRole.title)
                      .copyWith(
                        fontSize: 14.5,
                        fontWeight: below.isEmpty
                            ? FontWeight.w500
                            : FontWeight.w600,
                        color: titleStrikethrough ? t.textMuted : t.textPrimary,
                        decoration: titleStrikethrough
                            ? TextDecoration.lineThrough
                            : null,
                      ),
                );
          return Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (lead != null) ...[
                ConstrainedBox(
                  constraints: const BoxConstraints(
                    minWidth: SynapLayout.lead,
                    minHeight: SynapLayout.lead,
                  ),
                  child: Center(widthFactor: 1, heightFactor: 1, child: lead),
                ),
                const SizedBox(width: SynapLayout.leadGap),
              ],
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    ConstrainedBox(
                      constraints: const BoxConstraints(
                        minHeight: SynapLayout.lead,
                      ),
                      child: Row(
                        crossAxisAlignment: bare
                            ? CrossAxisAlignment.start
                            : CrossAxisAlignment.center,
                        children: [
                          Expanded(child: _title(heading)),
                          if (wide && visibleMeta.isNotEmpty) ...[
                            const SizedBox(width: 12),
                            ConstrainedBox(
                              constraints: BoxConstraints(
                                maxWidth: constraints.maxWidth * 0.42,
                              ),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                spacing: 6,
                                children: [
                                  for (final item in visibleMeta)
                                    Flexible(child: item),
                                ],
                              ),
                            ),
                          ],
                          if (stamp != null) ...[
                            const SizedBox(width: 12),
                            stamp!,
                          ],
                          if (trail != null) ...[
                            const SizedBox(width: 6),
                            trail!,
                          ],
                        ],
                      ),
                    ),
                    if (!wide && visibleMeta.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.only(bottom: 4),
                        child: Wrap(
                          spacing: 6,
                          runSpacing: 4,
                          crossAxisAlignment: WrapCrossAlignment.center,
                          children: visibleMeta,
                        ),
                      ),
                    ...below,
                  ],
                ),
              ),
            ],
          );
        },
      ),
    );
  }

  /// `card` 密度：全部槽位开启，body 限高摘要、figures 限 4 项、children 紧凑预览。
  /// 没有标题时直接读正文，不留空标题行。
  Widget _buildCard(BuildContext context) {
    final t = SynapTokens.of(context);
    final untitled = title.isEmpty && body != null;
    final visibleFigures = figures.take(4).toList();
    if (flat) {
      return _line(
        context,
        titleLines: 2,
        below: [
          if (media != null) ...[const SizedBox(height: 6), media!],
          if (body != null && !untitled) ...[const SizedBox(height: 2), body!],
          if (visibleFigures.isNotEmpty) ...[
            const SizedBox(height: 10),
            Wrap(spacing: 8, runSpacing: 8, children: visibleFigures),
          ],
          if (children != null) ...[const SizedBox(height: 10), children!],
        ],
      );
    }
    final visibleMeta = _boundedMeta(meta, maxItems: 4, tokens: t);

    return SynapSurface(
      padding: const EdgeInsets.fromLTRB(16, 14, 14, 14),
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
                  untitled
                      ? body!
                      : Text(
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
          if (media != null) ...[const SizedBox(height: 10), media!],
          if (body != null && !untitled) ...[const SizedBox(height: 6), body!],
          if (visibleFigures.isNotEmpty) ...[
            const SizedBox(height: 10),
            Wrap(spacing: 8, runSpacing: 8, children: visibleFigures),
          ],
          if (children != null) ...[const SizedBox(height: 10), children!],
          if (visibleMeta.isNotEmpty || stamp != null) ...[
            const SizedBox(height: 10),
            Wrap(
              spacing: 6,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                if (stamp != null)
                  Padding(
                    padding: const EdgeInsets.only(right: 4),
                    child: stamp,
                  ),
                ...visibleMeta,
              ],
            ),
          ],
        ],
      ),
    );
  }

  /// `page` 密度：主画布整页文档感排版（全文 + 完整 children 区）。
  ///
  /// 标题、标签和正文缩进到列内文字线；children 里的行自带同样的缩进。
  Widget _buildPage(BuildContext context) {
    final t = SynapTokens.of(context);
    Widget inset(Widget child) => Padding(
      padding: const EdgeInsets.symmetric(horizontal: SynapLayout.inset),
      child: child,
    );
    return LayoutBuilder(
      builder: (context, constraints) {
        // 窄屏把操作放到标题下面，标题不被挤成两三个字一行。
        final wide = constraints.maxWidth >= SynapBreakpoints.dialogNarrow;
        final info = [...meta, ?stamp, if (!wide) ?trail];
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            inset(
              Row(
                children: [
                  if (lead != null) ...[lead!, const SizedBox(width: 12)],
                  Expanded(
                    child: _title(
                      Text(
                        title,
                        style: t.pageTitleStyle.copyWith(
                          color: titleStrikethrough ? t.textMuted : null,
                          decoration: titleStrikethrough
                              ? TextDecoration.lineThrough
                              : null,
                        ),
                      ),
                    ),
                  ),
                  if (wide && trail != null) ...[
                    const SizedBox(width: 12),
                    trail!,
                  ],
                ],
              ),
            ),
            if (info.isNotEmpty) ...[
              const SizedBox(height: 8),
              inset(
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: info,
                ),
              ),
            ],
            if (media != null) ...[const SizedBox(height: 18), inset(media!)],
            if (figures.isNotEmpty) ...[
              const SizedBox(height: 18),
              inset(Wrap(spacing: 10, runSpacing: 10, children: figures)),
            ],
            if (body != null) ...[const SizedBox(height: 16), inset(body!)],
            if (children != null) ...[const SizedBox(height: 28), children!],
          ],
        );
      },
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
    return [...items.take(maxItems), SynapBadge(label: '+$extra', plain: true)];
  }
}
