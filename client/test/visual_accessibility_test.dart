import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/design/synap_tokens.dart';

double _contrast(Color a, Color b) {
  final la = a.computeLuminance();
  final lb = b.computeLuminance();
  return (math.max(la, lb) + 0.05) / (math.min(la, lb) + 0.05);
}

Widget _app(Widget child, {PlatformStyle style = PlatformStyle.apple}) =>
    MaterialApp(
      theme: buildSynapThemeData(style, Brightness.light),
      home: Scaffold(body: Center(child: child)),
    );

void main() {
  test('所有平台明暗主题的次要文字在各类表面上都有足够对比度', () {
    for (final style in PlatformStyle.values) {
      for (final brightness in Brightness.values) {
        final t = tokensFor(style, brightness);
        for (final surface in [t.canvasBg, t.surfaceBg, t.surfaceSubtleBg]) {
          expect(
            _contrast(t.textMuted, surface),
            greaterThanOrEqualTo(4.5),
            reason: '$style $brightness muted on $surface',
          );
          expect(
            _contrast(t.textSecondary, surface),
            greaterThanOrEqualTo(4.5),
            reason: '$style $brightness secondary on $surface',
          );
        }
      }
    }
  });

  testWidgets('键盘 Tab 聚焦隐藏的次要操作时浮出，回车可触发', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    var taps = 0;
    await tester.pumpWidget(
      _app(
        SynapReveal(
          child: SynapIconButton(
            icon: Icons.more_horiz_rounded,
            tooltip: '记录操作',
            onPressed: () => taps++,
          ),
        ),
      ),
    );
    AnimatedOpacity opacity() => tester.widget(
      find.descendant(
        of: find.byType(SynapReveal),
        matching: find.byType(AnimatedOpacity),
      ),
    );
    expect(opacity().opacity, 0);

    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(opacity().opacity, 1);

    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(taps, 1);
  });

  testWidgets('触屏平台不需要悬停也能直接点次要操作', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.android;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    var taps = 0;
    await tester.pumpWidget(
      _app(
        SynapReveal(
          child: SynapIconButton(
            icon: Icons.more_horiz_rounded,
            tooltip: '记录操作',
            onPressed: () => taps++,
          ),
        ),
      ),
    );
    final opacity = tester.widget<AnimatedOpacity>(
      find.descendant(
        of: find.byType(SynapReveal),
        matching: find.byType(AnimatedOpacity),
      ),
    );
    expect(opacity.opacity, 1);
    await tester.tap(find.byTooltip('记录操作'));
    await tester.pump();
    expect(taps, 1);
  });

  testWidgets('可点的标签进入语义树并可用键盘触发', (tester) async {
    final semantics = tester.ensureSemantics();
    addTearDown(semantics.dispose);
    var taps = 0;
    await tester.pumpWidget(
      _app(SynapBadge(label: '展开同类记录', onTap: () => taps++)),
    );
    final data = tester
        .getSemantics(find.text('展开同类记录'))
        .getSemanticsData();
    expect(data.hasFlag(SemanticsFlag.isButton), isTrue);
    expect(data.hasAction(SemanticsAction.tap), isTrue);

    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(taps, 1);
  });
}
