//! synap-sync：两份 main 之间差什么。
//!
//! 直连、中继和重连补齐共用 [`Comparison`]。不绑定 tokio，也不认识连接。

mod compare;
mod nodes;

pub use compare::{Comparison, Progress, SyncError, NODE_BATCH};
pub use nodes::MemoryNodes;
pub use synap_core::{open_node, NodeHash, OpenedNode, SyncId};
pub use synap_store::Difference;
