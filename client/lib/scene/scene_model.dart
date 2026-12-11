import 'dart:async';

import 'package:flutter/material.dart';

/// 012 §二.1 四档空间密度：容器与子项之间只传密度，消掉旧的 ViewForm 混杂。
enum Density { chip, row, card, page }

/// 012 §二.2 八槽卡框 + `root` 整卡接管。
enum ViewSlot { root, lead, title, meta, body, media, figures, trail, children }

/// 侧栏两层结构：顶部内置默认投影入口 + 下方平铺用户所有场景（不向用户暴露架构术语）。
enum SceneGroup { builtin, user }

/// 013 §二.1 场景终端队列项六态状态机。
enum TerminalStatus {
  pending,
  processing,
  awaitingReview,
  applied,
  failed,
  dismissed,
}

/// 013 §二.1 `std/terminal_entry@1` 队列项实体（按 `sceneId` 分桶投影为 `std/scene_queue`）。
class TerminalEntry {
  TerminalEntry({
    required this.id,
    required this.sceneId,
    required this.body,
    required this.createdAt,
    this.status = TerminalStatus.pending,
    this.draftId,
    this.summary,
    this.error,
    this.draftTitle,
    this.draftKind,
    List<String>? revisions,
    List<String>? outputIds,
  })  : revisions = List<String>.from(revisions ?? const []),
        outputIds = List<String>.from(outputIds ?? const []);

  final String id;
  final String sceneId;
  final String body;
  final DateTime createdAt;
  TerminalStatus status;
  String? draftId;
  String? summary;
  String? error;
  String? draftTitle;
  String? draftKind;
  final List<String> revisions;
  final List<String> outputIds;

  bool get isActiveInQueue =>
      status == TerminalStatus.pending ||
      status == TerminalStatus.processing ||
      status == TerminalStatus.awaitingReview ||
      status == TerminalStatus.failed;

  bool get needsAttention =>
      status == TerminalStatus.awaitingReview ||
      status == TerminalStatus.failed;
}

/// 场景内可切换的视角（Lens）：同一份数据可切不同插件渲染器。
@immutable
class SceneLens {
  const SceneLens({
    required this.id,
    required this.label,
    required this.icon,
  });

  final String id;
  final String label;
  final IconData icon;
}

/// 顶层场景描述：底层对应 012 推到 `page` 密度的根布局子项（视图实例 / 情景实体）。
@immutable
class SceneDescriptor {
  const SceneDescriptor({
    required this.id,
    required this.title,
    required this.subtitle,
    required this.group,
    required this.icon,
    required this.projectionName,
    this.lenses = const [],
    this.dotColor,
    this.isContext = false,
    this.entityId,
    this.wideCanvas = false,
    this.defaultCaptureKind = 'note',
  });

  final String id;
  final String title;
  final String subtitle;
  final SceneGroup group;
  final IconData icon;

  /// 该场景背后的投影数据源标识（供顶栏/检查面透明呈现，未来直连 `RangeStore`）。
  final String projectionName;
  final List<SceneLens> lenses;
  final Color? dotColor;
  final bool isContext;
  final String? entityId;

  /// 阅读/文档型场景居中限宽；磁贴/瀑布流/看板型自然铺开。
  final bool wideCanvas;

  /// 在该场景底部终端直达构造或 AI 归类时的默认倾向类型。
  final String defaultCaptureKind;
}

/// 静态/演示态的实体模型：忠实映射 Synap 内核 `SchemaId + Traits` 结构，
/// 后续接入 `SynapBackend` + `RangeStore` 时直接按相同字段投影进来即可。
class DemoEntity {
  DemoEntity({
    required this.id,
    required this.schemaId,
    required this.title,
    required this.at,
    this.body = '',
    List<String>? tags,
    this.done,
    this.status,
    this.attentionReason,
    this.amountCny,
    this.expenseCategory,
    this.rating,
    this.brewParams,
    List<String>? contextIds,
    List<String>? backlinkIds,
    List<String>? memberIds,
    this.stage,
  })  : tags = List<String>.from(tags ?? const []),
        contextIds = List<String>.from(contextIds ?? const []),
        backlinkIds = List<String>.from(backlinkIds ?? const []),
        memberIds = List<String>.from(memberIds ?? const []);

  final String id;
  final String schemaId;
  String title;
  DateTime at;
  String body;
  final List<String> tags;
  bool? done;

  /// 待办看板列：`todo` | `doing` | `done`
  String? status;
  String? attentionReason;
  double? amountCny;
  String? expenseCategory;
  int? rating;

  /// 紧耦合插件数据示例（012 §六.2 `coffee/brew@1`）
  final Map<String, dynamic>? brewParams;

  /// 所属情景 ID 列表
  final List<String> contextIds;

  /// 反向链接 ID 列表
  final List<String> backlinkIds;

  /// 情景成员顺序列表（保留真实写入顺序，012 §四）
  final List<String> memberIds;

