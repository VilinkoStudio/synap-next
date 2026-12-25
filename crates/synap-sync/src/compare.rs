//! 拿对端的 `blockset` 树和本地 main 比一次。
//!
//! 直连、中继、重连补齐都走这一条规则：从对端的根往下要节点，本地整棵已有的
//! 子树不再往下要，节点要齐以后两边各多出哪些身份一次算清。这里不碰网络，
//! 也不知道节点是谁送来的；节点哈希不带密钥，盲中继也能照样参与。

use std::collections::{HashMap, HashSet};

use synap_core::{hash_node, NodeHash};
use synap_store::{Difference, StoreError, Volume};

/// 一次向对端要多少个节点。
pub const NODE_BATCH: usize = 128;
/// 一次比较最多收下的节点字节。超过说明差异大到该重新加入，而不是继续占内存。
const MAX_NODE_BYTES: usize = 64 * 1024 * 1024;

/// 比较到哪一步了。
#[derive(Debug)]
pub enum Progress {
    /// 还差节点，按 [`Comparison::wants`] 去要。
    Asking(Comparison),
    /// 两边各多出哪些身份。
    Settled(Difference),
}

/// 进行中的一次比较。
#[derive(Debug)]
pub struct Comparison {
    remote: Option<NodeHash>,
    wants: Vec<NodeHash>,
    fetched: HashMap<NodeHash, Vec<u8>>,
    bytes: usize,
}

impl Comparison {
    /// 从对端报出的根开始。对端停在本机经过的某个根（包括现在的根和空库）时，
    /// 它的节点本地都还在，当场就能比完，一个节点都不用要。
    pub fn start(local: &Volume, remote: Option<NodeHash>) -> Result<Progress, SyncError> {
        let fetched = HashMap::new();
        match (local.blockset_diff(remote, &fetched), remote) {
            (Err(StoreError::MissingNode(_)), Some(root)) => Ok(Progress::Asking(Self {
                remote,
                wants: vec![root],
                fetched,
                bytes: 0,
            })),
            (difference, _) => Ok(Progress::Settled(difference?)),
        }
    }

    /// 接下来要向对端要的节点，不超过 [`NODE_BATCH`] 个。
    pub fn wants(&self) -> &[NodeHash] {
        &self.wants[..self.wants.len().min(NODE_BATCH)]
    }

    /// 收下对 [`wants`](Self::wants) 的答复。多给、少给或内容对不上哈希都不接受。
    pub fn supply(
        mut self,
        local: &Volume,
        nodes: Vec<(NodeHash, Vec<u8>)>,
    ) -> Result<Progress, SyncError> {
        let asked: HashSet<NodeHash> = self.wants().iter().copied().collect();
        let given: HashSet<NodeHash> = nodes.iter().map(|(hash, _)| *hash).collect();
        if given.len() != nodes.len() || given != asked {
            return Err(SyncError::Protocol(
                "peer did not return the requested nodes",
            ));
        }
        for (hash, body) in &nodes {
            if hash_node(body, None) != *hash {
                return Err(SyncError::Protocol("blockset node hash mismatch"));
            }
            self.bytes += body.len();
        }
        if self.bytes > MAX_NODE_BYTES {
            return Err(SyncError::TooLarge);
        }
        self.wants.drain(..asked.len());
        for hash in local.blockset_unknown(&nodes)? {
            if !self.fetched.contains_key(&hash) && !self.wants.contains(&hash) {
                self.wants.push(hash);
            }
        }
        self.fetched.extend(nodes);
        self.proceed(local)
    }

    fn proceed(self, local: &Volume) -> Result<Progress, SyncError> {
        if !self.wants.is_empty() {
            return Ok(Progress::Asking(self));
        }
        Ok(Progress::Settled(
            local.blockset_diff(self.remote, &self.fetched)?,
        ))
    }
}

