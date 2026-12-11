import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/main.dart';

void main() {
  testWidgets('桌面端场景切换、Lens 切换与五端平台规范渲染均不报错', (tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    for (final style in PlatformStyle.values) {
      await tester.pumpWidget(
        SynapClientApp(
          nodeUrl: 'http://127.0.0.1:8790',
          initialStyle: style,
        ),
      );
      await tester.pumpAndSettle();

      // 首页概览正常渲染
      expect(find.text('首页概览'), findsWidgets);
    }

    // 切到情景「日本旅行」并切换文档流 ↔ 时间线 Lens
    await tester.tap(find.text('日本旅行').first);
    await tester.pumpAndSettle();
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);

    await tester.tap(find.text('时间线'));
    await tester.pumpAndSettle();
    expect(find.text('时间线成员流'), findsOneWidget);

    // 切到咖啡冲煮，验证紧耦合插件卡片与降级回默认八槽卡框
    await tester.tap(find.text('咖啡冲煮').first);
    await tester.pumpAndSettle();
    expect(find.text('粉水比'), findsWidgets);

    await tester.tap(find.text('默认八槽卡框'));
    await tester.pumpAndSettle();
    expect(find.text('ratio'), findsWidgets);

    // 打开右侧上下文/检查面板
    await tester.tap(find.byTooltip('上下文与检查面板'));
    await tester.pumpAndSettle();
    expect(find.text('上下文与检查'), findsOneWidget);
  });

  testWidgets('窄屏移动端布局与快捷录入正常运作', (tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      const SynapClientApp(
        nodeUrl: 'http://127.0.0.1:8790',
        initialStyle: PlatformStyle.apple,
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('首页'), findsOneWidget);
    expect(find.text('情景'), findsOneWidget);

    // 弹出快捷录入并提交一条待办
    await tester.tap(find.byIcon(Icons.add_rounded).first);
    await tester.pumpAndSettle();

    await tester.enterText(find.byType(TextField), '待办 测试同步录入');
    await tester.pumpAndSettle();
    await tester.tap(find.text('记下来 (Enter)'));
    await tester.pumpAndSettle();

    // 切到待办页验证新条目已落入工作区
    await tester.tap(find.text('待办').last);
    await tester.pumpAndSettle();
    expect(find.text('测试同步录入'), findsOneWidget);
  });

  testWidgets('Linux (Adwaitter) 真实 GTK4 控件渲染与交互全通', (tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      const SynapClientApp(
        nodeUrl: 'http://127.0.0.1:8790',
        initialStyle: PlatformStyle.linux,
      ),
    );
    await tester.pumpAndSettle();

    // 切到日本旅行（AdwCard + AdwToggleGroup + AdwButton + AdwCheckbox）
    await tester.tap(find.text('日本旅行').first);
    await tester.pumpAndSettle();
    expect(find.text('内嵌集合插件 · 花费汇总'), findsOneWidget);

    await tester.tap(find.text('时间线'));
    await tester.pumpAndSettle();
    expect(find.text('时间线成员流'), findsOneWidget);

    // 点开一条记录并展开右侧检查面板（含 AdwSwitch）
    await tester.tap(find.text('浅草与藏前的清晨').first);
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('上下文与检查面板'));
    await tester.pumpAndSettle();
    expect(find.text('所属情景'), findsWidgets);
  });
}