  /// 情景生命周期阶段（筹备 / 进行中 / 回顾 / 归档）
  String? stage;

  /// 当前实体具备的标准 Trait 集合（供右侧检查面板与 ViewRegistry 匹配）。
  List<String> get traits => [
        'std/Titled@1',
        if (body.isNotEmpty) 'std/HasText@1',
        if (done != null) 'std/Checkable@1',
        if (tags.isNotEmpty) 'std/Tagged@1',
        'std/Temporal@1',
        if (attentionReason != null) 'std/Attention@1',
        if (amountCny != null) 'finance/Expense@1',
        if (brewParams != null) 'coffee/Brew@1',
        if (memberIds.isNotEmpty || stage != null) 'std/Context@1',
      ];
}

/// 012 §三.1 UI 选择器匹配骨架：
/// 演示五级特异性阶梯（Pinned → Schema/Projection → 多 Trait → 单 Trait → 默认卡框）。
@immutable
class ViewCandidate {
  const ViewCandidate({
    required this.id,
    required this.label,
    required this.slot,
    required this.densities,
    this.schemaId,
    this.requiredTraits = const {},
  });

  final String id;
  final String label;
  final ViewSlot slot;
  final Set<Density> densities;
  final String? schemaId;
  final Set<String> requiredTraits;

  int get specificity {
    if (schemaId != null) return 300 + requiredTraits.length;
    if (requiredTraits.length > 1) return 200 + requiredTraits.length;
    if (requiredTraits.length == 1) return 100;
    return 0;
  }

  bool matches(DemoEntity entity, ViewSlot targetSlot, Density density) {
    if (slot != targetSlot || !densities.contains(density)) return false;
    if (schemaId != null && entity.schemaId != schemaId) return false;
    final entityTraits = entity.traits.toSet();
    for (final req in requiredTraits) {
      if (!entityTraits.contains(req)) return false;
    }
    return true;
  }
}

/// 客户端视图注册表：按特异性为任意 `(entity, slot, density)` 选出候选视角。
class ViewRegistry {
  ViewRegistry(List<ViewCandidate> candidates)
      : _candidates = List<ViewCandidate>.unmodifiable(candidates);

  final List<ViewCandidate> _candidates;

  List<ViewCandidate> candidatesFor(
    DemoEntity entity,
    ViewSlot slot,
    Density density,
  ) {
    final matched = [
      for (final c in _candidates)
        if (c.matches(entity, slot, density)) c,
    ]..sort((a, b) => b.specificity.compareTo(a.specificity));
    return matched;
  }

  static final ViewRegistry defaultRegistry = ViewRegistry(const [
    ViewCandidate(
      id: 'coffee/brew_card@1',
      label: '萃取参数卡片',
      slot: ViewSlot.body,
      densities: {Density.card, Density.page},
      schemaId: 'coffee/brew@1',
      requiredTraits: {'coffee/Brew@1'},
    ),
    ViewCandidate(
      id: 'coffee/brew_rating@1',
      label: '冲煮星级评分',
      slot: ViewSlot.trail,
      densities: {Density.row, Density.card, Density.page},
      requiredTraits: {'coffee/Brew@1'},
    ),
    ViewCandidate(
      id: 'finance/expense_badge@1',
      label: '金额指标',
      slot: ViewSlot.trail,
      densities: {Density.row, Density.card},
      requiredTraits: {'finance/Expense@1'},
    ),
    ViewCandidate(
      id: 'std/default_frame@1',
      label: '默认八槽卡框',
      slot: ViewSlot.root,
      densities: {Density.chip, Density.row, Density.card, Density.page},
    ),
  ]);
}

/// 后端运行模式：
/// - 原生端（Android/iOS/Desktop）：默认内置 FFI 内核，可切远端 HTTP，当前也可走内置演示数据；
/// - Web 端：无内置内核，只提供远端 HTTP 节点与演示数据。
enum DataMode { demo, localFfi, remoteHttp }

/// 工作台全局状态：管理当前场景、面包屑深入栈、活跃情景、Lens 偏好与右侧检查面板。
class WorkspaceState extends ChangeNotifier {
  WorkspaceState({
    required this.bundledBackendAvailable,
    this.bundledInitError,
    required this.initialNodeUrl,
  }) : _nodeUrl = initialNodeUrl {
    _seedDemoData();
  }

  final bool bundledBackendAvailable;
  final String? bundledInitError;
  final String initialNodeUrl;

  DataMode _dataMode = DataMode.demo;
  String _nodeUrl;
  String _activeSceneId = 'home';

  /// 当前场景内的面包屑详情栈（把任意实体推到 `Density.page`）。
  final List<String> _entityStack = [];

  /// 每个场景记住自己选中的 Lens ID。
  final Map<String, String> _sceneLenses = {
    'ctx_japan': 'doc',
    'notes': 'waterfall',
    'todos': 'list',
    'weekly_budget': 'board',
    'coffee': 'plugin',
  };

