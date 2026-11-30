//! 读：[`View`] 绑定一个根，持有一个读事务。在它上面读到的一切都来自同一个根。

use std::ops::Bound;

use redb::{ReadableDatabase, ReadableTable};
use synap_core::{tree, Block, BlockHash, EntityId};

use crate::crypto::{FrameCodec, FrameKind};
use crate::error::StoreError;
use crate::heads::decode_heads;
use crate::nodes::{ReadNodes, Sealing};
use crate::roots::{load_root, RootHash, RootRecord};
use crate::tables::{BLOCKS, ROOTS};
use crate::volume::Volume;

/// 绑定到一个根的一致性读视图。自己持有读事务，用完就扔。
pub struct View {
    pub(crate) txn: redb::ReadTransaction,
    pub(crate) record: RootRecord,
    pub(crate) codec: FrameCodec,
    pub(crate) sealing: Sealing,
}

impl View {
    /// 这个视图绑定的根记录。
    pub fn record(&self) -> &RootRecord {
        &self.record
    }

    /// 这个视图绑定的根。
    pub fn root(&self) -> RootHash {
        self.record.hash()
    }

    /// 加密存放的那几棵树（`heads`、`defs`、投影）的节点源。
    pub(crate) fn sealed_nodes(&self) -> ReadNodes<'_> {
        ReadNodes::new(&self.txn, self.sealing.clone())
    }

    /// 按内容哈希取块。没有则是 `None`。块表是所有根共用的，取到不代表它在这个根里。
    pub fn block(&self, hash: &BlockHash) -> Result<Option<Block>, StoreError> {
        let table = self.txn.open_table(BLOCKS)?;
        let Some(guard) = table.get(hash.as_bytes())? else {
            return Ok(None);
        };
        let block = open_block(&self.codec, guard.value())?;
        if block.hash()? != *hash {
            return Err(StoreError::CorruptValue);
        }
        Ok(Some(block))
    }

    /// 实体在这个根上的头。没有这个实体时是空列表。
    pub fn heads(&self, entity: &EntityId) -> Result<Vec<BlockHash>, StoreError> {
        let encoded = tree::get(&self.sealed_nodes(), self.record.heads, entity.as_bytes())?;
        encoded.as_deref().map_or(Ok(Vec::new()), decode_heads)
    }

    /// 这个根上的全部实体，按字节序。
    pub fn entities(&self) -> Result<Vec<EntityId>, StoreError> {
        let pairs = everything(&self.sealed_nodes(), self.record.heads)?;
        pairs.into_iter().map(|(key, _)| entity_key(&key)).collect()
    }

    /// 这个根上生效的定义：`(定义键, 定义块哈希)`，按键排序。键的含义由运行时决定。
    pub fn defs(&self) -> Result<Vec<(Vec<u8>, BlockHash)>, StoreError> {
        let pairs = everything(&self.sealed_nodes(), self.record.defs)?;
        pairs
            .into_iter()
            .map(|(key, value)| Ok((key, block_hash(&value)?)))
            .collect()
    }
}

impl Volume {
    /// 打开一个根的一致性视图。这个名字还没有根时，视图是空库。
    pub fn view(&self, root_name: &str) -> Result<View, StoreError> {
        let txn = self.database().begin_read()?;
        let record = load_root(&txn.open_table(ROOTS)?, root_name)?
            .map_or_else(RootRecord::empty, |(record, _)| record);
        Ok(View {
            txn,
            record,
            codec: self.frame_codec(),
            sealing: self.sealing(),
        })
    }

    /// 一个名字当前的根。还没提交过是 `None`。
    pub fn root(&self, root_name: &str) -> Result<Option<RootHash>, StoreError> {
        let txn = self.database().begin_read()?;
        Ok(load_root(&txn.open_table(ROOTS)?, root_name)?.map(|(_, hash)| hash))
    }
}

/// 整棵树的全部条目。
pub(crate) fn everything(
    source: &impl synap_core::NodeSource,
    root: Option<synap_core::NodeHash>,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>, StoreError> {
    Ok(tree::range(
        source,
        root,
        Bound::Unbounded,
        Bound::Unbounded,
        false,
        usize::MAX,
    )?)
}

pub(crate) fn entity_key(key: &[u8]) -> Result<EntityId, StoreError> {
    let raw: [u8; 16] = key.try_into().map_err(|_| StoreError::CorruptValue)?;
    EntityId::try_from_bytes(raw).map_err(|_| StoreError::CorruptValue)
}

pub(crate) fn block_hash(bytes: &[u8]) -> Result<BlockHash, StoreError> {
    let raw: [u8; 32] = bytes.try_into().map_err(|_| StoreError::CorruptValue)?;
    Ok(BlockHash::from_bytes(raw))
}

/// 解开一个块帧。
pub(crate) fn open_block(codec: &FrameCodec, frame: &[u8]) -> Result<Block, StoreError> {
    let opened = codec.open(frame)?;
    if opened.kind != FrameKind::Block {
        return Err(StoreError::BadFrame);
    }
    Block::from_canonical_bytes(&opened.plaintext).map_err(|_| StoreError::BadFrame)
}
