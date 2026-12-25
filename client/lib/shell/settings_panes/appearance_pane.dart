import 'package:flutter/material.dart';

import '../../design/platform_style.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'settings_group.dart';

/// 分页 1：外观（明暗模式 + 平台设计规范）
class AppearancePane extends StatelessWidget {
  const AppearancePane({super.key, required this.styleController});

  final StyleController styleController;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final styleCtrl = styleController;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('明暗模式', style: t.sectionLabelStyle),
        const SizedBox(height: 8),
        SynapSegment<ThemeAppearance>(
          value: styleCtrl.appearance,
          items: [
            for (final a in ThemeAppearance.values)
              (value: a, label: a.label, icon: a.icon),
          ],
          onChanged: styleCtrl.setAppearance,
        ),
        const SizedBox(height: 24),
        Row(
          children: [
            Text('平台设计规范', style: t.sectionLabelStyle),
            const Spacer(),
            SynapBadge(
              label: '当前本机：${styleCtrl.nativeStyle.shortLabel}',
              tone: SynapTone.neutral,
            ),
          ],
        ),
        const SizedBox(height: 6),
        Text(
          '外壳与基础控件贴合对应平台设计规范；内部页面与默认兜底渲染全平台共享同一套代码。',
          style: t.textStyle(SynapTextRole.caption),
        ),
        const SizedBox(height: 12),
        SettingsGroupCard(
          children: [
            for (final style in PlatformStyle.values)
              SettingsTileRow(
                leading: Icon(
                  style.icon,
                  size: 18,
                  color: styleCtrl.style == style ? t.accent : t.textSecondary,
                ),
                title: style.label,
                subtitle: style.description,
                onTap: () => styleCtrl.setStyle(style),
                trailing: SizedBox(
                  width: 18,
                  child: styleCtrl.style == style
                      ? Icon(Icons.check_rounded, size: 18, color: t.accent)
                      : null,
                ),
              ),
          ],
        ),
      ],
    );
  }
}