  /// 活跃情景（003 §四：开启后新记下的东西自动加入该情景）。
  String? _activeContextId = 'ctx_japan';

  /// 右侧上下文/检查面板状态。
  bool _inspectorOpen = false;
  String? _inspectedEntityId;

  /// 演示用实体池。
  final Map<String, DemoEntity> _entities = {};
  int _nextId = 100;

  /// 013 `std/scene_queue`：各场景终端异步队列项。
  final List<TerminalEntry> _terminalEntries = [];
  int _nextEntryId = 1;
  int _nextDraftId = 1;
  final List<Timer> _pendingTimers = [];

  @override
  void dispose() {
    for (final timer in _pendingTimers) {
      timer.cancel();
    }
    _pendingTimers.clear();
    super.dispose();
  }

  DataMode get dataMode => _dataMode;
  String get nodeUrl => _nodeUrl;
  String get activeSceneId => _activeSceneId;
  List<String> get entityStack => List.unmodifiable(_entityStack);
  String? get activeContextId => _activeContextId;
  bool get inspectorOpen => _inspectorOpen;
  String? get inspectedEntityId => _inspectedEntityId;

  DemoEntity? entityById(String id) => _entities[id];
  List<DemoEntity> get allEntities => _entities.values.toList();

  DemoEntity? get activeContext =>
      _activeContextId == null ? null : _entities[_activeContextId];

  DemoEntity? get currentPageEntity =>
      _entityStack.isEmpty ? null : _entities[_entityStack.last];

  DemoEntity? get inspectedEntity {
    if (_inspectedEntityId != null && _entities.containsKey(_inspectedEntityId)) {
      return _entities[_inspectedEntityId];
    }
    if (currentPageEntity != null) return currentPageEntity;
    final scene = activeScene;
    if (scene.entityId != null) return _entities[scene.entityId!];
    return null;
  }

  /// 全部顶层场景清单：顶部内置默认投影 + 下方平铺用户所有场景。
  List<SceneDescriptor> get scenes => const [
        SceneDescriptor(
          id: 'home',
          title: '首页概览',
          subtitle: '根布局实体的 page 展开，由子视图以 card 密度排布',
          group: SceneGroup.builtin,
          icon: Icons.grid_view_rounded,
          projectionName: 'sys/home_tiles',
          wideCanvas: true,
        ),
        SceneDescriptor(
          id: 'today',
          title: '今天',
          subtitle: '时间投影 · 限定今日区间',
          group: SceneGroup.builtin,
          icon: Icons.wb_sunny_outlined,
          projectionName: 'std/temporal (today)',
        ),
        SceneDescriptor(
          id: 'attention',
          title: '待处理',
          subtitle: 'std/Attention 投影 · 汇集提醒与 AI 待审阅草稿',
          group: SceneGroup.builtin,
          icon: Icons.inbox_outlined,
          projectionName: 'std/attention',
        ),
        SceneDescriptor(
          id: 'todos',
          title: '待办',
          subtitle: 'std/Checkable 投影 · 支持清单与看板视角',
          group: SceneGroup.builtin,
          icon: Icons.check_circle_outline_rounded,
          projectionName: 'std/checkable',
          wideCanvas: true,
          defaultCaptureKind: 'todo',
          lenses: [
            SceneLens(id: 'list', label: '清单', icon: Icons.checklist_rounded),
            SceneLens(id: 'kanban', label: '看板', icon: Icons.view_kanban_outlined),
          ],
        ),
        SceneDescriptor(
          id: 'ctx_japan',
          title: '日本旅行',
          subtitle: '成员流投影（前缀 ctx_japan）+ 内嵌花费汇总集合',
          group: SceneGroup.user,
          icon: Icons.flight_takeoff_rounded,
          projectionName: 'std/context_members [ctx_japan]',
          dotColor: Color(0xFF0E9F6E),
          isContext: true,
          entityId: 'ctx_japan',
          lenses: [
            SceneLens(id: 'doc', label: '文档流', icon: Icons.article_outlined),
            SceneLens(id: 'timeline', label: '时间线', icon: Icons.timeline_rounded),
          ],
        ),
        SceneDescriptor(
          id: 'ctx_synap',
          title: 'Synap v1',
          subtitle: '成员流投影（前缀 ctx_synap）· 设计笔记与开发待办',
          group: SceneGroup.user,
          icon: Icons.layers_outlined,
          projectionName: 'std/context_members [ctx_synap]',
          dotColor: Color(0xFF3B82F6),
          isContext: true,
          entityId: 'ctx_synap',
          lenses: [
            SceneLens(id: 'doc', label: '文档流', icon: Icons.article_outlined),
            SceneLens(id: 'timeline', label: '时间线', icon: Icons.timeline_rounded),
          ],
        ),
        SceneDescriptor(
          id: 'notes',
          title: '随手记',
          subtitle: 'std/HasText 投影 · 可切换瀑布流与紧凑列表视角',
          group: SceneGroup.user,
          icon: Icons.sticky_note_2_outlined,
          projectionName: 'std/notes_recent',
          wideCanvas: true,
          lenses: [
            SceneLens(id: 'waterfall', label: '瀑布流', icon: Icons.dashboard_outlined),
            SceneLens(id: 'list', label: '列表', icon: Icons.view_agenda_outlined),
          ],
        ),
        SceneDescriptor(
          id: 'weekly_budget',
          title: '每周账单',
          subtitle: 'finance/Expense 投影按周动态计算 · 看板与明细切换',
          group: SceneGroup.user,
          icon: Icons.payments_outlined,
          projectionName: 'finance/weekly_summary',
          wideCanvas: true,
          defaultCaptureKind: 'expense',
          lenses: [
            SceneLens(id: 'board', label: '周看板', icon: Icons.bar_chart_rounded),
            SceneLens(id: 'rows', label: '流水明细', icon: Icons.receipt_long_outlined),
          ],
        ),
        SceneDescriptor(
          id: 'coffee',
          title: '咖啡冲煮',
          subtitle: 'coffee/Brew 投影 · 紧耦合插件卡与默认八槽卡框对比',
          group: SceneGroup.user,
          icon: Icons.coffee_outlined,
          projectionName: 'coffee/brews_recent',
          wideCanvas: true,
          defaultCaptureKind: 'coffee',
          lenses: [
            SceneLens(id: 'plugin', label: '插件专属卡', icon: Icons.auto_awesome_outlined),
            SceneLens(id: 'fallback', label: '默认八槽卡框', icon: Icons.view_quilt_outlined),
          ],
        ),
      ];

