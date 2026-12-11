//! 一轮对账。两边比 `blockset` 树的根，只拉取哈希不同的子树，再交换缺的帧。

use std::collections::{BTreeSet, HashMap};

use synap_core::{NodeHash, SyncId, TreeError};
use synap_store::{StoreError, Volume};

use crate::walk::{remote_ids, unresolved};

/// 一轮对账搬了多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncReport {
    /// 对端有、本端刚写入的帧数。
    pub fetched: usize,
    /// 本端有、写入对端的帧数。
    pub pushed: usize,
    /// 向对端要过的节点数。相同子树不算。
    pub nodes: usize,
}

/// 能拿出 `blockset` 根、节点、身份和帧的一端。
pub trait SyncEndpoint {
    /// 当前 `blockset` 根。空库是 `None`。
    fn blockset_root(&self) -> Result<Option<NodeHash>, SyncError>;

    /// 这个节点的编码。没有就是 `None`。
    fn node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>, SyncError>;

    /// 这一端全部同步身份。
    fn ids(&self) -> Result<Vec<SyncId>, SyncError>;

    /// 这些身份对应的帧。
    fn frames(&self, ids: &[SyncId]) -> Result<Vec<(SyncId, Vec<u8>)>, SyncError>;

    /// 写入对端送来的帧。
    fn ingest_frames(&mut self, frames: &[(SyncId, Vec<u8>)]) -> Result<usize, SyncError>;
}

/// 把一个已经打开的卷接成对账的一端。
pub struct VolumeEndpoint<'a> {
    volume: &'a Volume,
}

impl<'a> VolumeEndpoint<'a> {
    /// 借用一个卷。
    pub fn new(volume: &'a Volume) -> Self {
        Self { volume }
    }
}

impl SyncEndpoint for VolumeEndpoint<'_> {
    fn blockset_root(&self) -> Result<Option<NodeHash>, SyncError> {
        self.volume.blockset_root().map_err(store_err)
    }

    fn node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>, SyncError> {
        self.volume.blockset_node(hash).map_err(store_err)
    }

    fn ids(&self) -> Result<Vec<SyncId>, SyncError> {
        self.volume.blockset_ids().map_err(store_err)
    }

    fn frames(&self, ids: &[SyncId]) -> Result<Vec<(SyncId, Vec<u8>)>, SyncError> {
        self.volume.sync_frames(ids).map_err(store_err)
    }

    fn ingest_frames(&mut self, frames: &[(SyncId, Vec<u8>)]) -> Result<usize, SyncError> {
        self.volume.ingest_frames(frames).map_err(store_err)
    }
}

/// 两边对账一次。根相同就什么都不传。
pub fn sync_with(
    local: &mut dyn SyncEndpoint,
    remote: &mut dyn SyncEndpoint,
) -> Result<SyncReport, SyncError> {
    let local_root = local.blockset_root()?;
    let remote_root = remote.blockset_root()?;
    if local_root == remote_root {
        return Ok(SyncReport {
            fetched: 0,
            pushed: 0,
            nodes: 0,
        });
    }
    let mut resolved = HashMap::new();
    let mut nodes = 0usize;
    loop {
        let need = unresolved(remote_root, &resolved).map_err(tree_err)?;
        if need.is_empty() {
            break;
        }
        let mut progress = false;
        let mut missing = Vec::new();
        for hash in &need {
            if let Some(body) = local.node(hash)? {
                resolved.insert(*hash, body);
                progress = true;
            } else {
                missing.push(*hash);
            }
        }
        for hash in missing {
            let body = remote
                .node(&hash)?
                .ok_or_else(|| SyncError::Protocol(format!("peer has no node {hash:?}")))?;
            resolved.insert(hash, body);
            nodes += 1;
            progress = true;
        }
        if !progress {
            return Err(SyncError::Protocol("tree walk made no progress".into()));
        }
    }
    let remote_ids = remote_ids(remote_root, &resolved).map_err(tree_err)?;
    let local_ids = local.ids()?;
    let local_set: BTreeSet<SyncId> = local_ids.iter().copied().collect();
    let remote_set: BTreeSet<SyncId> = remote_ids.iter().copied().collect();
    let want_remote: Vec<SyncId> = remote_ids
        .into_iter()
        .filter(|id| !local_set.contains(id))
        .collect();
    let want_local: Vec<SyncId> = local_ids
        .into_iter()
        .filter(|id| !remote_set.contains(id))
        .collect();
    let incoming = remote.frames(&want_remote)?;
    let fetched = local.ingest_frames(&incoming)?;
    let outgoing = local.frames(&want_local)?;
    let pushed = remote.ingest_frames(&outgoing)?;
    Ok(SyncReport {
        fetched,
        pushed,
        nodes,
    })
}

