//! 盲存储：`SyncId -> 密文帧`，外加一棵不加密的 `blockset` 树。中继不解密、不校验内容。
//!
//! * `MemoryRelayStore`：开箱即用，重启丢集合（并集幂等，客户端下次对账重推）。
//! * `RedisRelayStore`：帧仍按键存放；每次写入后按身份集合重算树，节点和根一起写回。
//! * [`RelayBackend`]：HTTP/WS 层只认这个枚举，加后端不用改上层。

use std::collections::BTreeSet;

use synap_sync::NodeHash;
use synap_sync::{MemoryNodes, SyncId};

/// 中继存储后端。异步是为 Redis 留的；内存实现直接返回。
///
/// 只在进程内按枚举分发（见 [`RelayBackend`]），不做 `dyn RelayStore`，
/// 所以不需要给返回的 Future 加 `Send` 约束。
#[allow(async_fn_in_trait)]
pub trait RelayStore: Send + Sync + 'static {
    async fn put(&mut self, id: SyncId, frame: Vec<u8>);
    async fn get(&self, id: &SyncId) -> Option<Vec<u8>>;
    /// `blockset` 根。还没有帧时是 `None`。
    async fn root(&self) -> Option<NodeHash>;
    /// 一个 `blockset` 节点的编码。
    async fn node(&self, hash: &NodeHash) -> Option<Vec<u8>>;
    /// 全部同步身份。
    async fn ids(&self) -> Vec<SyncId>;
    async fn total_bytes(&self) -> u64;
    async fn batch_get(&self, ids: &[SyncId]) -> Vec<(SyncId, Vec<u8>)> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(frame) = self.get(id).await {
                out.push((*id, frame));
            }
        }
        out
    }
    /// 存活探针：内存恒 ok，Redis 发 PING。
    async fn health(&self) -> Result<String, String> {
        Ok("ok".to_string())
    }
}

/// 内存实现：单测、本地开发、单机部署用。
#[derive(Debug, Default)]
pub struct MemoryRelayStore {
    frames: std::collections::HashMap<SyncId, Vec<u8>>,
    ids: BTreeSet<SyncId>,
    nodes: MemoryNodes,
    root: Option<NodeHash>,
    bytes: u64,
}

impl MemoryRelayStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

impl RelayStore for MemoryRelayStore {
    async fn put(&mut self, id: SyncId, frame: Vec<u8>) {
        if let Some(old) = self.frames.insert(id, frame) {
            self.bytes -= old.len() as u64;
        }
        self.bytes += self.frames.get(&id).map(Vec::len).unwrap_or(0) as u64;
        if self.ids.insert(id) {
            self.root = self
                .nodes
                .insert_id(self.root, &id)
                .expect("blockset insert");
        }
    }

    async fn get(&self, id: &SyncId) -> Option<Vec<u8>> {
        self.frames.get(id).cloned()
    }

    async fn root(&self) -> Option<NodeHash> {
        self.root
    }

    async fn node(&self, hash: &NodeHash) -> Option<Vec<u8>> {
        self.nodes.get(hash)
    }

    async fn ids(&self) -> Vec<SyncId> {
        self.ids.iter().copied().collect()
    }

    async fn total_bytes(&self) -> u64 {
        self.bytes
    }
}

/// Redis 实现：多实例共享同一后端时共用一套帧和同一棵树。
pub struct RedisRelayStore {
    mgr: redis::aio::ConnectionManager,
    prefix: String,
}