  SceneDescriptor get activeScene =>
      scenes.firstWhere((s) => s.id == _activeSceneId, orElse: () => scenes.first);

  String activeLensFor(String sceneId) {
    final s = scenes.firstWhere((e) => e.id == sceneId, orElse: () => scenes.first);
    if (s.lenses.isEmpty) return 'default';
    return _sceneLenses[sceneId] ?? s.lenses.first.id;
  }

  /// 当前场景的活跃终端队列（对应 `std/scene_queue` 前缀 `{sceneId}`）。
  List<TerminalEntry> queueForScene(String sceneId) =>
      _terminalEntries.where((e) => e.sceneId == sceneId && e.isActiveInQueue).toList();

  /// 全部进入 `std/Attention` 的待审阅/失败队列项（013 §二.2）。
  List<TerminalEntry> get attentionTerminalEntries =>
      _terminalEntries.where((e) => e.needsAttention).toList();

  int get attentionCount =>
      _entities.values.where((e) => e.attentionReason != null && e.done != true).length +
      attentionTerminalEntries.length;

  int get openTodoCount =>
      _entities.values.where((e) => e.done == false).length;

  void selectScene(String sceneId) {
    _activeSceneId = sceneId;
    _entityStack.clear();
    final scene = activeScene;
    if (scene.entityId != null) {
      _inspectedEntityId = scene.entityId;
    }
    notifyListeners();
  }

  void setLens(String sceneId, String lensId) {
    _sceneLenses[sceneId] = lensId;
    notifyListeners();
  }

  /// 打开任意实体（012：推到 `Density.page` 并入面包屑栈）。
  void openEntity(String entityId) {
    if (!_entities.containsKey(entityId)) return;
    if (_entityStack.isNotEmpty && _entityStack.last == entityId) return;
    _entityStack.add(entityId);
    _inspectedEntityId = entityId;
    notifyListeners();
  }

  void popToSceneRoot() {
    if (_entityStack.isEmpty) return;
    _entityStack.clear();
    notifyListeners();
  }

  void popToDepth(int depth) {
    if (depth < 0 || depth >= _entityStack.length) return;
    _entityStack.removeRange(depth + 1, _entityStack.length);
    _inspectedEntityId = _entityStack.last;
    notifyListeners();
  }

  void inspectEntity(String entityId, {bool openPanel = true}) {
    _inspectedEntityId = entityId;
    if (openPanel) _inspectorOpen = true;
    notifyListeners();
  }

  void toggleInspector([bool? force]) {
    _inspectorOpen = force ?? !_inspectorOpen;
    notifyListeners();
  }

  void toggleActiveContext(String contextId) {
    _activeContextId = _activeContextId == contextId ? null : contextId;
    notifyListeners();
  }

  void toggleDone(String entityId, bool next) {
    final e = _entities[entityId];
    if (e == null) return;
    e.done = next;
    e.status = next ? 'done' : 'todo';
    notifyListeners();
  }

  void setTodoStatus(String entityId, String status) {
    final e = _entities[entityId];
    if (e == null) return;
    e.status = status;
    e.done = status == 'done';
    notifyListeners();
  }

  void setRating(String entityId, int rating) {
    final e = _entities[entityId];
    if (e == null) return;
    e.rating = rating;
    notifyListeners();
  }

