import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/shell/scrolled_title.dart';

Widget _host(Widget child) => MaterialApp(
  home: Scaffold(body: SizedBox(width: 400, height: 400, child: child)),
);

void main() {
  testWidgets('标题仍有一部分在视口里时不算滚出去', (tester) async {
    final past = ValueNotifier(false);
    addTearDown(past.dispose);
    final scroll = ScrollController();
    addTearDown(scroll.dispose);
    await tester.pumpWidget(
      _host(
        ScrolledPastTitle(
          past: past,
          child: SingleChildScrollView(
            controller: scroll,
            child: Column(
              children: [
                ScrolledTitleAnchor(
                  child: SizedBox(
                    height: 100,
                    child: Align(
                      alignment: Alignment.topLeft,
                      child: Text('页内标题'),
                    ),
                  ),
                ),
                const SizedBox(height: 800),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    expect(past.value, isFalse);

    // 原来 52 像素的阈值会让标题在仍然可见时就提前出现在顶栏。
    scroll.jumpTo(60);
    await tester.pump();
    await tester.pump();
    expect(past.value, isFalse);

    scroll.jumpTo(101);
    await tester.pump();
    await tester.pump();
    expect(past.value, isTrue);

    scroll.jumpTo(0);
    await tester.pump();
    await tester.pump();
    expect(past.value, isFalse);
  });

  testWidgets('固定页头和滚动内容分开时，滚动内容不让顶栏重复标题', (tester) async {
    final past = ValueNotifier(false);
    addTearDown(past.dispose);
    final scroll = ScrollController();
    addTearDown(scroll.dispose);
    await tester.pumpWidget(
      _host(
        ScrolledPastTitle(
          past: past,
          child: Column(
            children: [
              const ScrolledTitleAnchor(
                child: SizedBox(height: 80, child: Text('固定标题')),
              ),
              Expanded(
                child: ListView.builder(
                  controller: scroll,
                  itemCount: 80,
                  itemBuilder: (_, i) =>
                      SizedBox(height: 50, child: Text('行$i')),
                ),
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pump();
    scroll.jumpTo(300);
    await tester.pump();
    await tester.pump();
    expect(past.value, isFalse);
  });

  testWidgets('页头随列表滚出并被回收后，顶栏补上标题', (tester) async {
    final past = ValueNotifier(false);
    addTearDown(past.dispose);
    final scroll = ScrollController();
    addTearDown(scroll.dispose);
    await tester.pumpWidget(
      _host(
        ScrolledPastTitle(
          past: past,
          child: ListView.builder(
            controller: scroll,
            itemCount: 100,
            itemBuilder: (_, i) => i == 0
                ? const ScrolledTitleAnchor(
                    child: SizedBox(height: 60, child: Text('页头')),
                  )
                : SizedBox(height: 50, child: Text('行$i')),
          ),
        ),
      ),
    );
    await tester.pump();
    expect(past.value, isFalse);
    scroll.jumpTo(3000);
    await tester.pump();
    await tester.pump();
    expect(past.value, isTrue);
  });

  testWidgets('页面没有标出标题时顶栏标题可见', (tester) async {
    final past = ValueNotifier(false);
    addTearDown(past.dispose);
    await tester.pumpWidget(
      _host(ScrolledPastTitle(past: past, child: const SizedBox())),
    );
    await tester.pump();
    await tester.pump();
    expect(past.value, isTrue);
  });

  testWidgets('隐藏的顶栏标题不再进入语义树', (tester) async {
    final past = ValueNotifier(false);
    addTearDown(past.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          appBar: AppBar(
            title: TitleWhenScrolled(past: past, child: const Text('顶栏标题')),
          ),
          body: const SizedBox(),
        ),
      ),
    );
    await tester.pump();
    ExcludeSemantics excluded() => tester.widget(
      find.descendant(
        of: find.byType(TitleWhenScrolled),
        matching: find.byType(ExcludeSemantics),
      ),
    );
    AnimatedOpacity faded() => tester.widget(
      find.descendant(
        of: find.byType(TitleWhenScrolled),
        matching: find.byType(AnimatedOpacity),
      ),
    );
    expect(excluded().excluding, isTrue);
    expect(faded().opacity, 0);

    past.value = true;
    await tester.pumpAndSettle();
    expect(excluded().excluding, isFalse);
    expect(faded().opacity, 1);
  });
}
