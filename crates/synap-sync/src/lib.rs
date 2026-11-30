//! synap-sync：同步的一轮对账。
//!
//! 两边比较 main 的 `blockset` 树。根相同就已经一致；不同就从上往下要节点，
//! 只进入本地没有的子树，最后交换缺的帧。不绑定 tokio。

mod exchange;
mod walk;

pub use exchange::{sync_with, SyncEndpoint, SyncError, SyncReport, VolumeEndpoint};
pub use synap_core::{open_node, NodeHash, OpenedNode, SyncId};
pub use walk::{remote_ids, unresolved, MemoryNodes};
