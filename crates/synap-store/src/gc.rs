//! 回收：从留着的根往下标记，删掉其余节点，以及从没进过 main 的块。
//!
//! 留着的根是 main、main 最近的一段历史、打开的草稿和草稿每一步的根。
//! 标记开始之后新写的键不在快照里；根发生变化时停止删除，避免误删重新引用的旧键。

use std::collections::HashSet;

use redb::{ReadableDatabase, ReadableTable};
use synap_core::{open_node, NodeHash, OpenedNode};

use crate::error::StoreError;
use crate::nodes::{ReadNodes, Sealing};
use crate::roots::{load_history, load_root, RootRecord, MAIN_ROOT};
use crate::tables::{BLOCKS, DRAFTS, NODES, ROOTS, SYNC_IDS};
use crate::view::everything;
use crate::volume::Volume;

/// 默认留下的 main 根数，含当前这一份。
pub const MAIN_HISTORY: usize = 100;

/// 一次回收删掉了多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GcReport {
    /// 删掉的节点数。
    pub nodes_removed: usize,
    /// 删掉的块数。只含从没进过 main 的块。
    pub blocks_removed: usize,
}

impl Volume {
    /// 从留着的根往下标记，删掉走不到的节点和只在草稿里出现过的块。
    pub fn collect_garbage(&self, keep_history: usize) -> Result<GcReport, StoreError> {
        self.collect_garbage_with(keep_history, || {})
    }

    /// 同 [`collect_garbage`]。`before_delete` 在标记完成、删除开始之前调用，
    /// 用来验证标记期间的新写入不会被删掉。
    pub fn collect_garbage_with(
        &self,
        keep_history: usize,
        before_delete: impl FnOnce(),
    ) -> Result<GcReport, StoreError> {
        let keep = keep_history.max(1);
        let txn = self.database().begin_read()?;
        let node_snapshot = snapshot_fixed(&txn, true)?;
        let block_snapshot = snapshot_fixed(&txn, false)?;
        let records = self.retained_records(&txn, keep)?;
        let mut marked_nodes = HashSet::new();
        let mut keep_blocks = HashSet::new();

        let sealed = ReadNodes::new(&txn, self.sealing());
        let plain = ReadNodes::new(&txn, Sealing::Plain);
        {
            let sync_ids = txn.open_table(SYNC_IDS)?;
            for item in sync_ids.iter()? {
                let (_, value) = item?;
                keep_blocks.insert(value.value());
            }
        }
        let blocks = txn.open_table(BLOCKS)?;
        let codec = self.frame_codec();
        for record in &records {
            mark_tree(&sealed, record.heads, &mut marked_nodes)?;
            mark_tree(&plain, record.blockset, &mut marked_nodes)?;
            mark_tree(&sealed, record.defs, &mut marked_nodes)?;
            mark_tree(&sealed, record.projections, &mut marked_nodes)?;
            if let Some(root) = record.projections {
                for (_, value) in everything(&sealed, Some(root))? {
                    if let Some(hash) = node_hash(&value) {
                        mark_tree(&sealed, Some(hash), &mut marked_nodes)?;
                    }
                }
            }
            crate::commit::walk_blocks(&sealed, record.heads, &blocks, &codec, |hash| {
                Ok(keep_blocks.insert(*hash.as_bytes()))
            })?;
        }
        drop(blocks);
        drop(txn);

        before_delete();

        // Check under each sweep transaction's writer lock: a newer root can
        // reuse an unmarked content hash already present in the old snapshot.
        let still_current = || {
            let current = self.database().begin_read()?;
            Ok(self.retained_records(&current, keep)? == records)
        };
        let nodes_removed =
            delete_fixed(self, true, &node_snapshot, &marked_nodes, &still_current)?;
        let blocks_removed =
            delete_fixed(self, false, &block_snapshot, &keep_blocks, &still_current)?;
        self.prune_history(keep)?;
        Ok(GcReport {
            nodes_removed,
            blocks_removed,
        })
    }

