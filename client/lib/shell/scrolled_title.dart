import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

/// 大标题写在页面里，跟着内容滚。滚出去以后，顶栏才接着显示它。
/// 这样标题不会同时出现两遍，长页面里也始终知道自己在哪。
class ScrolledPastTitle extends StatelessWidget {
  const ScrolledPastTitle({super.key, required this.past, required this.child});

  final ValueNotifier<bool> past;
  final Widget child;

  static const double _threshold = 52;

  @override
  Widget build(BuildContext context) => NotificationListener<ScrollNotification>(
    onNotification: (notice) {
      if (notice.depth == 0 && notice.metrics.axis == Axis.vertical) {
        past.value = notice.metrics.pixels > _threshold;
      }
      return false;
    },
    child: child,
  );
}

class TitleWhenScrolled extends StatelessWidget {
  const TitleWhenScrolled({super.key, required this.past, required this.child});

  final ValueListenable<bool> past;
  final Widget child;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<bool>(
    valueListenable: past,
    builder: (_, visible, child) => AnimatedOpacity(
      duration: const Duration(milliseconds: 140),
      opacity: visible ? 1 : 0,
      alwaysIncludeSemantics: true,
      child: child,
    ),
    child: child,
  );
}
