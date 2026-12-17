//! 从上往下比两棵 `blockset` 树：只请求本地没有的节点。
//!
//! 节点哈希不带密钥。子树相同则哈希相同，本地已经存过的节点不再向对端要。
//! 只差一个键时，新写的节点只在从叶子到根的那条路径上。

use std::collections::{HashMap, HashSet};

use synap_core::{
    insert, open_node, NodeHash, NodeSink, NodeSource, OpenedNode, SyncId, TreeError,
};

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

/// 从 `root` 往下，还没放进 `resolved` 的节点哈希。已经解析的内节点继续看孩子。
pub fn unresolved(
    root: Option<NodeHash>,
    resolved: &HashMap<NodeHash, Vec<u8>>,
) -> Result<Vec<NodeHash>, TreeError> {
    let Some(root) = root else {
        return Ok(Vec::new());
    };
    let mut need = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![root];
    while let Some(hash) = stack.pop() {
        if !seen.insert(hash) {
            continue;
        }
        match resolved.get(&hash) {
            None => need.push(hash),
            Some(body) => {
                if let OpenedNode::Internal { children } = open_node(body)? {
                    for (_, child) in children {
                        stack.push(child);
                    }
                }
            }
        }
    }
    need.sort();
    Ok(need)
}

/// `resolved` 已经覆盖整棵树时，收集叶子上的同步身份。
pub fn remote_ids(
    root: Option<NodeHash>,
    resolved: &HashMap<NodeHash, Vec<u8>>,
) -> Result<Vec<SyncId>, TreeError> {
    let Some(root) = root else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::new();
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(hash) = stack.pop() {
        if !seen.insert(hash) {
            continue;
        }
        let body = resolved.get(&hash).ok_or(TreeError::Missing(hash))?;
        match open_node(body)? {
            OpenedNode::Leaf { entries } => {
                for (key, _) in entries {
                    ids.push(sync_id(&key)?);
                }
            }
            OpenedNode::Internal { children } => {
                for (_, child) in children {
                    stack.push(child);
                }
            }
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

fn sync_id(key: &[u8]) -> Result<SyncId, TreeError> {
    let raw: [u8; 32] = key
        .try_into()
        .map_err(|_| TreeError::BadNode("blockset key is not a sync id".into()))?;
    Ok(SyncId::from_bytes(raw))
}