    fn retained_records(
        &self,
        txn: &redb::ReadTransaction,
        keep: usize,
    ) -> Result<Vec<RootRecord>, StoreError> {
        let roots = txn.open_table(ROOTS)?;
        let mut records = Vec::new();
        for item in roots.iter()? {
            let (key, value) = item?;
            let name = std::str::from_utf8(key.value()).unwrap_or("");
            if name.starts_with("hist/") {
                continue;
            }
            records.push(RootRecord::decode(value.value())?);
        }
        if let Some((mut current, _)) = load_root(&roots, MAIN_ROOT)? {
            for _ in 1..keep {
                let Some(prev) = current.prev else {
                    break;
                };
                let Some(older) = load_history(&roots, &prev)? else {
                    break;
                };
                current = older;
                records.push(current.clone());
            }
        }
        drop(roots);
        let drafts = txn.open_table(DRAFTS)?;
        for item in drafts.iter()? {
            let (_, value) = item?;
            records.extend(Self::draft_retained_records(value.value())?);
        }
        Ok(records)
    }

    fn prune_history(&self, keep: usize) -> Result<(), StoreError> {
        let txn = self.database().begin_write()?;
        let mut roots = txn.open_table(ROOTS)?;
        let stale = {
            let mut keys = HashSet::new();
            if let Some((mut current, _)) = load_root(&roots, MAIN_ROOT)? {
                keys.insert(crate::roots::history_key(&current.hash()));
                for _ in 1..keep {
                    let Some(prev) = current.prev else {
                        break;
                    };
                    keys.insert(crate::roots::history_key(&prev));
                    let Some(older) = load_history(&roots, &prev)? else {
                        break;
                    };
                    current = older;
                }
            }
            let mut stale = Vec::new();
            for item in roots.iter()? {
                let (key, _) = item?;
                let name = std::str::from_utf8(key.value()).unwrap_or("");
                if name.starts_with("hist/") && !keys.contains(name) {
                    stale.push(key.value().to_vec());
                }
            }
            stale
        };
        for key in stale {
            roots.remove(key.as_slice())?;
        }
        drop(roots);
        txn.commit()?;
        Ok(())
    }
}

fn node_hash(bytes: &[u8]) -> Option<NodeHash> {
    let raw: [u8; 32] = bytes.try_into().ok()?;
    Some(NodeHash::from_bytes(raw))
}

fn mark_tree(
    source: &impl synap_core::NodeSource,
    root: Option<NodeHash>,
    marked: &mut HashSet<[u8; 32]>,
) -> Result<(), StoreError> {
    let Some(root) = root else {
        return Ok(());
    };
    let mut stack = vec![root];
    while let Some(hash) = stack.pop() {
        if !marked.insert(*hash.as_bytes()) {
            continue;
        }
        let bytes = source.load(&hash)?;
        if let OpenedNode::Internal { children } = open_node(&bytes)? {
            for (_, child) in children {
                stack.push(child);
            }
        }
    }
    Ok(())
}

fn snapshot_fixed(txn: &redb::ReadTransaction, nodes: bool) -> Result<Vec<[u8; 32]>, StoreError> {
    let mut keys = Vec::new();
    if nodes {
        let table = txn.open_table(NODES)?;
        for item in table.iter()? {
            let (key, _) = item?;
            keys.push(key.value());
        }
    } else {
        let table = txn.open_table(BLOCKS)?;
        for item in table.iter()? {
            let (key, _) = item?;
            keys.push(key.value());
        }
    }
    Ok(keys)
}