impl RedisRelayStore {
    pub async fn connect(url: &str, prefix: String) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(url)?;
        let mgr = client.get_connection_manager().await?;
        Ok(Self { mgr, prefix })
    }

    fn frame_key(&self, id: &SyncId) -> String {
        format!("{}:frame:{}", self.prefix, hex::encode(id.as_bytes()))
    }

    fn ids_key(&self) -> String {
        format!("{}:ids", self.prefix)
    }

    fn bytes_key(&self) -> String {
        format!("{}:bytes", self.prefix)
    }

    fn root_key(&self) -> String {
        format!("{}:root", self.prefix)
    }

    fn node_key(&self, hash: &NodeHash) -> String {
        format!("{}:node:{}", self.prefix, hex::encode(hash.as_bytes()))
    }

    async fn members(&self) -> Vec<SyncId> {
        let mut conn = self.mgr.clone();
        let members: Vec<String> = redis::cmd("SMEMBERS")
            .arg(self.ids_key())
            .query_async(&mut conn)
            .await
            .unwrap_or_default();
        let mut ids = Vec::new();
        for member in members {
            if let Ok(raw) = hex::decode(&member) {
                if let Ok(arr) = <[u8; 32]>::try_from(raw) {
                    ids.push(SyncId::from_bytes(arr));
                }
            }
        }
        ids.sort();
        ids
    }

    /// 身份集合决定树的形状。重算后把新节点和根写回去；旧节点留着无害。
    async fn rebuild(&self, ids: &[SyncId]) {
        let mut nodes = MemoryNodes::new();
        let mut root = None;
        for id in ids {
            match nodes.insert_id(root, id) {
                Ok(next) => root = next,
                Err(_) => return,
            }
        }
        let mut conn = self.mgr.clone();
        if let Some(hash) = root {
            let mut pending = vec![hash];
            let mut seen = BTreeSet::new();
            while let Some(hash) = pending.pop() {
                if !seen.insert(hash) {
                    continue;
                }
                let Some(body) = nodes.get(&hash) else {
                    continue;
                };
                if redis::cmd("SET")
                    .arg(self.node_key(&hash))
                    .arg(body.as_slice())
                    .query_async::<()>(&mut conn)
                    .await
                    .is_err()
                {
                    return;
                }
                if let Ok(synap_sync::OpenedNode::Internal { children }) =
                    synap_sync::open_node(&body)
                {
                    for (_, child) in children {
                        pending.push(child);
                    }
                }
            }
        }
        // Publish only after the nodes exist. Since this set only grows, its
        // cardinality tells us if another relay instance has added more IDs
        // since we read the snapshot; an older rebuild must not replace it.
        let publish = redis::Script::new(
            "if redis.call('SCARD', KEYS[1]) == tonumber(ARGV[1]) then              return redis.call('SET', KEYS[2], ARGV[2]) end",
        );
        let root_hex = root
            .map(|hash| hex::encode(hash.as_bytes()))
            .unwrap_or_default();
        let _: redis::RedisResult<Option<String>> = publish
            .key(self.ids_key())
            .key(self.root_key())
            .arg(ids.len())
            .arg(root_hex)
            .invoke_async(&mut conn)
            .await;
    }
}

impl RelayStore for RedisRelayStore {
    async fn put(&mut self, id: SyncId, frame: Vec<u8>) {
        let script = redis::Script::new(
            r#"
            local old = redis.call('GET', KEYS[1])
            redis.call('SET', KEYS[1], ARGV[2])
            redis.call('SADD', KEYS[2], ARGV[1])
            local newlen = string.len(ARGV[2])
            if old then
                redis.call('INCRBY', KEYS[3], newlen - string.len(old))
            else
                redis.call('INCRBY', KEYS[3], newlen)
            end
            return 1
            "#,
        );
        let id_hex = hex::encode(id.as_bytes());
        let mut conn = self.mgr.clone();
        let _: () = script
            .key(self.frame_key(&id))
            .key(self.ids_key())
            .key(self.bytes_key())
            .arg(id_hex)
            .arg(frame)
            .invoke_async(&mut conn)
            .await
            .unwrap_or(());
        let ids = self.members().await;
        self.rebuild(&ids).await;
    }

    async fn get(&self, id: &SyncId) -> Option<Vec<u8>> {
        let mut conn = self.mgr.clone();
        redis::cmd("GET")
            .arg(self.frame_key(id))
            .query_async(&mut conn)
            .await
            .unwrap_or(None)
    }

    async fn batch_get(&self, ids: &[SyncId]) -> Vec<(SyncId, Vec<u8>)> {
        if ids.is_empty() {
            return Vec::new();
        }
        let keys: Vec<String> = ids.iter().map(|id| self.frame_key(id)).collect();
        let mut conn = self.mgr.clone();
        let frames: Vec<Option<Vec<u8>>> = redis::cmd("MGET")
            .arg(keys)
            .query_async(&mut conn)
            .await
            .unwrap_or_default();
        ids.iter()
            .zip(frames)
            .filter_map(|(id, frame)| frame.map(|raw| (*id, raw)))
            .collect()
    }

    async fn root(&self) -> Option<NodeHash> {
        let mut conn = self.mgr.clone();
        let text: Option<String> = redis::cmd("GET")
            .arg(self.root_key())
            .query_async(&mut conn)
            .await
            .unwrap_or(None);
        let text = text?;
        if text.len() != 64 {
            return None;
        }
        let raw = hex::decode(text).ok()?;
        let raw: [u8; 32] = raw.try_into().ok()?;
        Some(NodeHash::from_bytes(raw))
    }

