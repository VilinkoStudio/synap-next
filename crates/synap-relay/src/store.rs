//! 盲存储：`SyncId -> 密文帧`，外加一棵不加密的 `blockset` 树。中继不解密、不校验内容。
//!
//! * `MemoryRelayStore`：开箱即用，重启丢集合（并集幂等，客户端下次对账重推）。
//! * `RedisRelayStore`：帧按键存放，树节点先写、根最后写，读到根就一定读得到整棵树。
//! * [`RelayBackend`]：HTTP/WS 层只认这个枚举，加后端不用改上层。
//!
//! 后端出错时一律返回 [`Unavailable`]。读失败不能当成「没有」：客户端会以为中继
//! 是空的，把整个库重推一遍；写失败更不能记成收下。

use std::collections::{BTreeSet, HashSet};

use synap_sync::NodeHash;
use synap_sync::{MemoryNodes, SyncId};

/// 后端这次没有做成。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("relay storage unavailable: {0}")]
pub struct Unavailable(String);

impl From<redis::RedisError> for Unavailable {
    fn from(err: redis::RedisError) -> Self {
        Self(err.to_string())
    }
}

pub type Stored<T> = Result<T, Unavailable>;

/// 中继存储后端。异步是为 Redis 留的；内存实现直接返回。
///
/// 只在进程内按枚举分发（见 [`RelayBackend`]），不做 `dyn RelayStore`，
/// 所以不需要给返回的 Future 加 `Send` 约束。
#[allow(async_fn_in_trait)]
pub trait RelayStore: Send + Sync + 'static {
    /// 整批收下。返回 `Ok` 时帧和包含它们的根都已经写进后端。
    async fn put(&mut self, frames: Vec<(SyncId, Vec<u8>)>) -> Stored<()>;
    /// 找得到的那些帧。
    async fn get(&self, ids: &[SyncId]) -> Stored<Vec<(SyncId, Vec<u8>)>>;
    /// `blockset` 根。还没有帧时是 `None`。
    async fn root(&self) -> Stored<Option<NodeHash>>;
    /// 一个 `blockset` 节点的编码。
    async fn node(&self, hash: &NodeHash) -> Stored<Option<Vec<u8>>>;
    /// 全部同步身份。
    async fn ids(&self) -> Stored<Vec<SyncId>>;
    async fn total_bytes(&self) -> Stored<u64>;
    /// 中继重启后这些帧还在不在。`None` 是不知道，不替用户猜。
    fn durable(&self) -> Option<bool>;
    /// 存活探针：内存恒 ok，Redis 发 PING。
    async fn health(&self) -> Stored<()> {
        Ok(())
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
    async fn put(&mut self, frames: Vec<(SyncId, Vec<u8>)>) -> Stored<()> {
        for (id, frame) in frames {
            self.bytes += frame.len() as u64;
            if let Some(old) = self.frames.insert(id, frame) {
                self.bytes -= old.len() as u64;
            }
            if self.ids.insert(id) {
                self.root = self
                    .nodes
                    .insert_id(self.root, &id)
                    .expect("blockset insert");
            }
        }
        Ok(())
    }

    async fn get(&self, ids: &[SyncId]) -> Stored<Vec<(SyncId, Vec<u8>)>> {
        let found = ids
            .iter()
            .filter_map(|id| Some((*id, self.frames.get(id)?)));
        Ok(found.map(|(id, frame)| (id, frame.clone())).collect())
    }

    async fn root(&self) -> Stored<Option<NodeHash>> {
        Ok(self.root)
    }

    async fn node(&self, hash: &NodeHash) -> Stored<Option<Vec<u8>>> {
        Ok(self.nodes.get(hash))
    }

    async fn ids(&self) -> Stored<Vec<SyncId>> {
        Ok(self.ids.iter().copied().collect())
    }

    async fn total_bytes(&self) -> Stored<u64> {
        Ok(self.bytes)
    }

    fn durable(&self) -> Option<bool> {
        Some(false)
    }
}

/// 本实例已经写进 Redis 的那棵树。身份集合决定树的形状，所以它随时可以丢掉重算。
#[derive(Default)]
struct Tree {
    ids: BTreeSet<SyncId>,
    nodes: MemoryNodes,
    root: Option<NodeHash>,
    written: HashSet<NodeHash>,
}

impl Tree {
    fn extend(&mut self, ids: impl IntoIterator<Item = SyncId>) -> Stored<()> {
        for id in ids {
            if self.ids.insert(id) {
                let grown = self.nodes.insert_id(self.root, &id);
                self.root = grown.map_err(|err| Unavailable(err.to_string()))?;
            }
        }
        Ok(())
    }

    /// 根下面还没有写过的节点。写过的节点，下面的也都写过。
    fn unwritten(&self) -> Vec<(NodeHash, Vec<u8>)> {
        let mut fresh = Vec::new();
        let mut pending: Vec<_> = self.root.into_iter().collect();
        while let Some(hash) = pending.pop() {
            if self.written.contains(&hash) {
                continue;
            }
            let Some(body) = self.nodes.get(&hash) else {
                continue;
            };
            if let Ok(synap_sync::OpenedNode::Internal { children }) = synap_sync::open_node(&body)
            {
                pending.extend(children.into_iter().map(|(_, child)| child));
            }
            fresh.push((hash, body));
        }
        fresh
    }
}