  void updateBody(String entityId, String nextBody) {
    final e = _entities[entityId];
    if (e == null) return;
    e.body = nextBody;
    notifyListeners();
  }

  void toggleMembership(String entityId, String contextId) {
    final entity = _entities[entityId];
    final ctx = _entities[contextId];
    if (entity == null || ctx == null) return;
    if (entity.contextIds.contains(contextId)) {
      entity.contextIds.remove(contextId);
      ctx.memberIds.remove(entityId);
    } else {
      entity.contextIds.add(contextId);
      ctx.memberIds.add(entityId);
    }
    notifyListeners();
  }

  void setDataMode(DataMode mode, {String? nodeUrl}) {
    _dataMode = mode;
    if (nodeUrl != null && nodeUrl.trim().isNotEmpty) {
      _nodeUrl = nodeUrl.trim();
    }
    notifyListeners();
  }

  /// 统一快捷录入（演示 003 §三 `std/Capturable` + 活跃情景 / 当前场景自动归集）。
  DemoEntity quickCapture({
    required String rawText,
    required String kind,
    required bool attachActiveContext,
    String? explicitContextId,
  }) {
    final id = 'e_${++_nextId}';
    final now = DateTime.now();
    final trimmed = rawText.trim();
    final ctxId = explicitContextId ?? (attachActiveContext ? _activeContextId : null);
    final contexts = <String>[?ctxId];

    late final DemoEntity created;
    if (kind == 'expense') {
      final numMatch = RegExp(r'(\d+(?:\.\d+)?)').firstMatch(trimmed);
      final amount = double.tryParse(numMatch?.group(1) ?? '') ?? 0;
      created = DemoEntity(
        id: id,
        schemaId: 'finance/expense@1',
        title: trimmed,
        at: now,
        amountCny: amount > 0 ? amount : 45,
        expenseCategory: trimmed.contains('机票') || trimmed.contains('交通')
            ? '交通'
            : trimmed.contains('酒店') || trimmed.contains('住宿')
                ? '住宿'
                : '餐饮',
        tags: ['支出'],
        contextIds: contexts,
      );
    } else if (kind == 'todo') {
      final cleanTitle = trimmed
          .replaceFirst(RegExp(r'^(待办|todo|TODO|记得)\s*[:：]?\s*'), '')
          .trim();
      created = DemoEntity(
        id: id,
        schemaId: 'std/task@1',
        title: cleanTitle.isEmpty ? trimmed : cleanTitle,
        at: now,
        done: false,
        status: 'todo',
        tags: ['待办'],
        contextIds: contexts,
      );
    } else if (kind == 'coffee') {
      created = DemoEntity(
        id: id,
        schemaId: 'coffee/brew@1',
        title: trimmed,
        at: now,
        body: '通过统一入口快速记录的手冲配方，点击右侧可微调评分与笔记。',
        tags: ['手冲', 'V60'],
        rating: 4,
        brewParams: const {
          'bean': '埃塞俄比亚 耶加雪菲',
          'ratio': '1:15',
          'temp_c': 92,
          'seconds': 135,
          'curve': [0.2, 0.55, 0.85, 0.78, 0.62, 0.4],
        },
        contextIds: contexts,
      );
    } else {
      created = DemoEntity(
        id: id,
        schemaId: 'std/note@1',
        title: trimmed.length > 26 ? '${trimmed.substring(0, 26)}…' : trimmed,
        body: trimmed,
        at: now,
        tags: ['随手记'],
        contextIds: contexts,
      );
    }

    _entities[id] = created;
    if (ctxId != null) {
      _entities[ctxId]?.memberIds.add(id);
    }
    notifyListeners();
    return created;
  }

  /// 013 §一 确定性直达构造（`/` 命令）：0ms 直接落库，不进 AI 队列。
  DemoEntity directConstructInScene({
    required String sceneId,
    required String rawText,
    required String kind,
  }) {
    final scene =
        scenes.firstWhere((s) => s.id == sceneId, orElse: () => activeScene);
    return quickCapture(
      rawText: rawText,
      kind: kind,
      attachActiveContext: !scene.isContext,
      explicitContextId: scene.isContext ? scene.entityId : null,
    );
  }

  /// 013 §二–§三 场景终端自由输入：0ms 立即入队 `pending`，后台异步消化。
  TerminalEntry enqueueTerminalInput({
    required String sceneId,
    required String rawText,
  }) {
    final trimmed = rawText.trim();
    final entry = TerminalEntry(
      id: 'q_${_nextEntryId++}',
      sceneId: sceneId,
      body: trimmed,
      createdAt: DateTime.now(),
      status: TerminalStatus.pending,
    );
    _terminalEntries.add(entry);
    notifyListeners();

    // 模拟后台 Queue Worker 异步认领与消化（真实接入后由 synap-ai Worker 驱动）。
    _scheduleWorkerFor(entry);
    return entry;
  }