    async fn node(&self, hash: &NodeHash) -> Option<Vec<u8>> {
        let mut conn = self.mgr.clone();
        redis::cmd("GET")
            .arg(self.node_key(hash))
            .query_async(&mut conn)
            .await
            .unwrap_or(None)
    }

    async fn ids(&self) -> Vec<SyncId> {
        self.members().await
    }

    async fn total_bytes(&self) -> u64 {
        let mut conn = self.mgr.clone();
        redis::cmd("GET")
            .arg(self.bytes_key())
            .query_async(&mut conn)
            .await
            .unwrap_or(None)
            .unwrap_or(0)
    }

    async fn health(&self) -> Result<String, String> {
        let mut conn = self.mgr.clone();
        redis::cmd("PING")
            .query_async::<String>(&mut conn)
            .await
            .map_err(|err| err.to_string())
    }
}

/// HTTP/WS 层只认这个枚举：加新后端只添变体。
pub enum RelayBackend {
    Memory(MemoryRelayStore),
    Redis(RedisRelayStore),
}

impl RelayBackend {
    pub fn memory() -> Self {
        Self::Memory(MemoryRelayStore::new())
    }

    pub async fn redis(url: &str, prefix: String) -> Result<Self, redis::RedisError> {
        Ok(Self::Redis(RedisRelayStore::connect(url, prefix).await?))
    }

    pub fn backend_name(&self) -> &'static str {
        match self {
            Self::Memory(_) => "memory",
            Self::Redis(_) => "redis",
        }
    }

    pub async fn frame_count(&self) -> usize {
        self.ids().await.len()
    }
}

impl RelayStore for RelayBackend {
    async fn put(&mut self, id: SyncId, frame: Vec<u8>) {
        match self {
            Self::Memory(store) => store.put(id, frame).await,
            Self::Redis(store) => store.put(id, frame).await,
        }
    }

    async fn get(&self, id: &SyncId) -> Option<Vec<u8>> {
        match self {
            Self::Memory(store) => store.get(id).await,
            Self::Redis(store) => store.get(id).await,
        }
    }

    async fn root(&self) -> Option<NodeHash> {
        match self {
            Self::Memory(store) => store.root().await,
            Self::Redis(store) => store.root().await,
        }
    }

    async fn node(&self, hash: &NodeHash) -> Option<Vec<u8>> {
        match self {
            Self::Memory(store) => store.node(hash).await,
            Self::Redis(store) => store.node(hash).await,
        }
    }

    async fn ids(&self) -> Vec<SyncId> {
        match self {
            Self::Memory(store) => store.ids().await,
            Self::Redis(store) => store.ids().await,
        }
    }

    async fn total_bytes(&self) -> u64 {
        match self {
            Self::Memory(store) => store.total_bytes().await,
            Self::Redis(store) => store.total_bytes().await,
        }
    }

    async fn batch_get(&self, ids: &[SyncId]) -> Vec<(SyncId, Vec<u8>)> {
        match self {
            Self::Memory(store) => store.batch_get(ids).await,
            Self::Redis(store) => store.batch_get(ids).await,
        }
    }

    async fn health(&self) -> Result<String, String> {
        match self {
            Self::Memory(store) => store.health().await,
            Self::Redis(store) => store.health().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> SyncId {
        SyncId::from_bytes({
            let mut raw = [0u8; 32];
            raw[0] = n;
            raw
        })
    }

    #[tokio::test]
    async fn put_is_idempotent_and_root_tracks() {
        let mut store = MemoryRelayStore::new();
        store.put(id(1), b"frame1".to_vec()).await;
        store.put(id(1), b"frame1".to_vec()).await;
        assert_eq!(store.len(), 1);
        assert_eq!(store.total_bytes().await, 6);
        assert_eq!(store.get(&id(1)).await, Some(b"frame1".to_vec()));
        assert!(store.root().await.is_some());
        let root = store.root().await.unwrap();
        assert!(store.node(&root).await.is_some());
    }

    #[tokio::test]
    async fn same_ids_share_a_root() {
        let mut left = MemoryRelayStore::new();
        let mut right = MemoryRelayStore::new();
        left.put(id(1), b"a".to_vec()).await;
        right.put(id(1), b"b".to_vec()).await;
        left.put(id(2), b"c".to_vec()).await;
        right.put(id(2), b"d".to_vec()).await;
        assert_eq!(left.root().await, right.root().await);
    }
}
