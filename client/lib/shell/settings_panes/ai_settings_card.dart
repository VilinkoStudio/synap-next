import 'package:flutter/material.dart';

import '../../design/platform_style.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 卡片内反馈消息。
typedef AiFeedback = ({String text, SynapTone tone});

/// 卡片内部输入框的微凹陷底色，确保与卡片表面拉开柔和层级。
Color aiCardFieldFill(SynapTokens t) {
  if (t.isDark && t.style != PlatformStyle.material) return t.canvasBg;
  return t.surfaceSubtleBg;
}

/// 轻量语义提示条（用于只读模式、加载错误等页面级提示）。
class AiNoticeBanner extends StatelessWidget {
  const AiNoticeBanner({
    super.key,
    required this.icon,
    required this.text,
    this.tone = SynapTone.neutral,
  });

  final IconData icon;
  final String text;
  final SynapTone tone;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (fg, bg) = t.tone(tone);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(t.controlRadius),
        border: Border.all(
          color: tone == SynapTone.neutral
              ? t.border
              : fg.withValues(alpha: 0.24),
          width: t.borderWidth,
        ),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 1),
            child: Icon(icon, size: 15, color: fg),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              text,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: t.textPrimary, height: 1.4),
            ),
          ),
        ],
      ),
    );
  }
}

/// 分组设置卡片（Header + 分隔表单行 + 可选说明 + Footer 操作栏）。
class AiServiceCard extends StatelessWidget {
  const AiServiceCard({
    super.key,
    required this.icon,
    required this.title,
    required this.subtitle,
    required this.statusLabel,
    required this.statusTone,
    required this.rows,
    required this.action,
    this.iconActive = false,
    this.error,
    this.note,
    this.feedback,
    this.footerHint,
    this.dirty = false,
  });

  final IconData icon;
  final String title;
  final String subtitle;
  final String statusLabel;
  final SynapTone statusTone;
  final bool iconActive;
  final List<Widget> rows;
  final String? error;
  final String? note;
  final AiFeedback? feedback;
  final String? footerHint;
  final bool dirty;
  final Widget action;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final footerBg = t.isDark
        ? Colors.black.withValues(alpha: 0.14)
        : t.surfaceSubtleBg.withValues(alpha: 0.55);

    return SynapSurface(
      padding: EdgeInsets.zero,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(
          (t.cardRadius - t.borderWidth).clamp(0.0, t.cardRadius),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            // Header
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  Container(
                    width: 34,
                    height: 34,
                    decoration: BoxDecoration(
                      color: iconActive ? t.accentSoft : t.surfaceSubtleBg,
                      borderRadius: BorderRadius.circular(t.controlRadius),
                      border: Border.all(
                        color: iconActive
                            ? t.accent.withValues(alpha: 0.25)
                            : t.border,
                        width: t.borderWidth,
                      ),
                    ),
                    child: Icon(
                      icon,
                      size: 18,
                      color: iconActive ? t.accent : t.textSecondary,
                    ),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Row(
                          children: [
                            Flexible(
                              child: Text(
                                title,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: t
                                    .textStyle(SynapTextRole.title)
                                    .copyWith(fontSize: 14.5),
                              ),
                            ),
                            const SizedBox(width: 8),
                            SynapBadge(label: statusLabel, tone: statusTone),
                          ],
                        ),
                        const SizedBox(height: 2),
                        Text(
                          subtitle,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: t
                              .textStyle(SynapTextRole.caption)
                              .copyWith(height: 1.35),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
            const SynapDivider(),
            // Error strip inside card
            if (error != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
                child: AiNoticeBanner(
                  icon: Icons.error_outline_rounded,
                  text: error!,
                  tone: SynapTone.danger,
                ),
              ),
            // Rows with hairline inset dividers
            for (var i = 0; i < rows.length; i++) ...[
              if (i > 0)
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: const SynapDivider(),
                ),
              Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 16,
                  vertical: 9,
                ),
                child: rows[i],
              ),
            ],
            // Quiet inline note (borderless, low visual weight)
            if (note != null) ...[
              const Padding(
                padding: EdgeInsets.symmetric(horizontal: 16),
                child: SynapDivider(),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 10, 16, 12),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Padding(
                      padding: const EdgeInsets.only(top: 1.5),
                      child: Icon(
                        Icons.info_outline_rounded,
                        size: 13.5,
                        color: t.textMuted,
                      ),
                    ),
                    const SizedBox(width: 7),
                    Expanded(
                      child: Text(
                        note!,
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(fontSize: 11.5, height: 1.45),
                      ),
                    ),
                  ],
                ),
              ),
            ],
            const SynapDivider(),
            // Footer
            Container(
              color: footerBg,
              padding: const EdgeInsets.fromLTRB(16, 10, 16, 10),
              child: LayoutBuilder(
                builder: (context, constraints) {
                  final status = _buildFooterStatus(t);
                  if (constraints.maxWidth < 340) {
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        if (status != null) ...[
                          status,
                          const SizedBox(height: 8),
                        ],
                        Align(alignment: Alignment.centerRight, child: action),
                      ],
                    );
                  }
                  return Row(
                    children: [
                      Expanded(child: status ?? const SizedBox.shrink()),
                      const SizedBox(width: 12),
                      action,
                    ],
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget? _buildFooterStatus(SynapTokens t) {
    final fb = feedback;
    if (fb != null) {
      final (fg, _) = t.tone(fb.tone);
      final icon = switch (fb.tone) {
        SynapTone.ok => Icons.check_circle_outline_rounded,
        SynapTone.danger => Icons.error_outline_rounded,
        SynapTone.warn => Icons.warning_amber_rounded,
        _ => Icons.info_outline_rounded,
      };
      return Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          Icon(icon, size: 15, color: fg),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              fb.text,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: fg, height: 1.3),
            ),
          ),
        ],
      );
    }
    if (dirty) {
      return Row(
        children: [
          Container(
            width: 6,
            height: 6,
            decoration: BoxDecoration(color: t.warn, shape: BoxShape.circle),
          ),
          const SizedBox(width: 7),
          Flexible(
            child: Text(
              '有未保存更改',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: t.textStyle(SynapTextRole.caption).copyWith(color: t.warn),
            ),
          ),
        ],
      );
    }
    if (footerHint != null) {
      return Text(
        footerHint!,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: t.textStyle(SynapTextRole.caption).copyWith(fontSize: 11.5),
      );
    }
    return null;
  }
}

