//! 同步层要的读写：一律以 main 的 `blockset` 树为准。草稿里的块不在这棵树上，
//! 所以永远不会被发出去。
//!
//! 对账比较这棵树的节点。节点不加密，对端按哈希来取；缺的块再按 `SyncId` 取帧。

use std::collections::HashMap;

use redb::ReadableTable;
use synap_core::{
    open_node, tree, Block, BlockHash, NodeHash, NodeSource, OpenedNode, SyncId, TreeError,
};

use crate::commit::CommitBatch;
use crate::error::StoreError;
use crate::nodes::{ReadNodes, Sealing};
use crate::roots::MAIN_ROOT;
use crate::tables::{BLOCKS, SYNC_IDS};
use crate::view::everything;
use crate::volume::Volume;

/// 对端和本地 main 各多出哪些身份，按字节序。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Difference {
    /// 比较时 main 的根。
    pub main: Option<NodeHash>,
    /// 对端有，本地没有。
    pub missing: Vec<SyncId>,
    /// 本地有，对端没有。
    pub surplus: Vec<SyncId>,
}

/// 本地节点之上叠一批刚从对端取来、还没有落盘的节点。
struct Overlay<'a> {
    local: ReadNodes<'a>,
    fetched: &'a HashMap<NodeHash, Vec<u8>>,
}

impl NodeSource for Overlay<'_> {
    fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError> {
        match self.fetched.get(hash) {
            Some(body) => Ok(body.clone()),
            None => self.local.load(hash),
        }
    }
}

impl Volume {
    /// main 的 `blockset` 根。还没有块时是 `None`。
    pub fn blockset_root(&self) -> Result<Option<NodeHash>, StoreError> {
        Ok(self.view(MAIN_ROOT)?.record().blockset)
    }

