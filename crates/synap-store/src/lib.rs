//! 字节层。
//!
//! 读一条块的顺序从外到内，写的时候反过来：
//! 1. 固定 4096 字节的卷头，在页加密之外。主密钥要么调用方保管，要么明文写在头部。
//! 2. 页槽：[`PageCodec`]，密钥由主密钥派生。
//! 3. `redb` 页。
//! 4. 帧：[`FrameCodec`] 先解 AEAD，再用 `zrip` 解 Zstd。
//!
//! 内容密钥始终独立。换主密钥的存放方式不用重写页。
//!
//! 库的状态是一组 Merkle Search Tree（见 `synap_core::tree`），根记录把几棵树的根
//! 串起来：`main` 是库本身，`draft/<id>` 是草稿。一次提交就是一个 redb 事务。

#![forbid(unsafe_code)]

mod backend;
mod commit;
mod crypto;
mod draft;
pub use crypto::recovery;
mod error;
mod export;
mod gc;
mod heads;
mod nodes;
mod projection;
mod roots;
mod round;
mod sync;
mod tables;
#[cfg(test)]
mod testing;
mod view;
mod volume;
mod writing;

pub use commit::{CommitBatch, CommitReport};
pub use crypto::{
    Created, CryptoError, CryptoHeader, DeviceId, FrameCodec, FrameKind, MasterCustody, MasterKey,
    OpenedFrame, PageCodec, Session, WrappedSecret, CRYPTO_HEADER_VERSION,
};
pub use draft::{
    DraftDep, DraftStep, DraftStepCommit, ProjectionDelta, DRAFT_LIMIT, DRAFT_TTL_MS,
    REPLAY_ROOT_PREFIX,
};
pub use error::StoreError;
pub use export::{export_blocks, import_blocks, ExportStats, ImportStats};
pub use gc::{GcCycle, GcReport, Reachability, SpaceUsage, Usage, GC_PRESSURE, MAIN_HISTORY};
pub use projection::{KeyBound, KeyWindow, ProjChange, ProjPage, ProjRow, ScanDir};
pub use roots::{RootHash, RootRecord, MAIN_ROOT};
pub use round::{
    EntityState, EntityUnit, NamespaceWrite, ProjectionDriver, Watch, WatchEvent, World,
};
pub use sync::Difference;
pub use tables::{BLOCKS, DRAFTS, META, NODES, ROOTS, SYNC_IDS};
pub use view::View;
pub use volume::{CreatedVolume, Volume, VolumeLock};
pub use writing::{WritingEdit, WritingEntry};
