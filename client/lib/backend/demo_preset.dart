import 'synap_backend.dart';
import 'workspace_controller.dart';
import 'workspace_pages.dart';

/// 演示是普通的页面、情景和记录，一起发布，不向用户的 AI 队列注入任务。
class DemoPreset {
  DemoPreset._();

  static const String contextTitle = '日本旅行 · 关东与京都';
  static const String contextTitle2 = 'Synap v1 客户端架构';

  static Future<void> seed(SynapBackend backend) async {
    if (backend is! DraftWrites) throw StateError('当前连接不支持创建演示情景');
    final frame = await backend.read({
      'existing': {
        'projection': workspaceContexts,
        'prefix': [contextTitle],
        'window': {'kind': 'page', 'limit': 1},
      },
    });
    if ((frame['results']['existing']['rows'] as List).isNotEmpty) return;

    await backend.publishTogether((draft) async {
      Future<String> note(String title, String text) => backend.createEntity(
        'synap.workspace/note@1',
        {'title': title, 'text': text},
        draft: draft,
      );
      final ticket = await note('镰仓一日游', '把江之电一日券和伴手礼预算 600 元一起确认。');
      await backend.createEntity('synap.workspace/todo@1', {
        'title': '确认镰仓一日游的车票',
        'subject': {r'$ref': ticket},
      }, draft: draft);
      await createContextPage(
        backend,
        draft,
        contextTitle,
        '把订票、待办、一路花销与日记留在同一处。',
        10,
        members: [
          ticket,
          await note(
            '浅草与藏前的清晨',
            '六点半出门时街道还带着夜里的凉气。仲见世通的卷帘门都没开，'
                '只听见乌鸦叫和远处电车过桥的闷响。绕到藏前河边买了杯浅烘手冲，'
                '决定把下午原定的商业街砍掉，多留两小时给旧书店。',
          ),
          await note('轻装出行装备复盘', '这次只带了一个 28L 背包。两件速干内搭加一件防风外衣完全够用。'),
        ],
      );
      await createContextPage(
        backend,
        draft,
        contextTitle2,
        '各平台自由设计外壳，工作区统一管理页面与导航，内容共享数据渲染器。',
        20,
        members: [
          await note('外壳贴合平台规范，内页共享一份', '把平台差异留在 Flutter 外壳里，让场景和插件卡片跨端共享。'),
          await note('《平面设计中的网格系统》摘录', '留白不是浪费空间，而是建立信息层级安静的工具。'),
        ],
      );
    });
  }
}