  void _scheduleWorkerFor(TerminalEntry entry) {
    final t1 = Timer(const Duration(milliseconds: 280), () {
      if (entry.status != TerminalStatus.pending) return;
      entry.status = TerminalStatus.processing;
      notifyListeners();

      final t2 = Timer(const Duration(milliseconds: 420), () {
        if (entry.status != TerminalStatus.processing) return;
        final scene = scenes.firstWhere(
          (s) => s.id == entry.sceneId,
          orElse: () => activeScene,
        );
        final kind = _inferTerminalKind(entry.body, scene);
        final needsReview = _shouldHoldForReview(entry.body);

        if (needsReview) {
          entry.draftId ??= 'd${_nextDraftId++}';
          entry.draftKind = kind;
          entry.draftTitle = entry.revisions.isEmpty
              ? entry.body
              : '${entry.body}（${entry.revisions.last}）';
          entry.summary = '已生成草稿 ${entry.draftId}：待审阅后落入「${scene.title}」';
          entry.status = TerminalStatus.awaitingReview;
          notifyListeners();
        } else {
          final created = directConstructInScene(
            sceneId: entry.sceneId,
            rawText: entry.body,
            kind: kind,
          );
          entry.outputIds.add(created.id);
          entry.summary = '已自动沉淀到「${scene.title}」：${created.title}';
          entry.status = TerminalStatus.applied;
          notifyListeners();
        }
      });
      _pendingTimers.add(t2);
    });
    _pendingTimers.add(t1);
  }

  /// 在草稿预览卡中点「应用」：将草稿正式落盘为场景实体。
  void applyTerminalDraft(String entryId) {
    final idx = _terminalEntries.indexWhere((e) => e.id == entryId);
    if (idx < 0) return;
    final entry = _terminalEntries[idx];
    if (entry.status != TerminalStatus.awaitingReview) return;

    final scene = scenes.firstWhere(
      (s) => s.id == entry.sceneId,
      orElse: () => activeScene,
    );
    final created = directConstructInScene(
      sceneId: entry.sceneId,
      rawText: entry.draftTitle ?? entry.body,
      kind: entry.draftKind ?? scene.defaultCaptureKind,
    );
    entry.outputIds.add(created.id);
    entry.summary = '已应用草稿 ${entry.draftId ?? ''}：${created.title}';
    entry.status = TerminalStatus.applied;
    notifyListeners();
  }

  /// 013 §三.3 粘性草稿多轮修正：在同一份 `draft_id` 上追加修正指令重入队列。
  void reviseTerminalDraft(String entryId, String instruction) {
    final idx = _terminalEntries.indexWhere((e) => e.id == entryId);
    if (idx < 0) return;
    final entry = _terminalEntries[idx];
    final clean = instruction.trim();
    if (clean.isEmpty) return;

    entry.revisions.add(clean);
    entry.status = TerminalStatus.pending;
    notifyListeners();
    _scheduleWorkerFor(entry);
  }

  void dismissTerminalEntry(String entryId) {
    final idx = _terminalEntries.indexWhere((e) => e.id == entryId);
    if (idx < 0) return;
    _terminalEntries[idx].status = TerminalStatus.dismissed;
    notifyListeners();
  }

  String _inferTerminalKind(String text, SceneDescriptor scene) {
    if (RegExp(r'^(待办|todo|TODO|记得|去|买)').hasMatch(text)) return 'todo';
    if (RegExp(r'(¥|\$|元|块|午饭|晚饭|拉面|机票|酒店|花了)').hasMatch(text) &&
        RegExp(r'\d').hasMatch(text)) {
      return 'expense';
    }
    if (RegExp(r'(手冲|冲煮|粉水比|水温|豆子|V60|咖啡)').hasMatch(text)) {
      return 'coffee';
    }
    return scene.defaultCaptureKind;
  }

  bool _shouldHoldForReview(String text) {
    return RegExp(r'(新建|工具|模板|迁移|以后我要|批量|删除|改|统计)').hasMatch(text) ||
        text.length >= 36;
  }