fn store_err(err: StoreError) -> SyncError {
    SyncError::Store(err.to_string())
}

fn tree_err(err: TreeError) -> SyncError {
    SyncError::Protocol(err.to_string())
}

/// 对账失败。
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// 协议或树对不上。
    #[error("protocol: {0}")]
    Protocol(String),
    /// 卷拒绝了这次读或写。
    #[error("store: {0}")]
    Store(String),
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use synap_core::{Block, BlockHeader, EntityId, Hlc, SchemaId};
    use synap_store::{CommitBatch, MasterCustody, Volume, MAIN_ROOT};

    use super::*;

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let mut path = std::env::temp_dir();
            path.push(format!(
                "synap-exchange-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            Self { path }
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn block(payload: &[u8]) -> Block {
        Block {
            header: BlockHeader {
                entity_id: EntityId::new(),
                parents: Vec::new(),
                schema_id: SchemaId::parse("notes/item").unwrap(),
                schema_version: synap_core::BlockHash::ZERO,
                hlc: Hlc {
                    physical_ms: 1,
                    logical: 0,
                    node_id: 1,
                },
                author: None,
                is_tombstone: false,
            },
            payload: payload.to_vec(),
        }
    }

    fn roots_agree(left: &Volume, right: &Volume) {
        let left = left.view(MAIN_ROOT).unwrap();
        let right = right.view(MAIN_ROOT).unwrap();
        assert_eq!(left.record().blockset, right.record().blockset);
        assert_eq!(left.record().heads, right.record().heads);
    }

    #[test]
    fn two_volumes_meet_in_the_middle() {
        let left_file = TempFile::new();
        let right_file = TempFile::new();
        let left = Volume::create(&left_file.path, MasterCustody::Embedded).unwrap();
        let mut right = Volume::create(&right_file.path, MasterCustody::Embedded).unwrap();
        let exported = left
            .volume
            .export_content_key(&right.volume.device_id())
            .unwrap();
        right
            .volume
            .install_content_key(&right.master, &left.volume.device_id(), &exported)
            .unwrap();
        left.volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(b"from-left")]),
            )
            .unwrap();

        let mut local = VolumeEndpoint::new(&left.volume);
        let mut remote = VolumeEndpoint::new(&right.volume);
        let first = sync_with(&mut local, &mut remote).unwrap();
        assert_eq!(first.fetched, 0);
        assert_eq!(first.pushed, 1);
        roots_agree(&left.volume, &right.volume);
        let mut relay = crate::walk::MemoryNodes::new();
        let mut relay_root = None;
        for id in left.volume.blockset_ids().unwrap() {
            relay_root = relay.insert_id(relay_root, &id).unwrap();
        }
        assert_eq!(left.volume.blockset_root().unwrap(), relay_root);

        right
            .volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(b"from-right")]),
            )
            .unwrap();
        let second = sync_with(&mut local, &mut remote).unwrap();
        assert_eq!(second.fetched, 1);
        assert_eq!(second.pushed, 0);
        assert!(second.nodes <= 12, "fetched {} nodes", second.nodes);
        roots_agree(&left.volume, &right.volume);
        let third = sync_with(&mut local, &mut remote).unwrap();
        assert_eq!(third.fetched, 0);
        assert_eq!(third.pushed, 0);
        assert_eq!(third.nodes, 0);
    }

    #[test]
    fn one_block_apart_fetches_only_the_path() {
        let left_file = TempFile::new();
        let right_file = TempFile::new();
        let left = Volume::create(&left_file.path, MasterCustody::Embedded).unwrap();
        let mut right = Volume::create(&right_file.path, MasterCustody::Embedded).unwrap();
        let exported = left
            .volume
            .export_content_key(&right.volume.device_id())
            .unwrap();
        right
            .volume
            .install_content_key(&right.master, &left.volume.device_id(), &exported)
            .unwrap();
        let shared: Vec<Block> = (0..8).map(|n| block(&[n])).collect();
        left.volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(shared.clone()))
            .unwrap();
        right
            .volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(shared))
            .unwrap();
        right
            .volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(b"extra")]),
            )
            .unwrap();
        let mut local = VolumeEndpoint::new(&left.volume);
        let mut remote = VolumeEndpoint::new(&right.volume);
        let report = sync_with(&mut local, &mut remote).unwrap();
        assert_eq!(report.fetched, 1);
        assert_eq!(report.pushed, 0);
        assert!(
            report.nodes >= 1,
            "a divergent path still needs the new nodes"
        );
        assert!(
            report.nodes <= 12,
            "one block must not walk the whole tree, fetched {}",
            report.nodes
        );
        roots_agree(&left.volume, &right.volume);
    }
}