/// 比较失败。
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// 对端的答复不合协议。
    #[error("{0}")]
    Protocol(&'static str),
    /// 差异超过一次比较允许的大小。
    #[error("the difference is too large for one comparison")]
    TooLarge,
    /// 本地卷拒绝了这次读。
    #[error("store: {0}")]
    Store(#[from] StoreError),
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use synap_core::{Block, BlockHeader, EntityId, Hlc, SchemaId, SyncId};
    use synap_store::{CommitBatch, MasterCustody, Volume, MAIN_ROOT};

    use super::*;
    use crate::MemoryNodes;

    struct TempFile(PathBuf);

    impl TempFile {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            Self(std::env::temp_dir().join(format!(
                "synap-compare-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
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

    /// 两个共享内容密钥的空卷。
    fn volumes() -> (TempFile, Volume, TempFile, Volume) {
        let (left_file, right_file) = (TempFile::new(), TempFile::new());
        let left = Volume::create(&left_file.0, MasterCustody::Embedded).unwrap();
        let mut right = Volume::create(&right_file.0, MasterCustody::Embedded).unwrap();
        let exported = left
            .volume
            .export_content_key(&right.volume.device_id())
            .unwrap();
        right
            .volume
            .install_content_key(&right.master, &left.volume.device_id(), &exported)
            .unwrap();
        (left_file, left.volume, right_file, right.volume)
    }

    fn put(volume: &Volume, root: &str, blocks: Vec<Block>) {
        volume
            .commit(root, None, CommitBatch::of_blocks(blocks))
            .unwrap();
    }

    /// 走完一次比较，返回差异和一共要了多少节点。
    fn compare(local: &Volume, remote: &Volume) -> (Difference, usize) {
        let mut progress = Comparison::start(local, remote.blockset_root().unwrap()).unwrap();
        let mut asked = 0;
        loop {
            match progress {
                Progress::Settled(difference) => return (difference, asked),
                Progress::Asking(comparison) => {
                    let nodes: Vec<_> = comparison
                        .wants()
                        .iter()
                        .map(|hash| (*hash, remote.blockset_node(hash).unwrap().unwrap()))
                        .collect();
                    asked += nodes.len();
                    progress = comparison.supply(local, nodes).unwrap();
                }
            }
        }
    }

    fn exchange(local: &Volume, remote: &Volume) {
        let (difference, _) = compare(local, remote);
        local
            .ingest_frames(&remote.sync_frames(&difference.missing).unwrap())
            .unwrap();
        remote
            .ingest_frames(&local.sync_frames(&difference.surplus).unwrap())
            .unwrap();
    }

    #[test]
    fn both_sides_learn_exactly_what_the_other_lacks() {
        let (_l, left, _r, right) = volumes();
        put(
            &left,
            MAIN_ROOT,
            (0..900u32).map(|n| block(&n.to_be_bytes())).collect(),
        );
        exchange(&left, &right);
        assert_eq!(
            left.blockset_root().unwrap(),
            right.blockset_root().unwrap()
        );

        put(
            &left,
            MAIN_ROOT,
            vec![block(b"left one"), block(b"left two")],
        );
        put(&right, MAIN_ROOT, vec![block(b"right")]);
        let (difference, _) = compare(&left, &right);
        assert_eq!(difference.missing.len(), 1);
        assert_eq!(difference.surplus.len(), 2);
        let (mirror, _) = compare(&right, &left);
        assert_eq!(mirror.missing, difference.surplus);
        assert_eq!(mirror.surplus, difference.missing);
        exchange(&left, &right);
        assert_eq!(
            left.blockset_root().unwrap(),
            right.blockset_root().unwrap()
        );
        let (difference, asked) = compare(&left, &right);
        assert_eq!(difference.main, left.blockset_root().unwrap());
        assert!(difference.missing.is_empty() && difference.surplus.is_empty());
        assert_eq!(asked, 0);

        let mut blind = MemoryNodes::new();
        let mut root = None;
        for id in left.blockset_ids().unwrap() {
            root = blind.insert_id(root, &id).unwrap();
        }
        assert_eq!(left.blockset_root().unwrap(), root);
    }

    #[test]
    fn one_new_block_costs_one_path_not_the_whole_tree() {
        let (_l, left, _r, right) = volumes();
        put(
            &left,
            MAIN_ROOT,
            (0..4000u32).map(|n| block(&n.to_be_bytes())).collect(),
        );
        exchange(&left, &right);
        put(&right, MAIN_ROOT, vec![block(b"extra")]);
        let (difference, asked) = compare(&left, &right);
        assert_eq!(difference.missing.len(), 1);
        assert!(asked <= 5, "asked for {asked} nodes");
        // 本地领先时，对端的旧树大半已经在本地，不需要整棵走一遍。
        let (difference, asked) = compare(&right, &left);
        assert_eq!((difference.missing.len(), difference.surplus.len()), (0, 1));
        assert!(asked <= 5, "asked for {asked} nodes");
    }

    /// 草稿的节点和 main 的放在同一张表里。对端的子树只在草稿里出现过时，
    /// main 仍然缺这些块；只问「有没有这个节点」会永远漏掉它们。
    #[test]
    fn nodes_known_only_to_a_draft_do_not_count_as_owned() {
        let (_l, left, _r, right) = volumes();
        let shared: Vec<Block> = (0..600u32).map(|n| block(&n.to_be_bytes())).collect();
        put(&right, MAIN_ROOT, shared.clone());
        put(&left, "draft/same-blocks", shared);
        let (difference, _) = compare(&left, &right);
        assert_eq!(difference.missing.len(), 600);
    }

    #[test]
    fn answers_that_do_not_match_the_question_are_refused() {
        let (_l, left, _r, right) = volumes();
        put(
            &right,
            MAIN_ROOT,
            (0..600u32).map(|n| block(&n.to_be_bytes())).collect(),
        );
        let ask = || match Comparison::start(&left, right.blockset_root().unwrap()).unwrap() {
            Progress::Asking(comparison) => comparison,
            Progress::Settled(_) => panic!("the volumes differ"),
        };
        let root = ask().wants()[0];
        let body = right.blockset_node(&root).unwrap().unwrap();
        assert!(ask().supply(&left, Vec::new()).is_err());
        assert!(ask()
            .supply(&left, vec![(root, body.clone()), (root, body.clone())])
            .is_err());
        let mut forged = body.clone();
        *forged.last_mut().unwrap() ^= 1;
        assert!(ask().supply(&left, vec![(root, forged)]).is_err());
        assert!(ask().supply(&left, vec![(root, body)]).is_ok());
    }

    #[test]
    fn what_was_added_since_a_known_root_is_found_without_asking_anyone() {
        let (_l, left, _r, _right) = volumes();
        put(&left, MAIN_ROOT, vec![block(b"known")]);
        let known = left.blockset_root().unwrap();
        put(&left, MAIN_ROOT, vec![block(b"a"), block(b"b")]);
        let added: Vec<SyncId> = left.blockset_since(known).unwrap().unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(left.blockset_since(None).unwrap().unwrap().len(), 3);
        let current = left.blockset_root().unwrap();
        assert!(left.blockset_since(current).unwrap().unwrap().is_empty());
        let gone = Some(NodeHash::from_bytes([7; 32]));
        assert!(left.blockset_since(gone).unwrap().is_none());
    }
}
