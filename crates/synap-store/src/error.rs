use thiserror::Error;

use crate::crypto::CryptoError;
use crate::roots::RootHash;

#[derive(Debug, Error)]
pub enum StoreError {
    /// 解头部、页槽或帧失败。
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    /// 读写卷文件失败。
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// `redb` 拒绝了这次操作，或页槽解不开。
    #[error(transparent)]
    Database(#[from] redb::Error),
    /// 卷头魔数、长度或页槽边界不合法。
    #[error("corrupt volume")]
    CorruptVolume,
    /// 卷文件上的锁被污染。
    #[error("volume lock poison")]
    Poison,
    /// 规范块解码失败。
    #[error(transparent)]
    Core(#[from] synap_core::CoreError),
    /// 父块还没入库。
    #[error("parent block is missing")]
    MissingParent,
    /// 父块属于另一个实体。
    #[error("parent belongs to another entity")]
    ParentEntity,
    /// 父块的 `schema_id` 和这块不一样。
    #[error("parent schema does not match")]
    SchemaMismatch,
    /// 帧解开之后不是规范块，或者节点解开之后不是合法编码。
    #[error("frame is not a canonical block")]
    BadFrame,
    /// 导出目录里的清单或块文件有误。
    #[error("export file: {0}")]
    Export(String),
    /// 表里的值对不上格式，或引用了不存在的节点。
    #[error("stored value is corrupt")]
    CorruptValue,
    /// 引用的块不在这个根里：`defs` 指向的定义块，或者对端要的块。
    #[error("block is not in this root")]
    MissingBlock,
    /// 内容密钥只能装在还没有块的卷上。
    #[error("content key can only be installed on an empty volume")]
    NotEmpty,
    /// 引用的树节点不存在（删引用先于删节点之前不会出现，出现即库已损坏）。
    #[error("tree node missing: {0}")]
    MissingNode(String),
    /// 提交还没结束，驱动又调用了提交（同一线程重入会把 redb 写事务卡死）。
    #[error("commit re-entered while a commit is open")]
    Reentrant,
    /// 一次提交里同一个投影出现了两次。
    #[error("a commit writes the same projection twice")]
    DuplicateNamespace,
    /// 帧解开之后的内容和声称的同步身份对不上。
    #[error("frame does not match the claimed sync id")]
    SyncMismatch,
    /// 库的布局版本不是本引擎认识的：用明文导出/导入搬运（006 §6.7），不要直接打开。
    #[error("unsupported layout version: {0}")]
    LayoutMismatch(u32),
    /// 投影 worker 失败：提交回滚，下次提交重试。
    #[error("projection worker: {0}")]
    Worker(String),
    /// 名字不在重放临时根的前缀下：不能拿它当临时根删。
    #[error("`{0}` is not a replay root")]
    NotReplayRoot(String),
    /// 提交时期望的根已经不是当前根：先读到新根再试。
    #[error("expected root {expected:?} is not the current root {actual:?}")]
    ExpectedRootMismatch {
        /// 调用方看到的根。
        expected: RootHash,
        /// 提交时库里实际的根；库是空的就没有。
        actual: Option<RootHash>,
    },
    /// 这个 id 没有打开的草稿。
    #[error("draft `{0}` is not open")]
    DraftMissing(String),
    /// 同时打开的草稿到了上限。
    #[error("too many open drafts")]
    TooManyDrafts,
    /// 日志没有这么多步可退。
    #[error("cannot undo {asked} steps from a log of {have}")]
    DraftUndo { asked: u32, have: u32 },
    /// 打开之后 main 的根变了，拒绝直接快进。
    #[error("main moved since this draft was opened")]
    DraftStale,
    /// 日志里有失败的一步，应用前要先退掉。
    #[error("draft has a failed step")]
    DraftFailedStep,
    /// 提交给的根名和这一步草稿自己的根不是同一个。
    #[error("the step does not belong to root `{0}`")]
    DraftRootMismatch(String),
}

impl From<redb::DatabaseError> for StoreError {
    fn from(err: redb::DatabaseError) -> Self {
        Self::Database(err.into())
    }
}

impl From<redb::TransactionError> for StoreError {
    fn from(err: redb::TransactionError) -> Self {
        Self::Database(err.into())
    }
}

impl From<redb::CommitError> for StoreError {
    fn from(err: redb::CommitError) -> Self {
        Self::Database(err.into())
    }
}

impl From<redb::TableError> for StoreError {
    fn from(err: redb::TableError) -> Self {
        Self::Database(err.into())
    }
}

impl From<redb::StorageError> for StoreError {
    fn from(err: redb::StorageError) -> Self {
        Self::Database(err.into())
    }
}
impl From<synap_core::TreeError> for StoreError {
    fn from(err: synap_core::TreeError) -> Self {
        match err {
            synap_core::TreeError::Missing(hash) => Self::MissingNode(format!("{hash:?}")),
            synap_core::TreeError::BadNode(_) => Self::CorruptValue,
        }
    }
}