fn delete_fixed(
    volume: &Volume,
    nodes: bool,
    snapshot: &[[u8; 32]],
    keep: &HashSet<[u8; 32]>,
    still_current: &impl Fn() -> Result<bool, StoreError>,
) -> Result<usize, StoreError> {
    let doomed: Vec<[u8; 32]> = snapshot
        .iter()
        .copied()
        .filter(|key| !keep.contains(key))
        .collect();
    let mut removed = 0;
    for chunk in doomed.chunks(512) {
        let txn = volume.database().begin_write()?;
        if !still_current()? {
            break;
        }
        if nodes {
            let mut table = txn.open_table(NODES)?;
            for key in chunk {
                if table.remove(key)?.is_some() {
                    removed += 1;
                }
            }
        } else {
            let mut table = txn.open_table(BLOCKS)?;
            for key in chunk {
                if table.remove(key)?.is_some() {
                    removed += 1;
                }
            }
        }
        txn.commit()?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use synap_core::{Block, BlockHeader, EntityId, Hlc, SchemaId};

    use crate::commit::CommitBatch;
    use crate::crypto::MasterCustody;
    use crate::roots::MAIN_ROOT;
    use crate::tables::{BLOCKS, NODES};
    use redb::{ReadableDatabase, ReadableTableMetadata};

    use crate::volume::Volume;

    use super::*;

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let mut path = std::env::temp_dir();
            path.push(format!(
                "synap-gc-{}-{}",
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

    fn block(byte: u8) -> Block {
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
            payload: vec![byte],
        }
    }

    fn counts(volume: &Volume) -> (u64, u64) {
        let txn = volume.database().begin_read().unwrap();
        let nodes = txn.open_table(NODES).unwrap().len().unwrap();
        let blocks = txn.open_table(BLOCKS).unwrap().len().unwrap();
        (nodes, blocks)
    }

    #[test]
    fn discarded_draft_garbage_returns_to_baseline() {
        let file = TempFile::new();
        let created = Volume::create(&file.path, MasterCustody::Embedded).unwrap();
        let volume = created.volume;
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block(1)]))
            .unwrap();
        let before = counts(&volume);
        let id = volume.open_draft(1).unwrap();
        volume
            .commit(
                &Volume::draft_root_name(&id),
                None,
                CommitBatch::of_blocks(vec![block(2)]),
            )
            .unwrap();
        assert!(counts(&volume).0 > before.0);
        assert!(counts(&volume).1 > before.1);
        volume.discard_draft(&id).unwrap();
        let report = volume.collect_garbage(MAIN_HISTORY).unwrap();
        assert!(report.nodes_removed > 0);
        assert!(report.blocks_removed > 0);
        assert_eq!(counts(&volume), before);
        assert!(volume.view(MAIN_ROOT).unwrap().entities().unwrap().len() == 1);
    }

    #[test]
    fn a_reclaimed_replay_root_gives_its_blocks_back() {
        let file = TempFile::new();
        let volume = Volume::create(&file.path, MasterCustody::Embedded)
            .unwrap()
            .volume;
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block(1)]))
            .unwrap();
        let before = counts(&volume);
        let name = volume.fork_replay_root("crashed-draft").unwrap();
        volume
            .commit(&name, None, CommitBatch::of_blocks(vec![block(2)]))
            .unwrap();
        assert!(counts(&volume).1 > before.1);
        // 崩溃后的重启：卷是独占打开的，遗留的重放根归这次打开回收。
        assert_eq!(volume.reclaim_replay_roots().unwrap(), vec![name.clone()]);
        assert!(volume.root(&name).unwrap().is_none());
        let report = volume.collect_garbage(MAIN_HISTORY).unwrap();
        assert!(report.blocks_removed > 0, "{report:?}");
        assert_eq!(counts(&volume), before);
        assert_eq!(volume.view(MAIN_ROOT).unwrap().entities().unwrap().len(), 1);
    }

    #[test]
    fn reusing_unreachable_content_during_collection_keeps_it() {
        let file = TempFile::new();
        let volume = Volume::create(&file.path, MasterCustody::Embedded)
            .unwrap()
            .volume;
        let block = block(9);
        let hash = block.hash().unwrap();
        let draft = volume.open_draft(1).unwrap();
        volume
            .commit(
                &Volume::draft_root_name(&draft),
                None,
                CommitBatch::of_blocks(vec![block.clone()]),
            )
            .unwrap();
        volume.discard_draft(&draft).unwrap();
        volume
            .collect_garbage_with(1, || {
                volume
                    .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block.clone()]))
                    .unwrap();
            })
            .unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.heads(&block.header.entity_id).unwrap(), vec![hash]);
        assert_eq!(view.block(&hash).unwrap().unwrap().hash().unwrap(), hash);
        assert_eq!(volume.blockset_ids().unwrap().len(), 1);
    }

    #[test]
    fn writes_during_collection_are_kept() {
        let file = TempFile::new();
        let created = Volume::create(&file.path, MasterCustody::Embedded).unwrap();
        let volume = created.volume;
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block(1)]))
            .unwrap();
        volume
            .collect_garbage_with(MAIN_HISTORY, || {
                volume
                    .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block(9)]))
                    .unwrap();
            })
            .unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.entities().unwrap().len(), 2);
        let again = volume.collect_garbage(MAIN_HISTORY).unwrap();
        assert_eq!(again.blocks_removed, 0);
        assert_eq!(volume.view(MAIN_ROOT).unwrap().entities().unwrap().len(), 2);
    }
}
