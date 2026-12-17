import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:synap/synap_app.dart';
import 'package:synap/theme/theme_palette.dart';

void main() {
  testWidgets('AI 设置可添加服务商并从更多菜单编辑和删除', (tester) async {
    FlutterSecureStorage.setMockInitialValues({});
    await tester.pumpWidget(
      SynapApp(initialThemeMode: ThemeMode.light, saveThemeMode: (_) async {}),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('设置'),
      ),
    );
    await tester.pumpAndSettle();
    for (final tile in tester.widgetList<ListTile>(find.byType(ListTile))) {
      final bounds = tester.getRect(find.byWidget(tile));
      expect(
        tester.getRect(find.byWidget(tile.leading!)).left - bounds.left,
        16,
      );
      expect(
        bounds.right - tester.getRect(find.byWidget(tile.trailing!)).right,
        16,
      );
    }
    await tester.tap(find.text('AI 设置'));
    await tester.pumpAndSettle();
    expect(find.byType(NavigationRail), findsNothing);
    expect(find.text('暂无服务商'), findsOneWidget);
    final addProvider = find.widgetWithText(FloatingActionButton, '添加服务商');
    await tester.tap(addProvider);
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(find.text('AI 设置'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.text('暂无服务商'), findsOneWidget);

    await tester.tap(addProvider);
    await tester.pumpAndSettle();

    final fields = find.byType(TextFormField);
    await tester.enterText(fields.at(0), '测试服务商');
    await tester.enterText(fields.at(1), 'invalid-url');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.text('请输入完整的 HTTP 或 HTTPS 地址'), findsOneWidget);
    await tester.enterText(fields.at(1), 'https://api.example.com/v1');
    await tester.enterText(fields.at(2), 'test-only-key');
    expect(
      tester.widget<EditableText>(find.byType(EditableText).at(2)).obscureText,
      isTrue,
    );
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.text('测试服务商'), findsOneWidget);
    expect(find.text('https://api.example.com/v1'), findsOneWidget);
    expect(find.text('test-only-key'), findsNothing);
    final providerTile = tester.widget<ListTile>(find.byType(ListTile));
    final providerBounds = tester.getRect(find.byWidget(providerTile));
    expect(
      tester.getRect(find.byWidget(providerTile.leading!)).left -
          providerBounds.left,
      16,
    );
    expect(
      providerBounds.right -
          tester.getRect(find.byWidget(providerTile.trailing!)).right,
      12,
    );

    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    await tester.tap(find.text('AI 设置'));
    await tester.pumpAndSettle();
    final more = find.byTooltip('更多操作');
    await tester.tap(more);
    await tester.pumpAndSettle();
    expect(find.widgetWithText(MenuItemButton, '删除'), findsOneWidget);
    await tester.tap(find.widgetWithText(MenuItemButton, '编辑'));
    await tester.pumpAndSettle();
    expect(find.text('编辑服务商'), findsOneWidget);
    expect(find.byType(AlertDialog), findsOneWidget);
    final editFields = tester
        .widgetList<EditableText>(
          find.descendant(
            of: find.byType(AlertDialog),
            matching: find.byType(EditableText),
          ),
        )
        .toList();
    expect(editFields.map((field) => field.controller.text), [
      '测试服务商',
      'https://api.example.com/v1',
      'test-only-key',
    ]);
    expect(editFields[2].obscureText, isTrue);
    await tester.enterText(fields.at(0), '未保存的名称');
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(find.text('测试服务商'), findsOneWidget);
    expect(find.text('未保存的名称'), findsNothing);
    await tester.tap(find.text('测试服务商'));
    await tester.pumpAndSettle();
    await tester.enterText(fields.at(0), '已更新的服务商');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.text('已更新的服务商'), findsOneWidget);
    expect(find.text('测试服务商'), findsNothing);

    Future<void> requestDelete() async {
      await tester.tap(more);
      await tester.pumpAndSettle();
      await tester.tap(find.widgetWithText(MenuItemButton, '删除'));
      await tester.pumpAndSettle();
      expect(find.text('删除服务商？'), findsOneWidget);
    }

    await requestDelete();
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(find.text('已更新的服务商'), findsOneWidget);

    await requestDelete();
    await tester.tap(find.widgetWithText(FilledButton, '删除'));
    await tester.pumpAndSettle();
    expect(find.text('暂无服务商'), findsOneWidget);
    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    await tester.tap(find.text('AI 设置'));
    await tester.pumpAndSettle();
    expect(find.text('暂无服务商'), findsOneWidget);
  });

  testWidgets('标题栏在 Surface 和 Surface Container 之间平滑过渡', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(393, 420);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      SynapApp(
        initialThemeMode: ThemeMode.light,
        saveThemeMode: (_) async {},
        systemThemeColors: const {
          'surfaceLight': 0xFFF6FAF9,
          'surfaceContainerLight': 0xFFE7EFEF,
        },
      ),
    );
    await tester.pumpAndSettle();

    Color appBarColor() => tester
        .widget<PhysicalModel>(
          find
              .descendant(
                of: find.byType(AppBar),
                matching: find.byType(PhysicalModel),
              )
              .first,
        )
        .color;

    const surface = Color(0xFFF6FAF9);
    const surfaceContainer = Color(0xFFE7EFEF);
    expect(appBarColor(), surface);
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationBar),
        matching: find.text('设置'),
      ),
    );
    await tester.pumpAndSettle();
    expect(appBarColor(), surface);
    await tester.tap(find.text('主题设置'));
    await tester.pumpAndSettle();
    expect(appBarColor(), surface);

    await tester.drag(find.byType(ListView), const Offset(0, -160));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    expect(appBarColor(), isNot(anyOf(surface, surfaceContainer)));
    await tester.pumpAndSettle();
    expect(appBarColor(), surfaceContainer);
    await tester.drag(find.byType(ListView), const Offset(0, 360));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    expect(appBarColor(), isNot(anyOf(surface, surfaceContainer)));
    await tester.pumpAndSettle();
    expect(appBarColor(), surface);
  });

  testWidgets('颜色菜单独立更新色板并保存选择', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 900);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final saved = <ThemePalette>[];
    await tester.pumpWidget(
      SynapApp(
        initialThemeMode: ThemeMode.light,
        saveThemeMode: (_) async {},
        savePalette: (palette) async => saved.add(palette),
        systemThemeColors: const {'primaryLight': 0xFF326667},
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('设置'),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('主题设置'));
    await tester.pumpAndSettle();

    ColorScheme colors() =>
        Theme.of(tester.element(find.text('颜色'))).colorScheme;

    Rect menuBounds() => tester.getRect(
      find.ancestor(
        of: find.byType(MenuItemButton).first,
        matching: find.byWidgetPredicate(
          (widget) =>
              widget is Material &&
              widget.shape ==
                  const RoundedRectangleBorder(
                    borderRadius: BorderRadius.all(Radius.circular(12)),
                  ),
        ),
      ),
    );

    Rect anchorBounds(String menu) => tester.getRect(
      find.descendant(
        of: find.widgetWithText(ListTile, menu),
        matching: find.byType(MenuAnchor),
      ),
    );

    Future<void> choose(String menu, String option) async {
      final anchor = find.text(menu);
      final expandButton = find.byTooltip('展开$menu');
      await tester.ensureVisible(anchor);
      await tester.pumpAndSettle();
      final buttonBounds = anchorBounds(menu);
      await tester.tap(expandButton);
      await tester.pumpAndSettle();
      final optionItem = find.widgetWithText(MenuItemButton, option);
      expect(find.byTooltip('收起$menu'), findsOneWidget);
      final popupBounds = menuBounds();
      expect(popupBounds.right, closeTo(buttonBounds.right, 0.1));
      expect(popupBounds.top, closeTo(buttonBounds.bottom, 0.1));
      await tester.tap(optionItem);
      await tester.pumpAndSettle();
      expect(expandButton, findsOneWidget);
    }

    expect(colors().primary, const Color(0xFF326667));
    expect(find.text('色彩标准'), findsNothing);
    final radioBounds = tester.getRect(find.byType(Radio<ThemeMode>).first);
    expect(anchorBounds('强调色').center.dx, closeTo(radioBounds.center.dx, 0.1));
    expect(anchorBounds('色彩风格').center.dx, closeTo(radioBounds.center.dx, 0.1));
    await choose('强调色', '粉红');
    expect(saved.last, (
      accent: AccentColor.pink,
      style: PaletteStyle.tonalSpot,
    ));
    final pinkPalette = colors();
    expect(pinkPalette.primary, isNot(const Color(0xFF326667)));

    await choose('色彩风格', '中性（Neutral）');
    expect(saved.last, (accent: AccentColor.pink, style: PaletteStyle.neutral));
    expect(colors(), isNot(pinkPalette));

    await choose('强调色', '跟随系统');
    await choose('色彩风格', '柔和（Tonal Spot）');
    expect(saved.last, defaultThemePalette);
    expect(colors().primary, const Color(0xFF326667));

    tester.view.physicalSize = const Size(393, 640);
    await tester.pumpAndSettle();
    await tester.tap(find.text('强调色'));
    await tester.pumpAndSettle();
    final bounds = menuBounds();
    final collapse = anchorBounds('强调色');
    expect(bounds.left, greaterThanOrEqualTo(0));
    expect(bounds.right, closeTo(collapse.right, 0.1));
    expect(bounds.top, closeTo(collapse.bottom, 0.1));
    expect(bounds.bottom, lessThanOrEqualTo(640.1));
  });

  testWidgets('导航在窗口变宽后切换到侧栏并保留当前页面', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(393, 852);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      SynapApp(initialThemeMode: ThemeMode.light, saveThemeMode: (_) async {}),
    );
    await tester.pumpAndSettle();

    final bottomBar = find.byType(NavigationBar);
    final rail = find.byType(NavigationRail);
    expect(bottomBar, findsOneWidget);
    expect(tester.getSize(bottomBar).height, 80);
    expect(rail, findsNothing);
    expect(
      find.descendant(of: find.byType(AppBar), matching: find.text('Synap')),
      findsOneWidget,
    );
    expect(find.text('看板还是空的'), findsOneWidget);

    await tester.tap(find.descendant(of: bottomBar, matching: find.text('设置')));
    await tester.pumpAndSettle();
    expect(find.text('主题模式'), findsNothing);
    await tester.tap(find.text('主题设置'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    final route = ModalRoute.of(tester.element(find.text('主题模式')))!;
    expect(route.animation?.status, AnimationStatus.forward);
    await tester.pumpAndSettle();
    expect(find.text('主题模式'), findsOneWidget);
    expect(bottomBar, findsNothing);

    await tester.tap(find.byType(BackButton));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    expect(route.animation?.status, AnimationStatus.reverse);
    await tester.pumpAndSettle();
    expect(bottomBar, findsOneWidget);
    expect(find.text('主题设置'), findsOneWidget);

    tester.view.physicalSize = const Size(600, 900);
    await tester.pumpAndSettle();
    expect(bottomBar, findsNothing);
    expect(tester.widget<NavigationRail>(rail).extended, isFalse);
    expect(tester.getSize(rail).width, 80);
    expect(tester.widget<NavigationRail>(rail).selectedIndex, 1);

    tester.view.physicalSize = const Size(1024, 768);
    await tester.pumpAndSettle();
    expect(tester.widget<NavigationRail>(rail).extended, isFalse);
    expect(find.text('主题设置'), findsOneWidget);
    final railBounds = tester.getRect(rail);
    final appBarBounds = tester.getRect(find.byType(AppBar));
    expect(railBounds.topLeft, Offset.zero);
    expect(railBounds.bottom, 768);
    expect(railBounds.width, 80);
    expect(appBarBounds.left, greaterThanOrEqualTo(railBounds.right));
    expect(appBarBounds.top, railBounds.top);

    expect(tester.widget<NavigationRail>(rail).leading, isNull);
    expect(find.byTooltip('展开侧栏'), findsNothing);
    expect(find.byTooltip('折叠侧栏'), findsNothing);
    expect(
      tester.widget<NavigationRail>(rail).labelType,
      NavigationRailLabelType.all,
    );
    expect(tester.widget<NavigationRail>(rail).selectedIndex, 1);
    expect(find.text('主题设置'), findsOneWidget);

    await tester.tap(find.descendant(of: rail, matching: find.text('看板')));
    await tester.pumpAndSettle();
    expect(find.text('看板还是空的'), findsOneWidget);

    tester.view.physicalSize = const Size(393, 852);
    await tester.pumpAndSettle();
    expect(bottomBar, findsOneWidget);

    tester.view.physicalSize = const Size(1024, 768);
    await tester.pumpAndSettle();
    expect(tester.getSize(rail).width, 80);
    expect(
      tester.widget<NavigationRail>(rail).labelType,
      NavigationRailLabelType.all,
    );
  });

  testWidgets('选择深色主题后立即应用并请求保存', (tester) async {
    final requestedThemes = <ThemeMode>[];
    await tester.pumpWidget(
      SynapApp(
        initialThemeMode: ThemeMode.light,
        saveThemeMode: (mode) async => requestedThemes.add(mode),
        systemThemeColors: const {
          'backgroundDark': 0xFF0F1414,
          'surfaceDark': 0xFF0A0F0F,
          'surfaceVariantDark': 0xFF1D2827,
          'primaryDark': 0xFF9BD0D0,
        },
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('设置'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byType(RadioListTile<ThemeMode>), findsNothing);
    await tester.tap(find.text('主题设置'));
    await tester.pumpAndSettle();
    expect(find.byType(NavigationRail), findsNothing);
    expect(
      tester.getSize(find.byType(Scaffold)),
      tester.view.physicalSize / tester.view.devicePixelRatio,
    );
    expect(
      find.descendant(of: find.byType(AppBar), matching: find.text('主题设置')),
      findsOneWidget,
    );

    Finder modeRow(String label) =>
        find.widgetWithText(RadioListTile<ThemeMode>, label);

    Material modeSurface(String label) => tester.widget<Material>(
      find.ancestor(
        of: modeRow(label),
        matching: find.byWidgetPredicate(
          (widget) =>
              widget is Material && widget.clipBehavior == Clip.antiAlias,
        ),
      ),
    );

    expect(
      modeSurface('跟随系统').shape,
      const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(
          top: Radius.circular(16),
          bottom: Radius.circular(4),
        ),
      ),
    );
    expect(
      tester.getTopLeft(modeRow('浅色')).dy -
          tester.getBottomLeft(modeRow('跟随系统')).dy,
      2,
    );
    await tester.tap(find.text('深色'));
    await tester.pumpAndSettle();

    expect(requestedThemes, [ThemeMode.dark]);
    final theme = Theme.of(tester.element(find.text('主题模式')));
    expect(theme.brightness, Brightness.dark);
    expect(theme.colorScheme.surface, const Color(0xFF0A0F0F));
    expect(theme.scaffoldBackgroundColor, const Color(0xFF0F1414));
    expect(theme.navigationRailTheme.backgroundColor, const Color(0xFF1D2827));
    expect(modeSurface('浅色').color, const Color(0xFF1D2827));
    expect(
      tester.widget<Text>(find.text('主题模式')).style?.color,
      const Color(0xFF9BD0D0),
    );
    expect(
      tester.widget<RadioListTile<ThemeMode>>(modeRow('深色')).activeColor,
      isNull,
    );
    expect(modeSurface('深色').color, theme.colorScheme.secondaryContainer);
    expect(
      modeSurface('深色').shape,
      const RoundedRectangleBorder(
        borderRadius: BorderRadius.all(Radius.circular(16)),
      ),
    );

    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    expect(find.byType(NavigationRail), findsOneWidget);
    expect(find.text('主题设置'), findsOneWidget);
    expect(find.byType(RadioListTile<ThemeMode>), findsNothing);

    await tester.tap(find.text('主题设置'));
    await tester.pumpAndSettle();
    expect(
      tester.widget<RadioListTile<ThemeMode>>(modeRow('深色')).selected,
      isTrue,
    );

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('主题设置'), findsOneWidget);
    expect(find.byType(RadioListTile<ThemeMode>), findsNothing);
  });
}
