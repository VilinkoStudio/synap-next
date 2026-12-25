import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

/// 换页时换一份新的标题可见性通知；旧页迟到的滚动改不到新页顶栏。
ValueNotifier<bool> replaceScrolledTitleNotifier(
  ValueNotifier<bool> previous,
) {
  WidgetsBinding.instance.addPostFrameCallback((_) => previous.dispose());
  return ValueNotifier(false);
}

/// 页内大标题跟着内容滚；只有它真的离开滚动视口后，顶栏才接着显示标题。
/// 固定不滚的页头（如流式页签上方）会一直算可见，避免和顶栏重复。
class ScrolledPastTitle extends StatefulWidget {
  const ScrolledPastTitle({super.key, required this.past, required this.child});

  final ValueNotifier<bool> past;
  final Widget child;

  @override
  State<ScrolledPastTitle> createState() => _ScrolledPastTitleState();
}

class _ScrolledPastTitleState extends State<ScrolledPastTitle>
    with WidgetsBindingObserver {
  final _anchors = <_ScrolledTitleAnchorState>{};
  bool _scheduled = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeMetrics() => _scheduleCheck();

  @override
  void didUpdateWidget(ScrolledPastTitle oldWidget) {
    super.didUpdateWidget(oldWidget);
    _scheduleCheck();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  void _register(_ScrolledTitleAnchorState anchor) {
    _anchors.add(anchor);
    _scheduleCheck();
  }

  void _unregister(_ScrolledTitleAnchorState anchor) {
    _anchors.remove(anchor);
    _scheduleCheck();
  }

  void _scheduleCheck() {
    if (_scheduled) return;
    _scheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _scheduled = false;
      if (mounted) _update();
    });
  }

  void _update() {
    final visible = _anchors.any((anchor) => anchor.isVisible);
    final past = !visible;
    if (widget.past.value != past) widget.past.value = past;
  }

  @override
  Widget build(BuildContext context) {
    // 内容或高度可能在没有滚动通知时变化；每帧布局后复核一次。
    _scheduleCheck();
    return NotificationListener<ScrollNotification>(
      onNotification: (notice) {
        if (notice.metrics.axis == Axis.vertical) _scheduleCheck();
        return false;
      },
      child: NotificationListener<ScrollMetricsNotification>(
        onNotification: (notice) {
          if (notice.metrics.axis == Axis.vertical) _scheduleCheck();
          return false;
        },
        child: _ScrolledTitleScope(state: this, child: widget.child),
      ),
    );
  }
}

class _ScrolledTitleScope extends InheritedWidget {
  const _ScrolledTitleScope({required this.state, required super.child});

  final _ScrolledPastTitleState state;

  static _ScrolledPastTitleState? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<_ScrolledTitleScope>()?.state;

  @override
  bool updateShouldNotify(_ScrolledTitleScope oldWidget) =>
      state != oldWidget.state;
}

/// 标出页面里的大标题，让顶栏按它的真实位置决定是否补上标题。
class ScrolledTitleAnchor extends StatefulWidget {
  const ScrolledTitleAnchor({super.key, required this.child});

  final Widget child;

  @override
  State<ScrolledTitleAnchor> createState() => _ScrolledTitleAnchorState();
}

class _ScrolledTitleAnchorState extends State<ScrolledTitleAnchor> {
  _ScrolledPastTitleState? _scope;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final next = _ScrolledTitleScope.maybeOf(context);
    if (next == _scope) return;
    _scope?._unregister(this);
    _scope = next;
    _scope?._register(this);
  }

  @override
  void dispose() {
    _scope?._unregister(this);
    super.dispose();
  }

  /// 标题仍与最近滚动视口的可见区域相交就算看得见。
  /// 不在滚动视口里的固定标题只要布置完成就始终可见。
  bool get isVisible {
    if (!mounted) return false;
    final object = context.findRenderObject();
    if (object is! RenderBox || !object.attached || !object.hasSize) {
      return false;
    }
    final RenderBox? box = switch (RenderAbstractViewport.maybeOf(object)) {
      final RenderBox viewport => viewport,
      _ => null,
    };
    if (box == null || !box.attached || !box.hasSize) {
      return true;
    }
    final top = object.localToGlobal(Offset.zero).dy;
    final bottom = top + object.size.height;
    final viewTop = box.localToGlobal(Offset.zero).dy;
    final viewBottom = viewTop + box.size.height;
    return bottom > viewTop && top < viewBottom;
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class TitleWhenScrolled extends StatelessWidget {
  const TitleWhenScrolled({super.key, required this.past, required this.child});

  final ValueListenable<bool> past;
  final Widget child;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<bool>(
    valueListenable: past,
    builder: (_, visible, child) => ExcludeSemantics(
      // 页内标题仍看得见时，顶栏这份只是布局占位，不重复念给读屏。
      excluding: !visible,
      child: AnimatedOpacity(
        duration: const Duration(milliseconds: 140),
        opacity: visible ? 1 : 0,
        child: child,
      ),
    ),
    child: child,
  );
}
