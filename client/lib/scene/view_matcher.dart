import '../backend/synap_backend.dart';
import 'view_types.dart';

/// 012 §三.1 五级特异性阶梯（第 5 级「通用证据兜底」由调用方的默认卡框承担）。
///
/// 枚举顺序即优先级：越靠前越具体。
enum ViewSpecificity {
  /// 1. 显式指定（Pinned Lens）。
  pinned,

  /// 2. 紧耦合 `schema` / `projection`。
  schemaOrProjection,

  /// 3. 多 `Trait` 组合（数量越多越具体）。
  multiTrait,

  /// 4. 单标准 `Trait`。
  singleTrait,
}

/// `catalog.views[]` 的一行轻量索引（冻结契约 §二.1）。
///
/// 只承载匹配所需字段；UI 树经 [ViewMatcher.loadAst] 按 `(id, revision)` 懒加载。
class ViewMeta {
  const ViewMeta({
    required this.id,
    this.plugin = '',
    this.revision = '',
    this.slot = 'body',
    this.densities = const <String>[],
    this.label = '',
    this.schema,
    this.projection,
    this.traits = const <String>[],
    this.doc,
  });

  factory ViewMeta.fromJson(Map<String, dynamic> json) {
    final match = json['match'];
    final matchMap = match is Map ? match : const {};
    final densities = <String>[];
    final rawDensity = json['density'];
    if (rawDensity is String) {
      densities.add(rawDensity);
    } else if (rawDensity is List) {
      for (final item in rawDensity) {
        if (item is String) densities.add(item);
      }
    }
    final traits = <String>[];
    final rawTraits = matchMap['traits'];
    if (rawTraits is List) {
      for (final item in rawTraits) {
        if (item is String) traits.add(item);
      }
    }
    String? str(Object? value) =>
        value is String && value.trim().isNotEmpty ? value.trim() : null;
    return ViewMeta(
      id: str(json['id']) ?? '',
      plugin: str(json['plugin']) ?? '',
      revision: str(json['revision']) ?? '',
      slot: str(json['slot']) ?? 'body',
      densities: densities,
      label: str(json['label']) ?? '',
      schema: str(matchMap['schema']),
      projection: str(matchMap['projection']),
      traits: traits,
      doc: str(json['doc']),
    );
  }

  final String id;
  final String plugin;
  final String revision;
  final String slot;
  final List<String> densities;
  final String label;
  final String? schema;
  final String? projection;
  final List<String> traits;
  final String? doc;

  /// 展示名：优先作者写的 `label`，没有则退回稳定 ID。
  String get displayLabel => label.isNotEmpty ? label : id;

  bool supports(Density density) =>
      densities.isEmpty || densities.contains(density.name);

  bool get hasSelector =>
      schema != null || projection != null || traits.isNotEmpty;

  @override
  String toString() =>
      'ViewMeta($id@$revision, slot=$slot, density=$densities)';
}

/// 匹配目标：实体能力（schema / traits）或投影行（projection / row 字段）。
class ViewTarget {
  const ViewTarget({
    this.id,
    this.schema,
    this.projection,
    this.traits = const <String>[],
    this.params = const <String, dynamic>{},
  });

  final String? id;
  final String? schema;
  final String? projection;
  final List<String> traits;
  final Map<String, dynamic> params;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is ViewTarget &&
          id == other.id &&
          schema == other.schema &&
          projection == other.projection &&
          traits.length == other.traits.length &&
          traits.every(other.traits.contains);

  @override
  int get hashCode =>
      Object.hash(id, schema, projection, Object.hashAllUnordered(traits));
}

/// 一条命中候选及其阶梯级别，便于 UI 显示与单测断言。
class ViewMatch {
  const ViewMatch(this.meta, this.specificity, this.score);

  final ViewMeta meta;
  final ViewSpecificity specificity;
  final int score;

  @override
  String toString() => 'ViewMatch(${meta.id}, $specificity, $score)';
}

/// 五级特异性匹配器 + `(id, revision)` AST 内存缓存（012 §三.1）。
///
/// 纯数据、无 Flutter 依赖：启动时从 `catalog['views']` 建索引，滚动时只在命中
/// 槽位按需拉取单条 AST，同一修订版本全进程只取一次。
class ViewMatcher {
  ViewMatcher(Iterable<ViewMeta> views, {this.draft})
    : views = List<ViewMeta>.unmodifiable(views.where((v) => v.id.isNotEmpty));