/// Redis 实现：多实例共享同一后端时共用一套帧和同一棵树。
pub struct RedisRelayStore {
    mgr: redis::aio::ConnectionManager,
    prefix: String,
    durable: Option<bool>,
    tree: Tree,
}

/// 别的实例同时在写时，重新合并的次数上限。
const MERGES: usize = 8;

impl RedisRelayStore {
    pub async fn connect(url: &str, prefix: String) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(url)?;
        let mgr = client.get_connection_manager().await?;
        let durable = keeps_data(mgr.clone()).await;
        Ok(Self {
            mgr,
            prefix,
            durable,
            tree: Tree::default(),
        })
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

    /// 先写节点再换根。根只在它盖住全部身份时才换上；别的实例加过身份，就把
    /// 它们并进来再试，所以返回 `Ok` 时根一定包含这一批。
    async fn publish(&mut self) -> Stored<()> {
        let swap = redis::Script::new(
            "if redis.call('SCARD', KEYS[1]) == tonumber(ARGV[1]) then \
             redis.call('SET', KEYS[2], ARGV[2]) return 1 end return 0",
        );
        let mut conn = self.mgr.clone();
        for _ in 0..MERGES {
            let fresh = self.tree.unwritten();
            for chunk in fresh.chunks(256) {
                let mut pipe = redis::pipe();
                for (hash, body) in chunk {
                    pipe.set(self.node_key(hash), body.as_slice()).ignore();
                }
                pipe.query_async::<()>(&mut conn).await?;
            }
            self.tree
                .written
                .extend(fresh.into_iter().map(|(hash, _)| hash));
            let root = self.tree.root.map(|hash| hex::encode(hash.as_bytes()));
            let swapped: bool = swap
                .key(self.ids_key())
                .key(self.root_key())
                .arg(self.tree.ids.len())
                .arg(root.unwrap_or_default())
                .invoke_async(&mut conn)
                .await?;
            if swapped {
                return Ok(());
            }
            let members = self.ids().await?;
            if members.len() < self.tree.ids.len() {
                // 后端被清空或退回旧快照，本实例记得的那棵树不作数了。
                self.tree = Tree::default();
            }
            self.tree.extend(members)?;
        }
        Err(Unavailable("the shared set keeps changing".into()))
    }
}

/// 看 Redis 自己的配置。读不到（例如托管服务禁用 CONFIG）就是不知道。
async fn keeps_data(mut conn: redis::aio::ConnectionManager) -> Option<bool> {
    let mut read = async |key: &str| {
        let reply: redis::RedisResult<Vec<String>> = redis::cmd("CONFIG")
            .arg("GET")
            .arg(key)
            .query_async(&mut conn)
            .await;
        reply.ok()?.into_iter().nth(1)
    };
    let append = read("appendonly").await?;
    let save = read("save").await?;
    Some(append == "yes" || !save.is_empty())
}

impl RelayStore for RedisRelayStore {
    async fn put(&mut self, frames: Vec<(SyncId, Vec<u8>)>) -> Stored<()> {
        let store = redis::Script::new(
            r#"
            local old = redis.call('STRLEN', KEYS[1])
            redis.call('SET', KEYS[1], ARGV[2])
            redis.call('SADD', KEYS[2], ARGV[1])
            redis.call('INCRBY', KEYS[3], string.len(ARGV[2]) - old)
            return 1
            "#,
        );
        let mut conn = self.mgr.clone();
        for (id, frame) in &frames {
            store
                .key(self.frame_key(id))
                .key(self.ids_key())
                .key(self.bytes_key())
                .arg(hex::encode(id.as_bytes()))
                .arg(frame.as_slice())
                .invoke_async::<()>(&mut conn)
                .await?;
        }
        self.tree.extend(frames.iter().map(|(id, _)| *id))?;
        self.publish().await
    }

