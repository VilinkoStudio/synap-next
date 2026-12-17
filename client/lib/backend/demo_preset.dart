import 'synap_backend.dart';

/// 演示工作区预设包（007 §七「预设」）。
///
/// 替代已删除的离线演示模式：演示不再是内存里的第二套 App，
/// 而是往当前真实库写入的一组普通实体。写入后，时间线、情景目录、
/// 待处理等投影与检查面全部走真实链路（`RangeStore` + 宿主默认卡框）。
///
/// 内容只用随包内置的 Schema（`std/context`、`synap.workspace/note`、
/// `synap.terminal/entry`），不虚构任何投影或领域模型：
/// 演示里看得到的，就是用户自己也能建的。
class DemoPreset {
  DemoPreset._();

  static const String contextTitle = '日本旅行 · 关东与京都';
  static const String contextTitle2 = 'Synap v1 客户端架构';

  /// 幂等：已存在同名演示情景则跳过写入，返回演示情景 id。
  static Future<List<String>> seed(SynapBackend backend) async {
    final existing = await _findDemoContext(backend);
    if (existing != null) return [existing];

    final created = <String>[];
    final japan = await backend.createEntity('std/context@1', {
      'title': contextTitle,
      'body':
          '把重心留给清晨的寺社、街角独立咖啡馆与书店。'
          '订票、待办、一路花销与日记按真实发生顺序留在成员流里。',
      'tags': ['日常'],
    });
    created.add(japan);
    final synap = await backend.createEntity('std/context@1', {
      'title': contextTitle2,
      'body':
          '一套共享场景排版 + 贴合各平台设计规范的外壳：'
          '所有内部场景页零平台分支，自然融入各系统原生体验。',
    });
    created.add(synap);

    Future<String> note(String title, String text, String contextId) async {
      final id = await backend.createEntity('synap.workspace/note@1', {
        'title': title,
        'text': text,
      });
      await backend.callEntity(contextId, 'std/Context@1', 'add_member', {
        'member': {r'$ref': id},
      });
      created.add(id);
      return id;
    }

    await note(
      '浅草与藏前的清晨',
      '六点半出门时街道还带着夜里的凉气。仲见世通的卷帘门都没开，'
          '只听见乌鸦叫和远处电车过桥的闷响。绕到藏前河边买了杯浅烘手冲，'
          '决定把下午原定的商业街砍掉，多留两小时给旧书店。',
      japan,
    );
    await note(
      '轻装出行装备复盘',
      '这次只带了一个 28L 背包。两件速干内搭加一件防风外衣完全够用，'
          '省下来的体积正好塞回两本装帧极好的日文原版设计书。',
      japan,
    );
    await note(
      '关于「外壳贴合平台规范，内页共享一份」的边界',
      '不要把三方重型 NavigationView 混进业务场景层。'
          '把平台差异收敛在 ThemeExtension Token + 薄门面控件里，'
          '所有场景页和插件卡框就能完全跨端共享。',
      synap,
    );
    await note(
      '《平面设计中的网格系统》摘录',
      '留白不是浪费空间，而是建立信息层级最安静的工具。'
          '当每张卡片都用一致的槽位预算与基线对齐时，页面自然井然有序。',
      synap,
    );

    // 一条可勾选待办：创建时刻即今日时间线，未完成状态进入待办投影。
    try {
      await _ensureTodoSchema(backend);
      final todo = await backend.createEntity('synap.demo/todo@1', {
        'title': '确认镰仓一日游的车票',
        'text': '把江之电一日券和伴手礼预算 600 元一起确认。',
      });
      created.add(todo);
    } catch (_) {
      // 旧节点没有安装演示 schema 时，跳过这条可选待办。
    }

    // 一条场景终端示例：本地配好模型服务后由 AI 队列消化，
    // 未配置时静静躺在时间线里，不挡任何交互。
    await backend.createEntity('synap.terminal/entry@2', {
      'snapshot': '把镰仓江之电一日游和伴手礼预算 600 元加进这次行程',
      'body': '把镰仓江之电一日游和伴手礼预算 600 元加进这次行程',
      'scene': japan,
    });

    return created;
  }

  static const String _todoPlugin = '''
plugin "synap.demo" { api = 1 }

schema "synap.demo/todo" {
  compose = { title = "std/Title@1", text = "std/Text@1", check = "std/Check@1", time = "std/Time@1?", tags = "std/Tags@1?" },
  args = { title = "text", text = "text?", at = "time?", tags = "[string]?" },
  construct = function(args)
    return { title = args.title, body = args.text or "", done = false, at = args.at, tags = args.tags or {} }
  end,
  doc = "演示待办：可勾选、带时间点，进入时间线与待办投影。",
}
''';

  /// 演示待办需要 `Checkable + Temporal`，内置 schema 不提供组合；
  /// 有插件安装能力的后端才补装一个最小演示 schema。
  static Future<void> _ensureTodoSchema(SynapBackend backend) async {
    if (backend is! PluginManagement) return;
    final plugin = backend as PluginManagement;
    final catalog = await backend.catalog();
    final schemas = catalog['schemas'] as List? ?? const [];
    if (schemas.any(
      (schema) => schema is Map && schema['id'] == 'synap.demo/todo@1',
    )) {
      return;
    }
    final draft = (await plugin.captureDraft('open'))['id'] as String;
    try {
      final review = await plugin.stagePlugin(draft, _todoPlugin);
      final root = review['root'];
      if (root is! String || root.isEmpty) {
        throw StateError('演示待办 schema 缺少可发布的根');
      }
      final result = await plugin.applyReviewedDraft(draft, root);
      if (result['applied'] != true) {
        throw StateError('演示待办 schema 未能应用');
      }
    } catch (_) {
      try {
        await plugin.captureDraft('discard', draft);
      } catch (_) {}
      rethrow;
    }
  }

  static Future<String?> _findDemoContext(SynapBackend backend) async {
    final frame = await backend.read({
      'contexts': {
        'projection': 'synap.workspace/contexts',
        'window': {'kind': 'page', 'limit': 100},
      },
    });
    final rows = frame['results']?['contexts']?['rows'];
    if (rows is! List) return null;
    for (final row in rows) {
      final value = row is Map ? row['value'] : null;
      if (value is! Map) continue;
      if (value['title'] != contextTitle) continue;
      final ref = value['id'];
      if (ref is Map && ref[r'$ref'] is String) {
        return ref[r'$ref'] as String;
      }
      if (ref is String) return ref;
    }
    return null;
  }
}
