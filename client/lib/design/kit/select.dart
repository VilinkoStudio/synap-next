part of '../synap_kit.dart';

/// 跨平台勾选框：Apple 偏柔和圆角 / Windows 4px 锐利方框 / M3 标准圆角。
class SynapCheckbox extends StatelessWidget {
  const SynapCheckbox({
    super.key,
    required this.value,
    required this.onChanged,
  });

  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (t.style == PlatformStyle.linux) {
      return adw.AdwCheckbox(value: value, onChanged: onChanged);
    }

    final radius = switch (t.style) {
      PlatformStyle.apple => 9.0,
      PlatformStyle.windows => 3.5,
      PlatformStyle.material => 4.5,
      PlatformStyle.linux => 4.0,
      PlatformStyle.web || PlatformStyle.auto => 5.0,
    };

    return MouseRegion(
      cursor: onChanged == null
          ? SystemMouseCursors.basic
          : SystemMouseCursors.click,
      child: GestureDetector(
        onTap: onChanged == null ? null : () => onChanged!(!value),
        behavior: HitTestBehavior.opaque,
        child: Padding(
          padding: const EdgeInsets.all(2),
          child: AnimatedContainer(
            duration: const Duration(milliseconds: 120),
            width: 18,
            height: 18,
            decoration: BoxDecoration(
              color: value ? t.accent : Colors.transparent,
              borderRadius: BorderRadius.circular(radius),
              border: Border.all(
                color: value ? t.accent : t.borderStrong,
                width: 1.5,
              ),
            ),
            child: value
                ? Icon(Icons.check_rounded, size: 13, color: t.onAccent)
                : null,
          ),
        ),
      ),
    );
  }
}

/// 跨平台开关：Apple 用真 `CupertinoSwitch`，Windows 用真 `fluent.ToggleSwitch`，其余走 Material 3。
class SynapSwitch extends StatelessWidget {
  const SynapSwitch({
    super.key,
    required this.value,
    required this.onChanged,
  });

  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (t.style == PlatformStyle.apple) {
      return Transform.scale(
        scale: 0.82,
        child: CupertinoSwitch(
          value: value,
          activeTrackColor: t.accent,
          onChanged: onChanged,
        ),
      );
    }
    if (t.style == PlatformStyle.windows) {
      return fluent.ToggleSwitch(
        checked: value,
        onChanged: onChanged,
      );
    }
    if (t.style == PlatformStyle.linux) {
      return adw.AdwSwitch(value: value, onChanged: onChanged);
    }
    return Transform.scale(
      scale: 0.85,
      child: Switch(
        value: value,
        onChanged: onChanged,
      ),
    );
  }
}

/// 视角 / 选项分段切换器（Lens Switcher 核心控件）：
/// Apple 走官方 `CupertinoSlidingSegmentedControl`，其余走按当前规范 Token 绘制的克制分段条。
class SynapSegment<T extends Object> extends StatelessWidget {
  const SynapSegment({
    super.key,
    required this.value,
    required this.items,
    required this.onChanged,
  });

  final T value;
  final List<({T value, String label, IconData? icon})> items;
  final ValueChanged<T> onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    if (items.isEmpty) return const SizedBox.shrink();

    if (t.style == PlatformStyle.apple) {
      return CupertinoSlidingSegmentedControl<T>(
        groupValue: value,
        thumbColor: t.surfaceBg,
        backgroundColor: t.surfaceSubtleBg,
        padding: const EdgeInsets.all(2),
        onValueChanged: (v) {
          if (v != null) onChanged(v);
        },
        children: {
          for (final item in items)
            item.value: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (item.icon != null) ...[
                    Icon(
                      item.icon,
                      size: 13.5,
                      color: item.value == value ? t.textPrimary : t.textSecondary,
                    ),
                    const SizedBox(width: 5),
                  ],
                  Text(
                    item.label,
                    style: TextStyle(
                      fontSize: 12.5,
                      fontWeight:
                          item.value == value ? FontWeight.w600 : FontWeight.w400,
                      color: item.value == value ? t.textPrimary : t.textSecondary,
                    ),
                  ),
                ],
              ),
            ),
        },
      );
    }

    if (t.style == PlatformStyle.linux) {
      return adw.AdwToggleGroup<T>(
        selectedValue: value,
        onChanged: onChanged,
        height: 30,
        itemPadding: const EdgeInsets.symmetric(horizontal: 10),
        items: [
          for (final item in items)
            adw.AdwToggleItem<T>.withLabel(
              value: item.value,
              icon: item.icon == null ? null : Icon(item.icon, size: 13.5),
              label: Text(
                item.label,
                style: const TextStyle(fontSize: 12.5),
              ),
            ),
        ],
      );
    }

    final outerRadius = t.style == PlatformStyle.material ? 999.0 : t.controlRadius + 2;
    final innerRadius = t.style == PlatformStyle.material ? 999.0 : t.controlRadius;

    return Container(
      padding: const EdgeInsets.all(3),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg,
        borderRadius: BorderRadius.circular(outerRadius),
        border: Border.all(color: t.border, width: t.borderWidth),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final item in items)
            _SegmentButton(
              label: item.label,
              icon: item.icon,
              selected: item.value == value,
              radius: innerRadius,
              onTap: () => onChanged(item.value),
            ),
        ],
      ),
    );
  }
}

class _SegmentButton extends StatelessWidget {
  const _SegmentButton({
    required this.label,
    required this.icon,
    required this.selected,
    required this.radius,
    required this.onTap,
  });

  final String label;
  final IconData? icon;
  final bool selected;
  final double radius;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        onTap: onTap,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 120),
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
          decoration: BoxDecoration(
            color: selected
                ? (t.style == PlatformStyle.material ? t.selectedBg : t.surfaceBg)
                : Colors.transparent,
            borderRadius: BorderRadius.circular(radius),
            border: selected && t.style != PlatformStyle.material
                ? Border.all(color: t.border, width: t.borderWidth)
                : null,
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (icon != null) ...[
                Icon(
                  icon,
                  size: 13.5,
                  color: selected ? t.textPrimary : t.textSecondary,
                ),
                const SizedBox(width: 5),
              ],
              Text(
                label,
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
                  color: selected ? t.textPrimary : t.textSecondary,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
