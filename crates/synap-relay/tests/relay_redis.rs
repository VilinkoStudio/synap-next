//! Redis 后端集成测试：需要真实 redis，默认不跑。
//!
//! 设了 `SYNAP_RELAY_TEST_REDIS` 才连：
//! `SYNAP_RELAY_TEST_REDIS=redis://127.0.0.1:6399/ cargo test -p synap-relay --test relay_redis`。
//! 不设时直接跳过；以前默认去连 127.0.0.1:6399，没有 redis 时连接管理器会一直重试，
//! 整个 `cargo test` 卡住。

use synap_relay::{RedisRelayStore, RelayBackend, RelayStore};
use synap_sync::SyncId;

fn redis_url() -> Option<String> {
    std::env::var("SYNAP_RELAY_TEST_REDIS")
        .ok()
        .filter(|url| !url.is_empty())
}

fn id(n: u8) -> SyncId {
    SyncId::from_bytes({
        let mut b = [0u8; 32];
        b[0] = n;
        b
    })
}

async fn try_connect(prefix: &str) -> Option<RedisRelayStore> {
    let Some(url) = redis_url() else {
        eprintln!("skip redis test (set SYNAP_RELAY_TEST_REDIS to run it)");
        return None;
    };
    match RedisRelayStore::connect(&url, prefix.to_string()).await {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("skip redis test (no server at {url}: {e})");
            None
        }
    }
}

#[tokio::test]
async fn redis_put_get_digest_round_trip() {
    let Some(mut s) = try_connect("test:rt").await else {
        return;
    };
    let frame = (id(11), b"redframe".to_vec());
    s.put(vec![frame.clone()]).await.unwrap();
    s.put(vec![frame.clone()]).await.unwrap(); // 幂等
    assert_eq!(s.get(&[id(11), id(12)]).await.unwrap(), [frame]);
    assert_eq!(s.ids().await.unwrap(), [id(11)]);
    let root = s.root().await.unwrap().unwrap();
    assert!(s.node(&root).await.unwrap().is_some());
    assert_eq!(s.total_bytes().await.unwrap(), 8);
}

#[tokio::test]
async fn redis_batch_and_overwrite_accounting() {
    let Some(mut s) = try_connect("test:batch").await else {
        return;
    };
    let batch = vec![(id(21), b"aaaa".to_vec()), (id(22), b"bb".to_vec())];
    s.put(batch).await.unwrap();
    let root = s.root().await.unwrap();
    s.put(vec![(id(21), b"aaaaaa".to_vec())]).await.unwrap(); // 覆盖：4→6，+2
    let got = s.get(&[id(21), id(22), id(23)]).await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(s.total_bytes().await.unwrap(), 8);
    // 身份集合没变，根就不变。
    assert_eq!(s.ids().await.unwrap().len(), 2);
    assert_eq!(s.root().await.unwrap(), root);
}

#[tokio::test]
async fn redis_backend_enum_smoke() {
    let Some(inner) = try_connect("test:enum").await else {
        return;
    };
    let mut backend = RelayBackend::Redis(inner);
    assert_eq!(backend.backend_name(), "redis");
    backend.put(vec![(id(31), b"z".to_vec())]).await.unwrap();
    assert_eq!(backend.frame_count().await.unwrap(), 1);
    assert!(backend.health().await.is_ok());
}

/// 两个中继实例共用一个后端、交错写入：最后的根盖住全部身份，整棵树都读得到。
#[tokio::test]
async fn redis_instances_share_one_tree() {
    let (Some(mut left), Some(mut right)) = (
        try_connect("test:pair").await,
        try_connect("test:pair").await,
    ) else {
        return;
    };
    for n in 0..20 {
        let (a, b) = (id(100 + 2 * n), id(101 + 2 * n));
        let (first, second) =
            tokio::join!(left.put(vec![(a, vec![n])]), right.put(vec![(b, vec![n])]));
        first.unwrap();
        second.unwrap();
    }
    let mut whole = synap_relay::MemoryRelayStore::new();
    let ids = left.ids().await.unwrap();
    assert_eq!(ids.len(), 40);
    whole
        .put(ids.iter().map(|id| (*id, Vec::new())).collect())
        .await
        .unwrap();
    assert_eq!(left.root().await.unwrap(), whole.root().await.unwrap());
    let mut pending = vec![left.root().await.unwrap().unwrap()];
    let mut leaves = Vec::new();
    while let Some(hash) = pending.pop() {
        let body = left.node(&hash).await.unwrap().expect("published node");
        match synap_sync::open_node(&body).unwrap() {
            synap_sync::OpenedNode::Internal { children } => {
                pending.extend(children.into_iter().map(|(_, child)| child));
            }
            synap_sync::OpenedNode::Leaf { entries } => leaves.extend(entries),
        }
    }
    assert_eq!(leaves.len(), 40);
}