    /// 按哈希取一个 `blockset` 节点的编码。没有就是 `None`。
    pub fn blockset_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>, StoreError> {
        let view = self.view(MAIN_ROOT)?;
        let nodes = ReadNodes::new(&view.txn, Sealing::Plain);
        match nodes.load(hash) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(synap_core::TreeError::Missing(_)) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// 对端这批节点的孩子里，main 还没有整棵拥有的那些。
    ///
    /// 不能只看节点表里有没有同一个哈希：草稿和旧根的节点也在那张表里。
    pub fn blockset_unknown(
        &self,
        nodes: &[(NodeHash, Vec<u8>)],
    ) -> Result<Vec<NodeHash>, StoreError> {
        let view = self.view(MAIN_ROOT)?;
        let local = ReadNodes::new(&view.txn, Sealing::Plain);
        let mut unknown = Vec::new();
        for (_, body) in nodes {
            let OpenedNode::Internal { children } = open_node(body)? else {
                continue;
            };
            for (first, child) in children {
                if !tree::holds(&local, view.record().blockset, &first, &child)? {
                    unknown.push(child);
                }
            }
        }
        Ok(unknown)
    }

    /// 对端的树和 main 差在哪里。`fetched` 要盖住对端树上 main 没有的节点。
    pub fn blockset_diff(
        &self,
        remote: Option<NodeHash>,
        fetched: &HashMap<NodeHash, Vec<u8>>,
    ) -> Result<Difference, StoreError> {
        let view = self.view(MAIN_ROOT)?;
        let nodes = Overlay {
            local: ReadNodes::new(&view.txn, Sealing::Plain),
            fetched,
        };
        let mut difference = Difference {
            main: view.record().blockset,
            ..Difference::default()
        };
        for change in tree::diff(&nodes, remote, view.record().blockset)? {
            let id = sync_id(&change.key)?;
            if change.after.is_none() {
                difference.missing.push(id);
            } else if change.before.is_none() {
                difference.surplus.push(id);
            }
        }
        Ok(difference)
    }

    /// 从 `base` 到现在 main 多了哪些身份。`base` 的节点已经被回收时是 `None`，
    /// 调用方改为向对端比较。
    pub fn blockset_since(
        &self,
        base: Option<NodeHash>,
    ) -> Result<Option<Vec<SyncId>>, StoreError> {
        match self.blockset_diff(base, &HashMap::new()) {
            Ok(difference) => Ok(Some(difference.surplus)),
            Err(StoreError::MissingNode(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// 这些身份里 main 还没有的，保持原来的次序。
    pub fn blockset_lacks(&self, ids: &[SyncId]) -> Result<Vec<SyncId>, StoreError> {
        let view = self.view(MAIN_ROOT)?;
        let nodes = ReadNodes::new(&view.txn, Sealing::Plain);
        let mut lacks = Vec::new();
        for id in ids {
            if tree::get(&nodes, view.record().blockset, id.as_bytes())?.is_none() {
                lacks.push(*id);
            }
        }
        Ok(lacks)
    }

    /// main 的全部同步身份，按字节序。
    pub fn blockset_ids(&self) -> Result<Vec<SyncId>, StoreError> {
        let view = self.view(MAIN_ROOT)?;
        let nodes = ReadNodes::new(&view.txn, Sealing::Plain);
        let pairs = everything(&nodes, view.record().blockset)?;
        pairs.into_iter().map(|(key, _)| sync_id(&key)).collect()
    }

    /// 按同步身份取出 main 里的块帧，原样发给对端。
    pub fn sync_frames(&self, ids: &[SyncId]) -> Result<Vec<(SyncId, Vec<u8>)>, StoreError> {
        let view = self.view(MAIN_ROOT)?;
        let nodes = ReadNodes::new(&view.txn, Sealing::Plain);
        let sync_ids = view.txn.open_table(SYNC_IDS)?;
        let blocks = view.txn.open_table(BLOCKS)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if tree::get(&nodes, view.record().blockset, id.as_bytes())?.is_none() {
                return Err(StoreError::MissingBlock);
            }
            let hash = sync_ids
                .get(id.as_bytes())?
                .ok_or(StoreError::CorruptValue)?
                .value();
            let frame = blocks
                .get(BlockHash::from_bytes(hash).as_bytes())?
                .ok_or(StoreError::CorruptValue)?;
            out.push((*id, frame.value().to_vec()));
        }
        Ok(out)
    }

    /// 把对端的帧解成块：逐帧解密、重算哈希、核对同步身份。任何一帧不对就整批拒绝。
    pub fn decode_frames(&self, frames: &[(SyncId, Vec<u8>)]) -> Result<Vec<Block>, StoreError> {
        let codec = self.frame_codec();
        let sync_key = self.sync_key();
        let mut blocks = Vec::with_capacity(frames.len());
        for (id, frame) in frames {
            let block = crate::view::open_block(&codec, frame)?;
            if SyncId::derive(&block.hash()?, &sync_key) != *id {
                return Err(StoreError::SyncMismatch);
            }
            blocks.push(block);
        }
        Ok(blocks)
    }

    /// 收对端的块：逐帧解密、重算哈希、核对同步身份，全对上了一次提交进 main。
    /// 批内乱序由提交自己排；引用了批外没有的父块时整批回滚，下次对账再补。
    /// 返回这一批里 main 原来没有的块数加上已经有的块数。
    pub fn ingest_frames(&self, frames: &[(SyncId, Vec<u8>)]) -> Result<usize, StoreError> {
        let blocks = self.decode_frames(frames)?;
        self.ingest_blocks(blocks, Vec::new())
    }

    /// 把已经解开的块和 `defs` 变更一次提交进 main。`defs` 里指向的块必须在本批或根里。
    /// 返回这一批里 main 原来没有的块数加上已经有的块数。
    pub fn ingest_blocks(
        &self,
        blocks: Vec<Block>,
        defs: Vec<(Vec<u8>, Option<BlockHash>)>,
    ) -> Result<usize, StoreError> {
        let report = self.commit(MAIN_ROOT, None, CommitBatch { blocks, defs })?;
        Ok(report.accepted + report.skipped)
    }
}

fn sync_id(key: &[u8]) -> Result<SyncId, StoreError> {
    let raw: [u8; 32] = key.try_into().map_err(|_| StoreError::CorruptValue)?;
    Ok(SyncId::from_bytes(raw))
}
