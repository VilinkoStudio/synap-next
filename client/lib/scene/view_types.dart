/// 宿主共享的视图类型：四档空间密度 × 八槽卡框槽位（012）。
///
/// 从已删除的演示态 `scene_model.dart` 保留下来的唯一公共部分：
/// 真实链路（`live_host_views`、`host_containers`、`synap_frame`、
/// `declarative_view`、`view_matcher`）只依赖这两个枚举，
/// 不再依赖任何演示实体或场景描述。
enum Density { chip, row, card, page }

/// 012 §二.2 八槽卡框 + `root` 整卡接管。
enum ViewSlot { root, lead, title, meta, body, media, figures, trail, children }