/// 响应式属性行：宽屏左标签右输入（类似 macOS 设置 / AdwActionRow），窄屏自动上下堆叠。
class AiSettingRow extends StatelessWidget {
  const AiSettingRow({
    super.key,
    required this.label,
    required this.child,
    this.caption,
    this.captionColor,
    this.savedDot = false,
  });

  final String label;
  final String? caption;
  final Color? captionColor;
  final bool savedDot;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final labelWidget = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: Text(
                label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w500,
                  color: t.textPrimary,
                ),
              ),
            ),
            if (savedDot) ...[
              const SizedBox(width: 6),
              Container(
                width: 6,
                height: 6,
                decoration: BoxDecoration(color: t.ok, shape: BoxShape.circle),
              ),
            ],
          ],
        ),
        if (caption != null) ...[
          const SizedBox(height: 1.5),
          Text(
            caption!,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: t
                .textStyle(SynapTextRole.caption)
                .copyWith(fontSize: 11, color: captionColor ?? t.textMuted),
          ),
        ],
      ],
    );

    return LayoutBuilder(
      builder: (context, constraints) {
        if (constraints.maxWidth < 380) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [labelWidget, const SizedBox(height: 6), child],
          );
        }
        return Row(
          crossAxisAlignment: CrossAxisAlignment.center,
          children: [
            SizedBox(width: 96, child: labelWidget),
            const SizedBox(width: 14),
            Expanded(child: child),
          ],
        );
      },
    );
  }
}

/// 带显隐切换按钮的密钥输入框。
class AiSecretField extends StatefulWidget {
  const AiSecretField({
    super.key,
    required this.controller,
    required this.enabled,
    required this.hintText,
    this.onChanged,
  });

  final TextEditingController controller;
  final bool enabled;
  final String hintText;
  final ValueChanged<String>? onChanged;

  @override
  State<AiSecretField> createState() => _AiSecretFieldState();
}

class _AiSecretFieldState extends State<AiSecretField> {
  bool _obscured = true;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return SynapTextField(
      controller: widget.controller,
      prefixIcon: Icons.key_rounded,
      enabled: widget.enabled,
      obscureText: _obscured,
      autocorrect: false,
      enableSuggestions: false,
      fillColor: aiCardFieldFill(t),
      hintText: widget.hintText,
      onChanged: widget.onChanged,
      suffixIcon: Tooltip(
        message: _obscured ? '显示密钥' : '隐藏密钥',
        child: InkWell(
          borderRadius: BorderRadius.circular(t.controlRadius),
          onTap: () => setState(() => _obscured = !_obscured),
          child: Icon(
            _obscured
                ? Icons.visibility_outlined
                : Icons.visibility_off_outlined,
            size: 16,
            color: t.textMuted,
          ),
        ),
      ),
    );
  }
}