  factory ViewMatcher.fromCatalog(
    Map<String, dynamic>? catalog, {
    String? draft,
  }) {
    final raw = catalog?['views'];
    final list = <ViewMeta>[];
    if (raw is List) {
      for (final item in raw) {
        if (item is! Map) continue;
        try {
          final meta = ViewMeta.fromJson(item.cast<String, dynamic>());
          if (meta.id.isNotEmpty) list.add(meta);
        } catch (_) {
          // 坏索引行只丢自己，不影响其余视图。
        }
      }
    }
    return ViewMatcher(list, draft: draft);
  }

  final List<ViewMeta> views;

  /// 草稿预览 ID：与 AST 缓存键绑定，避免草稿与正式版串味。
  final String? draft;

  SynapBackend? _cacheBackend;
  final Map<String, Future<Map<String, dynamic>?>> _astCache =
      <String, Future<Map<String, dynamic>?>>{};

  ViewMeta? byId(String id) {
    for (final view in views) {
      if (view.id == id) return view;
    }
    return null;
  }

  /// 返回所有满足 `(slot, density, selector)` 的候选，按特异性从高到低排序。
  ///
  /// `pinnedViewId` 只在该视图本身仍满足槽位 / 密度 / 选择器时享受第 1 级；
  /// 否则自然回落到下一级，绝不把错误的视图硬塞进不兼容的槽位。
  List<ViewMatch> match({
    String? slot,
    required Density density,
    String? schema,
    String? projection,
    Iterable<String> traits = const <String>[],
    String? pinnedViewId,
  }) {
    if (views.isEmpty) return const [];
    final targetTraits = traits.toSet();
    final matches = <ViewMatch>[];

    for (final view in views) {
      if ((slot != null && view.slot != slot) ||
          !density.allows(view.slot) ||
          !view.supports(density)) {
        continue;
      }
      if (!view.hasSelector) continue;
      if (view.traits.isNotEmpty && !view.traits.every(targetTraits.contains)) {
        continue;
      }
      if (view.schema != null && view.schema != schema) continue;
      if (view.projection != null && view.projection != projection) continue;

      final ViewSpecificity level;
      var score = 0;
      if (pinnedViewId != null && view.id == pinnedViewId) {
        level = ViewSpecificity.pinned;
        score = 4000000;
      } else if (view.schema != null || view.projection != null) {
        level = ViewSpecificity.schemaOrProjection;
        score = 3000000;
      } else if (view.traits.length >= 2) {
        level = ViewSpecificity.multiTrait;
        score = 2000000;
      } else {
        level = ViewSpecificity.singleTrait;
        score = 1000000;
      }

      // 同一级内：绑定的 Trait 越多越具体；同时绑 schema + projection 也更具体。
      score += view.traits.length * 1000;
      if (view.schema != null) score += 100;
      if (view.projection != null) score += 100;

      matches.add(ViewMatch(view, level, score));
    }

    matches.sort((a, b) {
      final byScore = b.score.compareTo(a.score);
      if (byScore != 0) return byScore;
      return a.meta.id.compareTo(b.meta.id);
    });
    return matches;
  }

  /// 按 `(id, revision, draft)` 缓存 AST；失败不缓存，下次滚动可重试。
  Future<Map<String, dynamic>?> loadAst(SynapBackend backend, ViewMeta meta) {
    final key = '${meta.id}\u0000${meta.revision}\u0000${draft ?? ''}';
    if (!identical(_cacheBackend, backend)) {
      _cacheBackend = backend;
      clearCache();
    }
    final cached = _astCache[key];
    if (cached != null) return cached;
    final future = _fetchAst(backend, meta);
    future.then((ast) {
      if (ast == null && identical(_astCache[key], future)) {
        _astCache.remove(key);
      }
    });
    _astCache[key] = future;
    return future;
  }

  Future<Map<String, dynamic>?> _fetchAst(
    SynapBackend backend,
    ViewMeta meta,
  ) async {
    try {
      final info = await backend.viewInfo(meta.id, draft: draft);
      if (meta.revision.isNotEmpty &&
          info['revision'] != null &&
          info['revision'] != meta.revision) {
        return null;
      }
      final render = info['render'];
      if (render is Map) {
        return render.cast<String, dynamic>();
      }
      return null;
    } catch (_) {
      return null;
    }
  }

  /// 切换草稿 / 热更新定义后清空（当前实例的视图索引本身由宿主重建）。
  void clearCache() => _astCache.clear();
}
