import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../backend/synap_backend.dart';
import '../design/markdown/markdown_view.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart'
    show formatTime, isHlc, isTypedRef, refIdOf;
import 'view_types.dart';
import 'host_containers.dart';
import 'view_matcher.dart';

part 'declarative/actions.dart';
part 'declarative/expr.dart';
part 'declarative/nodes.dart';
part 'declarative/nodes_inputs.dart';
part 'declarative/nodes_widgets.dart';
part 'declarative/page_tabs.dart';
part 'declarative/slot.dart';
part 'declarative/style.dart';

/// 解释器运行期绑定的数据：实体 Trait 值 + 投影覆盖行 + 视图参数。
class ViewData {
  const ViewData({
    this.entityId,
    this.isCurrent,
    this.beforeCall,
    this.afterCall,
    this.row,
    this.traits = const <String, dynamic>{},
    this.params = const <String, dynamic>{},
  });

  final String? entityId;

  /// 宿主是否还显示着发出操作时的那份库。对话框会比渲染它的视图活得久，
  /// 提交前要再问一次。
  final bool Function()? isCurrent;

  /// 投影行写入前按当前目标复核，不能从所属页面继承权限。
  final Future<void> Function(String trait, String method)? beforeCall;

  /// 详情页写入成功后重读快照；投影行由窗口订阅更新。
  final Future<void> Function()? afterCall;
  final Map<String, dynamic>? row;

  /// 完整 Trait ID → 实例成功抽取或投影明确覆盖的值。
  final Map<String, dynamic> traits;
  final Map<String, dynamic> params;
}

/// 012 §六 声明式 `view` 的纯 Flutter 薄解释器。
///
/// 只认冻结契约里的 `ui.*` 节点，不执行任何脚本；所有视觉都走
/// [SynapKit] + [SynapTokens]，因此天然适配五套 [PlatformStyle]，
/// 不出现裸像素、裸色值与平台分支。
class DeclarativeViewRenderer extends StatefulWidget {
  const DeclarativeViewRenderer({
    super.key,
    required this.backend,
    required this.ast,
    required this.data,
    required this.density,
    this.catalog,
    this.onOpenEntity,
    this.onEmbed,
    this.onContainer,
    this.depth = 0,
    this.maxDepth = 6,
  });

  final SynapBackend backend;
  final Map<String, dynamic> ast;
  final ViewData data;
  final Density density;
  final Map<String, dynamic>? catalog;
  final ValueChanged<String>? onOpenEntity;
  final Widget Function(String ref, Density density)? onEmbed;
  final Widget Function(
    String projection,
    String? lens,
    Density itemDensity,
    List<Object?>? prefix,
  )?
  onContainer;

  /// 当前递归深度（`embed` / `container` 每进入一层 +1）。
  final int depth;

  /// 最大递归深度：防循环引用把渲染线程拖死。
  final int maxDepth;

  @override
  State<DeclarativeViewRenderer> createState() =>
      _DeclarativeViewRendererState();
}
