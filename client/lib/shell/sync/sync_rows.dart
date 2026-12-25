import 'dart:async';

import 'package:flutter/material.dart';

import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'sync_words.dart';

/// 设备和中继共用的一行：图标、名字、一句现状。点开才看到细节和操作。
class SyncRow extends StatefulWidget {
  const SyncRow({
    super.key,
    required this.icon,
    required this.title,
    required this.words,
    this.badge,
    this.trailing,
    this.children = const [],
  });

  final IconData icon;
  final String title;
  final LineWords words;
  final String? badge;
  final Widget? trailing;

  /// 展开后的内容。没有细节也没有子项时，这一行不能展开。
  final List<Widget> children;

  @override
  State<SyncRow> createState() => _SyncRowState();
}

class _SyncRowState extends State<SyncRow> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return CalmWords(
      words: widget.words,
      builder: (context, words) {
        final (tone, _) = t.tone(words.tone);
        final attention = words.tone == SynapTone.warn;
        // 要人动手的事直接说完，不藏在展开里。
        final said = attention ? words.detail : null;
        final folded = attention ? null : words.detail;
        final foldable = folded != null || widget.children.isNotEmpty;
        final head = Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
          child: Row(
            children: [
              Icon(widget.icon, size: 20, color: t.textSecondary),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Flexible(
                          child: Text(
                            widget.title,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontSize: 13.5,
                              fontWeight: FontWeight.w600,
                              color: t.textPrimary,
                            ),
                          ),
                        ),
                        if (widget.badge != null) ...[
                          const SizedBox(width: 8),
                          SynapBadge(label: widget.badge!),
                        ],
                      ],
                    ),
                    const SizedBox(height: 2),
                    Text(
                      words.line,
                      style: t
                          .textStyle(SynapTextRole.caption)
                          .copyWith(
                            fontSize: 12.5,
                            color: words.tone == SynapTone.neutral
                                ? t.textSecondary
                                : tone,
                          ),
                    ),
                    if (said != null) ...[
                      const SizedBox(height: 2),
                      Text(
                        said,
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(color: t.textSecondary),
                      ),
                    ],
                  ],
                ),
              ),
              if (widget.trailing != null) ...[
                const SizedBox(width: 8),
                widget.trailing!,
              ],
              if (foldable) ...[
                const SizedBox(width: 6),
                AnimatedRotation(
                  turns: _open ? 0.5 : 0,
                  duration: const Duration(milliseconds: 140),
                  child: Icon(
                    Icons.expand_more_rounded,
                    size: 18,
                    color: t.textMuted,
                  ),
                ),
              ],
            ],
          ),
        );
        if (!foldable) return head;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Semantics(
              button: true,
              expanded: _open,
              child: Material(
                type: MaterialType.transparency,
                child: InkWell(
                  onTap: () => setState(() => _open = !_open),
                  hoverColor: t.hoverBg,
                  splashFactory: t.useSplash
                      ? InkRipple.splashFactory
                      : NoSplash.splashFactory,
                  child: head,
                ),
              ),
            ),
            if (_open)
              Padding(
                padding: const EdgeInsets.fromLTRB(46, 4, 14, 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (folded != null)
                      Text(
                        folded,
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(color: t.textSecondary, height: 1.5),
                      ),
                    for (final child in widget.children) ...[
                      const SizedBox(height: 10),
                      child,
                    ],
                  ],
                ),
              ),
          ],
        );
      },
    );
  }
}

/// 一闪而过的状态不显示：送一条改动只要几十毫秒，句子跟着跳两下只会让人
/// 以为出了什么事。持续超过 [patience] 才换上。
class CalmWords extends StatefulWidget {
  const CalmWords({super.key, required this.words, required this.builder});

  static const Duration patience = Duration(milliseconds: 500);

  final LineWords words;
  final Widget Function(BuildContext context, LineWords words) builder;

  @override
  State<CalmWords> createState() => _CalmWordsState();
}

class _CalmWordsState extends State<CalmWords> {
  late LineWords _shown = widget.words;
  Timer? _timer;

  @override
  void didUpdateWidget(covariant CalmWords oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!widget.words.passing || _shown.passing) {
      _timer?.cancel();
      _timer = null;
      _shown = widget.words;
    } else {
      _timer ??= Timer(CalmWords.patience, () {
        _timer = null;
        setState(() => _shown = widget.words);
      });
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.builder(context, _shown);
}

/// 一段说明加上它自己的按钮。宽的时候并排，窄的时候按钮落到下面。
class SyncStatement extends StatelessWidget {
  const SyncStatement({
    super.key,
    required this.icon,
    required this.title,
    required this.body,
    this.tone = SynapTone.neutral,
    this.actions = const [],
  });

  final IconData icon;
  final String title;
  final String body;
  final SynapTone tone;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final (fg, bg) = t.tone(tone);
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Container(
            width: 34,
            height: 34,
            decoration: BoxDecoration(
              color: bg,
              borderRadius: BorderRadius.circular(t.controlRadius),
            ),
            child: Icon(icon, size: 18, color: fg),
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Semantics(
                  liveRegion: true,
                  child: Text(title, style: t.textStyle(SynapTextRole.title)),
                ),
                if (body.isNotEmpty) ...[
                  const SizedBox(height: 3),
                  Text(
                    body,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(
                          fontSize: 12.5,
                          height: 1.5,
                          color: t.textSecondary,
                        ),
                  ),
                ],
                if (actions.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  Wrap(spacing: 8, runSpacing: 8, children: actions),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }
}
