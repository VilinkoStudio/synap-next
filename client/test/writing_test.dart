import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/writing_host.dart';
import 'package:synap_client/writing/writing.dart';
import 'package:synap_client/writing/writing_store.dart';

import 'support/writing_host.dart';

const _soon = Duration(seconds: 1);

void main() {
  late WritingVault vault;
  late WritingShelf shelf;
  final window = Object();

  Future<void> open(WidgetTester tester) async {
    vault = WritingVault();
    shelf = WritingShelf();
    await shelf.connect(vault);
  }

  testWidgets('一直在写也会定时落盘，停下来就存好，正式保存只留最后一版', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today');
    for (var i = 0; i < 50; i++) {
      writing.text.text += '字';
      await tester.pump(const Duration(milliseconds: 100));
    }
    // 五秒里每 0.1 秒一个字：不逐字写，也不会一直拖着不存。
    expect(vault.ops('put').length, inInclusiveRange(1, 3));
    await tester.pump(_soon);
    expect(writing.state, WritingState.kept);
    expect(writing.status, '草稿已保存');
    expect(vault.created, isEmpty);

    final receipt = await writing.submit();
    expect(receipt!.entity, 'record-1');
    expect(writing.state, WritingState.published);
    expect(vault.created, hasLength(1));
    expect(vault.bodies['record-1'], '字' * 50);
    expect(vault.drafts, isEmpty);
  });

  testWidgets('连按两次只存一次，拿到同一个结果', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '一句话';
    final both = await Future.wait([writing.submit(), writing.submit()]);
    expect(both[0]!.entity, both[1]!.entity);
    expect(vault.created, hasLength(1));
  });

  testWidgets('只提交按下那一刻的字，之后写的接着改同一条', (tester) async {
    await open(tester);
    final held = vault.held['publish'] = Completer();
    final writing = shelf.at(window, 'today')..text.text = '今天去了海边';
    final saving = writing.submit();
    await tester.pump();
    expect(writing.state, WritingState.publishing);
    writing.text.text = '今天去了海边，风很大';
    await tester.pump(_soon);
    vault.held.clear();
    held.complete();
    final first = await saving;
    expect(vault.bodies[first!.entity], '今天去了海边');
    expect(writing.text.text, '今天去了海边，风很大', reason: '晚到的回复不能清掉新写的字');
    expect(writing.isEdit, isTrue);
    await tester.pump(_soon);
    expect(writing.state, WritingState.kept);
    final second = await writing.submit();
    expect(second!.entity, first.entity);
    expect(vault.created, hasLength(1));
    expect(vault.bodies, {first.entity: '今天去了海边，风很大'});
  });

  testWidgets('等待发布时即使全文重写，也继续编辑同一条；退出前保存后续输入', (tester) async {
    await open(tester);
    final held = vault.held['publish'] = Completer();
    final writing = shelf.at(window, 'today')..text.text = '今天去了海边';
    final saving = writing.submit();
    await tester.pump();
    writing.text.text = '买牛奶';
    final flushed = shelf.flush();
    vault.held.clear();
    held.complete();
    final first = await saving;
    expect(await flushed, isTrue);
    expect(vault.drafts.values.single['body'], '买牛奶');
    final second = await writing.submit();
    expect(second!.entity, first!.entity);
    expect(vault.bodies, {first.entity: '买牛奶'});
  });

  testWidgets('写成了却没收到回复，再按一次还是那一条', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '一句话';
    vault.lost.add('publish');
    expect(await writing.submit(), isNull);
    expect(writing.trouble, contains('连接断开'));
    expect(writing.text.text, '一句话');
    final receipt = await writing.submit();
    expect(receipt!.entity, 'record-1');
    expect(vault.created, hasLength(1));
  });

  testWidgets('写成了却没收到回复，接着写的字改同一条', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '今天去了海边';
    vault.lost.add('publish');
    await writing.submit();
    writing.text.text = '今天去了海边，风很大';
    await tester.pump(_soon);
    final receipt = await writing.submit();
    expect(receipt!.entity, 'record-1');
    expect(vault.created, hasLength(1));
    expect(vault.bodies['record-1'], '今天去了海边，风很大');
  });

  testWidgets('自动保存没收到回复，接着存不会分成两份', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '第一句';
    vault.lost.add('put');
    await tester.pump(_soon);
    expect(writing.state, WritingState.failed);
    writing.text.text = '第一句。第二句';
    await tester.pump(const Duration(seconds: 5));
    expect(writing.state, WritingState.kept);
    expect(vault.drafts.values.single['body'], '第一句。第二句');
  });

  testWidgets('重开以后回到原处接着写，光标在末尾，也不会串到别处', (tester) async {
    await open(tester);
    shelf.at(window, 'today').text.text = '写了一半';
    shelf.at(window, 'trip').text.text = '行程';
    await tester.pump(_soon);

    final next = WritingShelf();
    await next.connect(vault.reopen());
    final again = Object();
    expect(next.at(again, 'home').text.text, '');
    final back = next.at(again, 'today');
    expect(back.text.text, '写了一半');
    expect(back.state, WritingState.kept);
    expect(back.text.canUndo, isFalse);
    expect(next.unfinished, hasLength(2));
    await back.submit();
    expect(vault.drafts.values.single['body'], '行程');

    final other = WritingShelf();
    await other.connect(WritingVault());
    expect(other.at(again, 'trip').text.text, '');
  });

  testWidgets('存完一条以后原处是空的，不把更早没写完的塞进来', (tester) async {
    await open(tester);
    shelf.at(Object(), 'today').text.text = '更早的';
    await tester.pump(_soon);
    final next = WritingShelf();
    await next.connect(vault.reopen());
    final early = next.at(window, 'today');
    expect(early.text.text, '更早的');
    final other = next.at(Object(), 'today')..text.text = '另一个窗口';
    expect(early.text.text, '更早的');
    await other.submit();
    await early.submit();
    expect(next.at(window, 'today').text.text, '');
  });

  testWidgets('放弃以后，路上的自动保存救不活它', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '不要了';
    final held = vault.held['put'] = Completer();
    await tester.pump(_soon);
    final discarding = writing.discard();
    vault.held.clear();
    held.complete();
    await discarding;
    await tester.pump(const Duration(seconds: 5));
    expect(vault.drafts, isEmpty);
    expect(shelf.unfinished, isEmpty);
    expect(vault.created, isEmpty);
  });

  testWidgets('没放弃成就不说放弃了', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '不要了';
    await tester.pump(_soon);
    vault.failure = StateError('断开');
    await expectLater(writing.discard(), throwsStateError);
    expect(writing.text.text, '不要了');
    expect(shelf.unfinished, [writing]);
    vault.failure = null;
    await tester.pump(_soon);
    expect(writing.state, WritingState.kept);
    expect(vault.drafts.values.single['body'], '不要了');
  });

  testWidgets('删空了草稿也跟着没有，再写是新的一份', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '写错了';
    await tester.pump(_soon);
    writing.text.text = '';
    await tester.pump(_soon);
    expect(vault.drafts, isEmpty);
    expect(writing.state, WritingState.blank);
    writing.text.text = '重来';
    await tester.pump(_soon);
    expect(vault.drafts.values.single['body'], '重来');
  });

  testWidgets('删除已生效但回复丢失，重新输入同一句仍会真正落盘', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '再想想';
    await tester.pump(_soon);
    vault.lost.add('discard');
    writing.text.clear();
    await tester.pump(_soon);
    expect(vault.drafts, isEmpty);
    writing.text.text = '再想想';
    await tester.pump(const Duration(seconds: 4));
    expect(writing.state, WritingState.kept);
    expect(vault.drafts.values.single['body'], '再想想');
  });

  testWidgets('放弃时继续输入的字不会跟着旧稿消失', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '上一句';
    await tester.pump(_soon);
    final held = vault.held['discard'] = Completer();
    final discarding = writing.discard();
    await tester.pump();
    writing.text.text = '下一句';
    held.complete();
    await discarding;
    await tester.pump(_soon);
    expect(vault.drafts.values.single['body'], '下一句');
    expect(writing.state, WritingState.kept);
  });

  testWidgets('断开时写的字，重新连上接着存', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '在线';
    await tester.pump(_soon);
    await shelf.disconnect();
    writing.text.text = '在线，离线';
    await tester.pump(const Duration(seconds: 5));
    expect(writing.state, WritingState.failed);
    expect(await writing.submit(), isNull);
    expect(writing.text.text, '在线，离线');
    final next = vault.reopen();
    await shelf.connect(next);
    await tester.pump(_soon);
    expect(writing.state, WritingState.kept);
    expect(next.drafts.values.single['body'], '在线，离线');
    expect(shelf.at(window, 'today'), same(writing));
  });

  testWidgets('同一份草稿在另一个窗口接着写过，两边的字都留着', (tester) async {
    await open(tester);
    final here = shelf.at(window, 'today')..text.text = '开头';
    await tester.pump(_soon);
    final next = WritingShelf();
    await next.connect(vault);
    final there = next.at(Object(), 'today')..text.text = '开头，那边';
    await tester.pump(_soon);
    here.text.text = '开头，这边';
    await tester.pump(_soon);
    expect(vault.drafts.values.map((draft) => draft['body']), {
      '开头，那边',
      '开头，这边',
    });
    expect(there.state, WritingState.kept);
    expect(here.state, WritingState.kept);
  });

  testWidgets('别处已经发布的回执不能收走本窗口的新输入', (tester) async {
    await open(tester);
    final here = shelf.at(window, 'today')..text.text = '初稿';
    await tester.pump(_soon);
    final other = WritingShelf();
    await other.connect(vault);
    final there = other.at(Object(), 'today');
    await here.submit();
    there.text.text = '另一个窗口的新文字';
    await tester.pump(_soon);
    expect(there.state, WritingState.kept);
    expect(vault.drafts.values.single['body'], '另一个窗口的新文字');
    expect(vault.bodies.values, ['初稿']);
    await there.submit();
    expect(vault.bodies.values, ['初稿', '另一个窗口的新文字']);
  });

  testWidgets('清空失败保留原版本，重试成功后旧稿不再恢复', (tester) async {
    await open(tester);
    final writing = shelf.at(window, 'today')..text.text = '这句删掉';
    await tester.pump(_soon);
    vault.failure = StateError('离线');
    writing.text.clear();
    await tester.pump(_soon);
    expect(writing.state, WritingState.failed);
    expect(await shelf.flush(), isFalse);
    vault.failure = null;
    await tester.pump(const Duration(seconds: 6));
    expect(vault.drafts, isEmpty);
    expect(writing.state, WritingState.blank);
  });

  testWidgets('旧窗口清空时不删除另一个窗口更新后的工作稿', (tester) async {
    await open(tester);
    final here = shelf.at(window, 'today')..text.text = '初稿';
    await tester.pump(_soon);
    final other = WritingShelf();
    await other.connect(vault);
    other.at(Object(), 'today').text.text = '新稿';
    await tester.pump(_soon);
    here.text.clear();
    await tester.pump(_soon);
    expect(vault.drafts.values.single['body'], '新稿');
    expect(here.state, WritingState.blank);
  });

  group('改已有的正文', () {
    Future<Writing> edit(WidgetTester tester) async {
      await open(tester);
      vault.bodies['old'] = '原文';
      return shelf.edit('old', vault.headOf('old'), '原文');
    }

    testWidgets('没改就不写库，改回原样草稿也收掉', (tester) async {
      final writing = await edit(tester);
      expect(writing.state, WritingState.blank);
      writing.text.text = '原文改';
      await tester.pump(_soon);
      expect(vault.drafts, hasLength(1));
      writing.text.text = '原文';
      await tester.pump(_soon);
      expect(vault.drafts, isEmpty);
      expect((await writing.submit())!.entity, 'old');
      expect(vault.ops('publish'), isEmpty);
    });

    testWidgets('离开再回来接着改同一份', (tester) async {
      final writing = await edit(tester);
      writing.text.text = '原文改';
      expect(shelf.edit('old', 'head:原文', '原文'), same(writing));
      expect(shelf.editing('old'), same(writing));
      expect(shelf.editing('other'), isNull);
      await writing.discard();
    });

    testWidgets('原文在别处改了就不覆盖，看过以后可以选', (tester) async {
      final writing = await edit(tester);
      writing.text.text = '我写的';
      vault.bodies['old'] = '同步来的';
      expect(await writing.submit(), isNull);
      expect(writing.refusal!.reason, WritingReason.changed);
      expect(writing.text.text, '我写的');
      expect(vault.bodies['old'], '同步来的');
      expect(vault.drafts.values.single['body'], '我写的');
      final reviewed = (await writing.currentBody())!;
      expect(reviewed.body, '同步来的');
      vault.bodies['old'] = '对照期间又改了';
      expect(await writing.overwrite(reviewed.head), isNull);
      expect(vault.bodies['old'], '对照期间又改了');
      expect(writing.text.text, '我写的');
      await writing.overwrite((await writing.currentBody())!.head);
      expect(vault.bodies['old'], '我写的');
      expect(vault.created, isEmpty);
    });

    testWidgets('原来那条删了，可以另存成新的一条', (tester) async {
      final writing = await edit(tester);
      writing.text.text = '我写的';
      vault.bodies.remove('old');
      expect(await writing.submit(), isNull);
      expect(writing.refusal!.reason, WritingReason.deleted);
      final receipt = await writing.saveAsNew();
      expect(vault.bodies, {receipt!.entity: '我写的'});
    });
  });

  testWidgets('旧节点存不了草稿就直说，不冒充落盘', (tester) async {
    final old = WritingVault()..failure = UnsupportedError('没有这条路由');
    final shelf = WritingShelf();
    await shelf.connect(old, home: WritingHome.node);
    expect(shelf.home, WritingHome.unsupported);
    final writing = shelf.at(window, 'today')..text.text = '一句';
    await tester.pump(const Duration(seconds: 5));
    expect(writing.status, contains('请升级节点'));
    expect(await writing.submit(), isNull);
    expect(writing.trouble, contains('请升级节点'));
    expect(writing.text.text, '一句');
    expect(await shelf.flush(), isFalse);
    expect(old.commands.map((command) => command['op']), ['list']);
  });

  test('拒绝的原因从两种传输的同一个信封里认出来', () {
    final refused = WritingRefused.parse(
      '{"error":{"code":"writing_conflict","message":"changed",'
      '"details":{"reason":"changed","head":"abc"}}}',
    );
    expect(refused!.reason, WritingReason.changed);
    expect(refused.head, 'abc');
    final settled = WritingRefused.parse(
      '{"error":{"code":"writing_conflict","message":"x","details":'
      '{"reason":"settled","receipt":{"entity":"e","head":"h"}}}}',
    );
    expect(settled!.receipt!.entity, 'e');
    expect(WritingRefused.parse('{"error":{"code":"invalid"}}'), isNull);
    expect(WritingRefused.parse('不是 JSON'), isNull);
  });
}
