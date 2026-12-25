//! synap-sync：两份 main 之间差什么。
//!
//! 直连、中继和重连补齐共用 [`Comparison`]；直连会话用 [`Ledger`] 记住对端已经
//! 证明拥有什么。不绑定 tokio，也不认识连接。

mod compare;
mod ledger;
mod nodes;

pub use compare::{Comparison, Progress, SyncError, NODE_BATCH};
pub use ledger::{Ledger, Plan, Root, Word};
pub use nodes::MemoryNodes;
pub use synap_core::{open_node, NodeHash, OpenedNode, SyncId};
pub use synap_store::Difference;
