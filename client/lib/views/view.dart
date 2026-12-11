import 'package:flutter/widgets.dart';

import '../backend/synap_backend.dart';
import '../store/range_store.dart';

/// 007 §二.2 View 契约：视图是带 trait bound 的泛型函数。
///
/// 只声明需要什么能力、能以什么形态出现，从不声明服务于哪个 Schema。
/// 数据经 [HostContext] 拿基于公共投影的 [RangeStore]（只能看到 Trait 值，
/// 看不到 Schema 私有字段）；写回一律 Trait 写方法或 construct。
typedef TraitId = String;

enum ViewForm { page, row, card, summary, tile }

enum TileSize { small, medium, large }

/// 视图实例可配置的参数（过滤、排序、分组等），形态由各视图自定。
typedef ViewParams = Map<String, dynamic>;

/// 视图输入：形态决定负载（007 §二.2 表）。
sealed class ViewInput {
  const ViewInput();
}

/// 整页：一个视图实例，主画布。
class PageInput extends ViewInput {
  const PageInput({required this.viewId, this.params = const {}});
  final String viewId;
  final ViewParams params;
}

/// 行 / 卡片：一个实体。
class EntityInput extends ViewInput {
  const EntityInput({required this.entityId});
  final String entityId;
}

/// 摘要：一组实体。
class SetInput extends ViewInput {
  const SetInput({required this.entityIds, required this.bound});
  final List<String> entityIds;
  final List<TraitId> bound;
}

/// 磁贴：一个视图实例。
class TileInput extends ViewInput {
  const TileInput({required this.viewId, this.params = const {}});
  final String viewId;
  final ViewParams params;
}

/// 宿主能力：视图只经这里读、写、嵌（007 §二.3 host.embed）。
abstract class HostContext {
  SynapBackend get backend;

  /// 基于公共投影的行窗口（007 §二.1）。
  RangeStore rangeOf(String projection);

  /// 写回：Trait 写方法 / 构造。
  Future<void> call(String entityId, TraitId trait, String method, Map<String, dynamic> args);
  Future<String> construct(String schemaId, Map<String, dynamic> args);

  /// 按契约嵌入，不按名字（007 §二.3）：宿主按目标当前具备的 Trait
  /// 挑 bound 被满足、支持该形态的视图；找不到退回通用 Trait 视图。
  Widget embed(EntityInput target, ViewForm form);
}

abstract class View {
  String get id;

  /// 能渲染的 Trait 组合下限：满足它的实体都能用这个视图画。
  List<TraitId> get bounds;

  Set<ViewForm> get forms;

  /// tile 形态支持的尺寸，像手机小组件。
  Set<TileSize> get tileSizes;

  /// 只服务横屏或竖屏，放弃强行跨端（007 §二.2）。
  TargetPlatform get targetFormFactor;

  Widget build(BuildContext context, HostContext host, ViewInput input);
}