  void _seedDemoData() {
    final now = DateTime.now();

    _entities['ctx_japan'] = DemoEntity(
      id: 'ctx_japan',
      schemaId: 'std/context@1',
      title: '日本旅行 · 关东与京都',
      stage: '进行中',
      at: now.subtract(const Duration(days: 6)),
      body:
          '这次不赶景点，把重心留给清晨的寺社、街角独立咖啡馆与书店。'
          '所有订票、待办、一路的零星花销与日记都按真实发生顺序留在下方，'
          '需要核对预算时直接看内嵌的活汇总卡片。',
      tags: ['旅行', '2026', '关东'],
      memberIds: ['exp_flight', 'todo_visa', 'exp_hotel', 'note_asakusa', 'coffee_glitch', 'exp_ramen', 'todo_suica'],
      backlinkIds: ['note_pack'],
    );

    _entities['ctx_synap'] = DemoEntity(
      id: 'ctx_synap',
      schemaId: 'std/context@1',
      title: 'Synap v1 客户端架构',
      stage: '进行中',
      at: now.subtract(const Duration(days: 2)),
      body:
          '验证「一套共享场景排版 + 贴合各平台设计规范的外壳与薄控件门面」：'
          'Web 走 HTTP 薄客户端，原生端内置 FFI 内核，所有内部场景页零平台分支。',
      tags: ['架构', 'Flutter', '012'],
      memberIds: ['note_012', 'todo_shell', 'todo_bridge'],
      backlinkIds: ['note_012'],
    );

    // 情景「日本旅行」的混合成员流（按真实时间顺序穿插不同类型）
    _entities['exp_flight'] = DemoEntity(
      id: 'exp_flight',
      schemaId: 'finance/expense@1',
      title: '往返机票（上海 ⇄ 东京羽田）',
      at: now.subtract(const Duration(days: 5, hours: 3)),
      body: '早班去程，羽田进市区不到 40 分钟，保留电子行程单供入关核对。',
      amountCny: 3280,
      expenseCategory: '交通',
      tags: ['机票', '交通'],
      contextIds: ['ctx_japan'],
    );

    _entities['todo_visa'] = DemoEntity(
      id: 'todo_visa',
      schemaId: 'std/task@1',
      title: '确认电子签 PDF 已离线存进手机并打印一份备份',
      at: now.subtract(const Duration(days: 4, hours: 6)),
      done: true,
      status: 'done',
      tags: ['出行前'],
      contextIds: ['ctx_japan'],
    );

    _entities['exp_hotel'] = DemoEntity(
      id: 'exp_hotel',
      schemaId: 'finance/expense@1',
      title: '藏前精品旅舍 4 晚预付',
      at: now.subtract(const Duration(days: 3, hours: 8)),
      body: '窗外就能看到隅田川，步行 5 分钟有三家手冲烘焙店。',
      amountCny: 3860,
      expenseCategory: '住宿',
      tags: ['住宿', '藏前'],
      contextIds: ['ctx_japan'],
    );

    _entities['note_asakusa'] = DemoEntity(
      id: 'note_asakusa',
      schemaId: 'std/note@1',
      title: '浅草与藏前的清晨',
      at: now.subtract(const Duration(days: 1, hours: 5)),
      body:
          '六点半出门时街道还带着夜里的凉气。浅草寺仲见世通的卷帘门都没开，'
          '只听见乌鸦叫和远处电车过桥的闷响。绕到藏前河边买了杯浅烘手冲，'
          '决定把下午原定的商业街砍掉，多留两小时给旧书店。',
      tags: ['日记', '东京', '慢游'],
      contextIds: ['ctx_japan'],
      backlinkIds: ['coffee_glitch'],
    );

    _entities['coffee_glitch'] = DemoEntity(
      id: 'coffee_glitch',
      schemaId: 'coffee/brew@1',
      title: 'Glitch Coffee · 哥伦比亚粉红波旁',
      at: now.subtract(const Duration(days: 1, hours: 2)),
      body: '清澈的蜜桃与红茶尾韵，降温后甜感极明显。顺手记下店员分享的粉水比，回家复刻。',
      tags: ['手冲', '浅烘', '神保町'],
      rating: 5,
      brewParams: const {
        'bean': 'Colombia Pink Bourbon',
        'ratio': '1:15.5',
        'temp_c': 91,
        'seconds': 142,
        'curve': [0.22, 0.64, 0.92, 0.86, 0.68, 0.44],
      },
      contextIds: ['ctx_japan'],
      backlinkIds: ['note_asakusa'],
    );

    _entities['exp_ramen'] = DemoEntity(
      id: 'exp_ramen',
      schemaId: 'finance/expense@1',
      title: '神保町柚子盐拉面 + 二手书两本',
      at: now.subtract(const Duration(hours: 14)),
      amountCny: 280,
      expenseCategory: '餐饮',
      tags: ['餐饮', '神保町'],
      attentionReason: '待核实信用卡汇率入账',
      contextIds: ['ctx_japan'],
    );

    _entities['todo_suica'] = DemoEntity(
      id: 'todo_suica',
      schemaId: 'std/task@1',
      title: '在 Apple 钱包给 Suica 补充 3,000 日元',
      at: now.subtract(const Duration(hours: 4)),
      done: false,
      status: 'doing',
      attentionReason: '明日去镰仓前需完成',
      tags: ['交通'],
      contextIds: ['ctx_japan'],
    );

    // 其他独立随手记 / 待办 / 咖啡冲煮记录
    _entities['note_012'] = DemoEntity(
      id: 'note_012',
      schemaId: 'std/note@1',
      title: '关于「外壳贴合平台规范，内页共享一份」的边界',
      at: now.subtract(const Duration(hours: 9)),
      body:
          '不要把三方重型 NavigationView 混进业务场景层。'
          '把平台差异收敛在 ThemeExtension Token + 12 个薄门面控件里，'
          '所有场景页和 012 插件卡框就能完全跨端共享，且自然融入各系统原生体验。',
      tags: ['架构', 'UI', '设计系统'],
      contextIds: ['ctx_synap'],
      backlinkIds: ['ctx_synap'],
    );

    _entities['note_pack'] = DemoEntity(
      id: 'note_pack',
      schemaId: 'std/note@1',
      title: '轻装出行装备复盘',
      at: now.subtract(const Duration(days: 2, hours: 3)),
      body:
          '这次只带了一个 28L 背包 + 定焦相机。事实证明两件速干内搭配一件防风外衣完全够用，'
          '省下来的体积正好塞回两本装帧极好的日文原版设计书。',
      tags: ['复盘', '装备'],
      contextIds: ['ctx_japan'],
    );

    _entities['note_reading'] = DemoEntity(
      id: 'note_reading',
      schemaId: 'std/note@1',
      title: '《平面设计中的网格系统》摘录',
      at: now.subtract(const Duration(days: 3, hours: 1)),
      body:
          '留白不是浪费空间，而是建立信息层级最安静的工具。'
          '当每张卡片都用一致的槽位预算与基线对齐时，哪怕不同插件的异构数据并排出现，页面依然井然有序。',
      tags: ['读书', '排版', '设计'],
      attentionReason: '待整理成书评',
    );

    _entities['todo_shell'] = DemoEntity(
      id: 'todo_shell',
      schemaId: 'std/task@1',
      title: '验证五端平台规范切换与深浅色对比度',
      at: now.subtract(const Duration(hours: 6)),
      done: false,
      status: 'doing',
      tags: ['client', '设计系统'],
      contextIds: ['ctx_synap'],
    );

    _entities['todo_bridge'] = DemoEntity(
      id: 'todo_bridge',
      schemaId: 'std/task@1',
      title: '待 synap-bridge FFI 补齐后切换真实本地内核',
      at: now.subtract(const Duration(hours: 18)),
      done: false,
      status: 'todo',
      attentionReason: '等 bridge 6 类接口合入',
      tags: ['bridge', 'FFI'],
      contextIds: ['ctx_synap'],
    );

    _entities['coffee_home'] = DemoEntity(
      id: 'coffee_home',
      schemaId: 'coffee/brew@1',
      title: '居家晨间手冲 · 肯尼亚 AA 水洗',
      at: now.subtract(const Duration(days: 2, hours: 9)),
      body: '三段注水，前段闷蒸 35 秒。乌梅与小番茄酸质明亮，适合配全麦吐司。',
      tags: ['手冲', 'Origami'],
      rating: 4,
      brewParams: const {
        'bean': 'Kenya Nyeri AA',
        'ratio': '1:16',
        'temp_c': 93,
        'seconds': 150,
        'curve': [0.25, 0.58, 0.84, 0.72, 0.55, 0.35],
      },
    );

    _entities['coffee_eth'] = DemoEntity(
      id: 'coffee_eth',
      schemaId: 'coffee/brew@1',
      title: '午后冰手冲 · 巴拿马瑰夏日晒',
      at: now.subtract(const Duration(days: 4, hours: 1)),
      body: '底座放 80g 冰块急速降温，茉莉花香锁定得很好，略微过萃了一点，下次调粗半格。',
      tags: ['冰手冲', '瑰夏'],
      rating: 5,
      brewParams: const {
        'bean': 'Panama Boquete Geisha',
        'ratio': '1:14',
        'temp_c': 90,
        'seconds': 125,
        'curve': [0.3, 0.74, 0.95, 0.82, 0.58, 0.32],
      },
    );

    // 预置一条 013 `awaiting_review` 粘性草稿示例，演示情景底部终端与「待处理」接缝联动。
    _terminalEntries.add(
      TerminalEntry(
        id: 'q_seed_1',
        sceneId: 'ctx_japan',
        body: '把镰仓江之电一日游和伴手礼预算 600 元加进这次行程',
        createdAt: now.subtract(const Duration(minutes: 12)),
        status: TerminalStatus.awaitingReview,
        draftId: 'd0',
        draftKind: 'expense',
        draftTitle: '镰仓江之电与伴手礼预算 ¥600',
        summary: '已生成草稿 d0：拟新增 1 笔预算支出并加入「日本旅行」成员流',
      ),
    );
  }
}

/// 简洁时间格式化（不引入额外 intl 依赖）。
String formatShortDate(DateTime dt) {
  final now = DateTime.now();
  final diff = now.difference(dt);
  if (diff.inMinutes < 1) return '刚刚';
  if (diff.inHours < 1) return '${diff.inMinutes} 分钟前';
  if (diff.inDays < 1) return '${diff.inHours} 小时前';
  if (diff.inDays < 7) return '${diff.inDays} 天前';
  return '${dt.month}/${dt.day}';
}

String formatMonthDayTime(DateTime dt) {
  final h = dt.hour.toString().padLeft(2, '0');
  final m = dt.minute.toString().padLeft(2, '0');
  return '${dt.month}月${dt.day}日 $h:$m';
}