    async fn get(&self, ids: &[SyncId]) -> Stored<Vec<(SyncId, Vec<u8>)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let keys: Vec<String> = ids.iter().map(|id| self.frame_key(id)).collect();
        let mut conn = self.mgr.clone();
        let frames: Vec<Option<Vec<u8>>> =
            redis::cmd("MGET").arg(keys).query_async(&mut conn).await?;
        let found = ids.iter().zip(frames);
        Ok(found
            .filter_map(|(id, frame)| Some((*id, frame?)))
            .collect())
    }

    async fn root(&self) -> Stored<Option<NodeHash>> {
        let mut conn = self.mgr.clone();
        let text: Option<String> = redis::cmd("GET")
            .arg(self.root_key())
            .query_async(&mut conn)
            .await?;
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return Ok(None);
        };
        let raw = hex::decode(text).ok().and_then(|raw| raw.try_into().ok());
        let raw = raw.ok_or_else(|| Unavailable("stored root is damaged".into()))?;
        Ok(Some(NodeHash::from_bytes(raw)))
    }

    async fn node(&self, hash: &NodeHash) -> Stored<Option<Vec<u8>>> {
        let mut conn = self.mgr.clone();
        Ok(redis::cmd("GET")
            .arg(self.node_key(hash))
            .query_async(&mut conn)
            .await?)
    }

    async fn ids(&self) -> Stored<Vec<SyncId>> {
        let mut conn = self.mgr.clone();
        let members: Vec<String> = redis::cmd("SMEMBERS")
            .arg(self.ids_key())
            .query_async(&mut conn)
            .await?;
        let mut ids: Vec<_> = members
            .iter()
            .filter_map(|member| {
                Some(SyncId::from_bytes(
                    hex::decode(member).ok()?.try_into().ok()?,
                ))
            })
            .collect();
        ids.sort();
        Ok(ids)
    }

    async fn total_bytes(&self) -> Stored<u64> {
        let mut conn = self.mgr.clone();
        let bytes: Option<u64> = redis::cmd("GET")
            .arg(self.bytes_key())
            .query_async(&mut conn)
            .await?;
        Ok(bytes.unwrap_or(0))
    }

    fn durable(&self) -> Option<bool> {
        self.durable
    }

    async fn health(&self) -> Stored<()> {
        let mut conn = self.mgr.clone();
        redis::cmd("PING").query_async::<String>(&mut conn).await?;
        Ok(())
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

    pub async fn frame_count(&self) -> Stored<usize> {
        Ok(self.ids().await?.len())
    }
}

impl RelayStore for RelayBackend {
    async fn put(&mut self, frames: Vec<(SyncId, Vec<u8>)>) -> Stored<()> {
        match self {
            Self::Memory(store) => store.put(frames).await,
            Self::Redis(store) => store.put(frames).await,
        }
    }

    async fn get(&self, ids: &[SyncId]) -> Stored<Vec<(SyncId, Vec<u8>)>> {
        match self {
            Self::Memory(store) => store.get(ids).await,
            Self::Redis(store) => store.get(ids).await,
        }
    }

    async fn root(&self) -> Stored<Option<NodeHash>> {
        match self {
            Self::Memory(store) => store.root().await,
            Self::Redis(store) => store.root().await,
        }
    }

    async fn node(&self, hash: &NodeHash) -> Stored<Option<Vec<u8>>> {
        match self {
            Self::Memory(store) => store.node(hash).await,
            Self::Redis(store) => store.node(hash).await,
        }
    }

    async fn ids(&self) -> Stored<Vec<SyncId>> {
        match self {
            Self::Memory(store) => store.ids().await,
            Self::Redis(store) => store.ids().await,
        }
    }

    async fn total_bytes(&self) -> Stored<u64> {
        match self {
            Self::Memory(store) => store.total_bytes().await,
            Self::Redis(store) => store.total_bytes().await,
        }
    }

    fn durable(&self) -> Option<bool> {
        match self {
            Self::Memory(store) => store.durable(),
            Self::Redis(store) => store.durable(),
        }
    }

    async fn health(&self) -> Stored<()> {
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
        for _ in 0..2 {
            store.put(vec![(id(1), b"frame1".to_vec())]).await.unwrap();
        }
        assert_eq!(store.len(), 1);
        assert_eq!(store.total_bytes().await.unwrap(), 6);
        let got = store.get(&[id(1), id(9)]).await.unwrap();
        assert_eq!(got, [(id(1), b"frame1".to_vec())]);
        let root = store.root().await.unwrap().unwrap();
        assert!(store.node(&root).await.unwrap().is_some());
        assert_eq!(store.durable(), Some(false));
    }

    #[tokio::test]
    async fn same_ids_share_a_root() {
        let mut left = MemoryRelayStore::new();
        let mut right = MemoryRelayStore::new();
        let frames = |a: &[u8], b: &[u8]| vec![(id(1), a.to_vec()), (id(2), b.to_vec())];
        left.put(frames(b"a", b"c")).await.unwrap();
        right.put(frames(b"b", b"d")).await.unwrap();
        assert_eq!(left.root().await, right.root().await);
    }

    #[test]
    fn only_new_nodes_are_written_again() {
        let mut tree = Tree::default();
        let ids = |range: std::ops::Range<u16>| {
            range.map(|n| {
                let mut raw = [0u8; 32];
                raw[..2].copy_from_slice(&n.wrapping_mul(40503).to_be_bytes());
                SyncId::from_bytes(raw)
            })
        };
        tree.extend(ids(0..20_000)).unwrap();
        let all = tree.unwritten();
        tree.written.extend(all.iter().map(|(hash, _)| *hash));
        assert!(tree.unwritten().is_empty());
        tree.extend(ids(20_000..20_001)).unwrap();
        let fresh = tree.unwritten().len();
        assert!(
            fresh > 0 && fresh * 10 < all.len(),
            "{fresh} of {}",
            all.len()
        );
    }
}
