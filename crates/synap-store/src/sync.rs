//! 同步层要的读写：一律以 main 的 `blockset` 树为准。草稿里的块不在这棵树上，
//! 所以永远不会被发出去。
//!
//! 对账比较这棵树的节点。节点不加密，对端按哈希来取；缺的块再按 `SyncId` 取帧。

use redb::ReadableTable;
use synap_core::{tree, Block, BlockHash, NodeHash, NodeSource, SyncId};

use crate::commit::CommitBatch;
use crate::error::StoreError;
use crate::nodes::{ReadNodes, Sealing};
use crate::roots::MAIN_ROOT;
use crate::tables::{BLOCKS, SYNC_IDS};
use crate::view::everything;
use crate::volume::Volume;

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
