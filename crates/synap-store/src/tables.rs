//! 六张固定表，加一张用到才建的工作稿表。块是真相（内容寻址、只增不改）；状态是树（节点只增不改，根记录串起来）。
//!
//! * `blocks`：`BlockHash -> 密封帧`。数据块、定义块、Blob，全部内容寻址，和过去相同。
//! * `nodes`：节点哈希 `-> 节点帧`。树的节点，只增不改，内容相同只存一份。
//!   `blockset` 树的节点存原文（不加密，盲中继要比较）；其余树的节点走帧管道加密。
//! * `roots`：名字 `-> 根记录`。`main` 是库本身，`draft/<id>` 是草稿。
//! * `drafts`：草稿的操作日志。本机状态，不进树，不同步（阶段 4 填充）。
//! * `writings`：还没正式保存的写作。本机状态，不进树，不同步，见 `writing` 模块。
//! * `sync_ids`：`SyncId -> BlockHash`。只增的辅助索引，凭对端给的 `SyncId` 找到块。
//! * `meta`：布局版本等少量本机状态。键用带前缀的字节串，避开已删除的旧单字节标签。

use redb::TableDefinition;

/// 块哈希 → 密封帧。
pub const BLOCKS: TableDefinition<[u8; 32], &[u8]> = TableDefinition::new("blocks");

/// 节点哈希 → 节点帧（`blockset` 树的是原文，其余的是加密帧）。
pub const NODES: TableDefinition<[u8; 32], &[u8]> = TableDefinition::new("nodes");

/// 根名字 → 根记录（定长编码，见 `roots` 模块）。
pub const ROOTS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("roots");

/// 草稿 id → 操作日志（阶段 4 填充）。
pub const DRAFTS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("drafts");

/// 工作稿 → 当前内容。第一次写时才建，旧库没有它也照常打开，所以不占布局版本。
pub const WRITINGS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("writings");

/// 同步身份 → 块哈希。只增的辅助索引。
pub const SYNC_IDS: TableDefinition<[u8; 32], [u8; 32]> = TableDefinition::new("sync_ids");

/// 库内少量本机状态。`meta` 表的键都是带前缀的字节串。
pub const META: TableDefinition<&[u8], &[u8]> = TableDefinition::new("meta");

/// `META` 里记布局版本的键。值是 `u32` 小端。
pub const LAYOUT_KEY: &[u8] = b"synap.layout.v1";

/// 当前布局版本。改表结构或根记录编码时加一，旧库直接拒绝（原型期不做格式迁移，
/// 用明文导出/导入搬运，见 006 §6.7）。
pub const LAYOUT_VERSION: u32 = 1;
