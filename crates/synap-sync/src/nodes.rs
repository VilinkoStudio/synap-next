//! 盲中继自己维护的 `blockset` 树。

use std::collections::HashMap;

use synap_core::{insert, NodeHash, NodeSink, NodeSource, SyncId, TreeError};

/// 内存里的一棵不加密 `blockset` 树。中继用它维护自己的节点。
#[derive(Debug, Default, Clone)]
pub struct MemoryNodes {
    nodes: HashMap<NodeHash, Vec<u8>>,
}

impl MemoryNodes {
    /// 空树。
    pub fn new() -> Self {
        Self::default()
    }

    /// 把一个同步身份插进去，返回新的根。
    pub fn insert_id(
        &mut self,
        root: Option<NodeHash>,
        id: &SyncId,
    ) -> Result<Option<NodeHash>, TreeError> {
        Ok(insert(self, root, id.as_bytes().to_vec(), Vec::new())?.root)
    }

    /// 按哈希取节点编码。没有就是 `None`。
    pub fn get(&self, hash: &NodeHash) -> Option<Vec<u8>> {
        self.nodes.get(hash).cloned()
    }
}

impl NodeSource for MemoryNodes {
    fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError> {
        self.nodes
            .get(hash)
            .cloned()
            .ok_or(TreeError::Missing(*hash))
    }
}

impl NodeSink for MemoryNodes {
    fn hash_key(&self) -> Option<&[u8; 32]> {
        None
    }

    fn store(&mut self, hash: &NodeHash, node: Vec<u8>) -> Result<bool, TreeError> {
        Ok(self.nodes.insert(*hash, node).is_none())
    }
}
