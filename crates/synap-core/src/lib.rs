//! 共享原语。不碰磁盘、网络、Lua 和 FFI。
#![forbid(unsafe_code)]

mod block;
mod codec;
mod error;
mod id;
mod key;
mod sync;
pub mod tree;
mod value;

pub use block::{Block, BlockHeader};
pub use codec::BLOCK_ENCODING_VERSION;
pub use error::CoreError;
pub use id::{BlobHash, BlockHash, EntityId, Hlc, ProjNamespace, SchemaId, TraitId};
pub use key::{
    encode_prefix, encode_text_prefix, exclusive_prefix_end, namespace_prefix, split_namespace,
    Direction, IndexKey, KeyComponent, KeyScalar,
};
pub use sync::SyncId;
pub use tree::{
    build, diff, get, hash_node, insert, open_node, range, remove, Change, NodeHash, NodeSink,
    NodeSource, OpenedNode, TreeError,
};
pub use value::{CanonicalValue, VALUE_ENCODING_VERSION};
