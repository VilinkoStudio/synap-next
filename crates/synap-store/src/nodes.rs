//! `NODES` 表的读写：按内容寻址存取树节点。
//!
//! 一棵树的节点怎么存、哈希怎么算，是同一个决定（[`Sealing`]）：`blockset` 树
//! 存原文、哈希不带密钥（盲中继要比较）；其余的树走帧管道加密、哈希带密钥。
//! 同一份树算法跑在只读的 [`View`](crate::View) 和提交中的写事务上，所以读写各有一个
//! 具体类型，共用编解码。

use std::collections::{HashMap, HashSet};

use redb::ReadableTable;
use synap_core::{hash_node, open_node, NodeHash, NodeSink, NodeSource, OpenedNode, TreeError};

use crate::crypto::{FrameCodec, FrameKind};
use crate::error::StoreError;
use crate::tables::NODES;

/// 一棵树的节点怎么落盘。
#[derive(Clone)]
pub(crate) enum Sealing {
    /// 原文存放，哈希不带密钥。只给 `blockset` 树用。
    Plain,
    /// 加密存放，哈希带库密钥派生的节点密钥。
    Sealed { codec: FrameCodec, key: [u8; 32] },
}

impl Sealing {
    fn hash_key(&self) -> Option<&[u8; 32]> {
        match self {
            Self::Plain => None,
            Self::Sealed { key, .. } => Some(key),
        }
    }

    fn seal(&self, encoding: Vec<u8>) -> Result<Vec<u8>, TreeError> {
        match self {
            Self::Plain => Ok(encoding),
            Self::Sealed { codec, .. } => codec.seal(FrameKind::Node, &encoding).map_err(bad),
        }
    }

    fn open(&self, stored: Vec<u8>) -> Result<Vec<u8>, TreeError> {
        match self {
            Self::Plain => Ok(stored),
            Self::Sealed { codec, .. } => {
                let opened = codec.open(&stored).map_err(bad)?;
                if opened.kind != FrameKind::Node {
                    return Err(TreeError::BadNode("node frame has wrong kind".to_owned()));
                }
                Ok(opened.plaintext)
            }
        }
    }
}

fn bad(err: impl std::fmt::Display) -> TreeError {
    TreeError::BadNode(err.to_string())
}

/// 两种事务打开的 `NODES` 表读法相同。
fn load<T: ReadableTable<[u8; 32], &'static [u8]>>(
    table: Result<T, redb::TableError>,
    sealing: &Sealing,
    hash: &NodeHash,
) -> Result<Vec<u8>, TreeError> {
    let table = table.map_err(bad)?;
    let stored = table.get(hash.as_bytes()).map_err(bad)?;
    let stored = stored.ok_or(TreeError::Missing(*hash))?.value().to_vec();
    sealing.open(stored)
}

/// 只读事务上的节点源。
pub(crate) struct ReadNodes<'a> {
    txn: &'a redb::ReadTransaction,
    sealing: Sealing,
}

impl<'a> ReadNodes<'a> {
    pub(crate) fn new(txn: &'a redb::ReadTransaction, sealing: Sealing) -> Self {
        Self { txn, sealing }
    }
}

impl NodeSource for ReadNodes<'_> {
    fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError> {
        load(self.txn.open_table(NODES), &self.sealing, hash)
    }
}

/// 写事务上的节点池。
pub(crate) struct WriteNodes<'a> {
    txn: &'a redb::WriteTransaction,
    sealing: Sealing,
}

impl<'a> WriteNodes<'a> {
    pub(crate) fn new(txn: &'a redb::WriteTransaction, sealing: Sealing) -> Self {
        Self { txn, sealing }
    }
}

impl NodeSource for WriteNodes<'_> {
    fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError> {
        load(self.txn.open_table(NODES), &self.sealing, hash)
    }
}

impl WriteNodes<'_> {
    fn contains(&self, hash: &NodeHash) -> Result<bool, TreeError> {
        (|| -> Result<bool, StoreError> {
            let table = self.txn.open_table(NODES)?;
            let present = table.get(hash.as_bytes())?.is_some();
            Ok(present)
        })()
        .map_err(bad)
    }
}

impl NodeSink for WriteNodes<'_> {
    fn hash_key(&self) -> Option<&[u8; 32]> {
        self.sealing.hash_key()
    }

    fn store(&mut self, hash: &NodeHash, node: Vec<u8>) -> Result<bool, TreeError> {
        debug_assert_eq!(*hash, hash_node(&node, self.hash_key()));
        (|| -> Result<bool, StoreError> {
            let mut table = self.txn.open_table(NODES)?;
            if table.get(hash.as_bytes())?.is_some() {
                return Ok(false);
            }
            let frame = self.sealing.seal(node)?;
            table.insert(hash.as_bytes(), frame.as_slice())?;
            Ok(true)
        })()
        .map_err(bad)
    }
}

/// 一次提交里写一棵树的暂存池：节点先留在内存，最后由 [`PendingNodes::flush`]
/// 只把从新根走得到的节点写进 `NODES`。
///
/// 内容寻址让重复写入天然合并；暂存还挡住了被后续操作取代的中间节点——
/// 它们从未进过 redb，直接丢掉。内存里只有当前这棵树的待写节点。
pub(crate) struct PendingNodes<'a> {
    inner: WriteNodes<'a>,
    pending: HashMap<NodeHash, Vec<u8>>,
}

impl<'a> PendingNodes<'a> {
    pub(crate) fn new(txn: &'a redb::WriteTransaction, sealing: Sealing) -> Self {
        Self {
            inner: WriteNodes::new(txn, sealing),
            pending: HashMap::new(),
        }
    }

    /// 只落从 `root` 走得到的待写节点，返回真正新写进表的个数。
    pub(crate) fn flush(mut self, root: Option<NodeHash>) -> Result<usize, TreeError> {
        self.prune(root)?;
        let Self { mut inner, pending } = self;
        let mut stored = 0;
        for (hash, node) in pending {
            if inner.store(&hash, node)? {
                stored += 1;
            }
        }
        Ok(stored)
    }

    /// 丢掉从 `root` 走不到的待写节点。遇到不在暂存里的节点就停：它的整棵子树
    /// 都已经在表里，不可能引用暂存节点（暂存只在 flush 时整棵落盘）。
    fn prune(&mut self, root: Option<NodeHash>) -> Result<(), TreeError> {
        let Some(root) = root else {
            self.pending.clear();
            return Ok(());
        };
        let mut keep = HashSet::new();
        let mut stack = vec![root];
        while let Some(hash) = stack.pop() {
            if !self.pending.contains_key(&hash) || !keep.insert(hash) {
                continue;
            }
            if let OpenedNode::Internal { children } = open_node(&self.pending[&hash])? {
                for (_, child) in children {
                    stack.push(child);
                }
            }
        }
        self.pending.retain(|hash, _| keep.contains(hash));
        Ok(())
    }
}

impl NodeSource for PendingNodes<'_> {
    fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError> {
        match self.pending.get(hash) {
            Some(node) => Ok(node.clone()),
            None => self.inner.load(hash),
        }
    }
}

impl NodeSink for PendingNodes<'_> {
    fn hash_key(&self) -> Option<&[u8; 32]> {
        self.inner.hash_key()
    }

    fn store(&mut self, hash: &NodeHash, node: Vec<u8>) -> Result<bool, TreeError> {
        if self.pending.contains_key(hash) || self.inner.contains(hash)? {
            return Ok(false);
        }
        self.pending.insert(*hash, node);
        Ok(true)
    }
}
