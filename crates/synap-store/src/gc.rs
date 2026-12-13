//! 回收：从留着的根往下标记，删掉其余节点，以及从没进过 main 的块。
//!
//! 留着的根是 main、main 最近的一段历史、打开的草稿和草稿每一步的根。
//! 标记开始之后新写的键不在快照里；根发生变化时停止删除，避免误删重新引用的旧键。

mod scan;

use std::ops::ControlFlow;
use std::sync::{atomic::Ordering, Arc, Weak};

use redb::{ReadableDatabase, ReadableTable};
use serde::Serialize;
use synap_core::{BlockHash, SyncId};

use self::scan::{Garbage, Roots, Scan};
pub use self::scan::{Reachability, Usage};
use crate::error::StoreError;
use crate::round::LoopState;
use crate::tables::{BLOCKS, NODES, ROOTS, SYNC_IDS};
use crate::volume::Volume;

/// 默认留下的 main 根数，含当前这一份。
pub const MAIN_HISTORY: usize = 100;
/// 一次大批量更新或撤下投影之后，不再等空闲窗口。
pub const GC_PRESSURE: usize = 4096;
const DELETE_BATCH: usize = 128;

/// 已提交的删除数。根被替换时放弃剩下的候选，下轮从新快照重算。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GcReport {
    pub nodes_removed: usize,
    pub blocks_removed: usize,
    pub history_removed: usize,
    pub interrupted: bool,
}

/// 文件长度、redb 的逻辑页统计和表内的记录字节是三种口径，不能相加。
#[derive(Debug, Serialize)]
pub struct SpaceUsage {
    pub volume_bytes: u64,
    pub logical_bytes: u64,
    pub allocated_page_bytes: u64,
    pub stored_bytes: u64,
    pub metadata_bytes: u64,
    /// redb counts both free pages and unused space inside pages.
    pub fragmented_bytes: u64,
    pub reachability: Reachability,
}

/// 可中断的一轮回收。扫描只持有读快照，扫完释放它，再分批拿写锁。
pub struct GcCycle {
    owner: Weak<LoopState>,
    keep: usize,
    roots: Roots,
    scan: Option<Box<Scan>>,
    garbage: Garbage,
    report: GcReport,
}

impl Volume {
    /// 只用于调度。多次变动可以合并，不能拿这个数判断节点是否存活。
    pub(crate) fn note_gc_work(&self, weight: usize) {
        self.coord
            .gc_work
            .fetch_add(weight.max(1), Ordering::Relaxed);
    }

    /// 本次打开以来累计的写入压力。宿主只比较两次采样的差。
    pub fn gc_work(&self) -> usize {
        self.coord.gc_work.load(Ordering::Relaxed)
    }

    /// 显式诊断。与回收共用标记逻辑，不提交写事务，不触发迁移。
    pub fn space_usage(&self, keep_history: usize) -> Result<SpaceUsage, StoreError> {
        // redb 只在写事务上提供整库统计。锁内同时取读快照，随后释放写锁。
        let writer = self.database().begin_write()?;
        let stats = writer.stats()?;
        let txn = self.database().begin_read()?;
        let (volume_bytes, logical_bytes) = self.storage_lengths()?;
        writer.abort()?;
        let roots = Roots::read(&txn, keep_history.max(1))?;
        let mut scan = Scan::new(txn, &roots)?;
        while !scan.advance(self, &roots, false)? {}
        Ok(SpaceUsage {
            volume_bytes,
            logical_bytes,
            allocated_page_bytes: stats.allocated_pages() * stats.page_size() as u64,
            stored_bytes: stats.stored_bytes(),
            metadata_bytes: stats.metadata_bytes(),
            fragmented_bytes: stats.fragmented_bytes(),
            reachability: scan.usage,
        })
    }

    /// 创建一个可在库线程上分片推进的任务。放弃任务时未提交的候选不会删除。
    pub fn start_gc(&self, keep_history: usize) -> Result<GcCycle, StoreError> {
        let keep = keep_history.max(1);
        let txn = self.database().begin_read()?;
        let roots = Roots::read(&txn, keep)?;
        Ok(GcCycle {
            owner: Arc::downgrade(&self.coord),
            keep,
            scan: Some(Box::new(Scan::new(txn, &roots)?)),
            roots,
            garbage: Garbage::default(),
            report: GcReport::default(),
        })
    }

    /// 同步跑一轮完整的回收，供独占维护使用。
    pub fn collect_garbage(&self, keep_history: usize) -> Result<GcReport, StoreError> {
        self.collect_garbage_with(keep_history, || {})
    }

    /// 在标记完成后、删除前运行回调，供验证并发写入保护使用。
    pub fn collect_garbage_with(
        &self,
        keep_history: usize,
        before_delete: impl FnOnce(),
    ) -> Result<GcReport, StoreError> {
        let mut cycle = self.start_gc(keep_history)?;
        while cycle.scan.is_some() {
            cycle.scan_slice(self)?;
        }
        before_delete();
        loop {
            match cycle.step(self)? {
                ControlFlow::Continue(next) => cycle = next,
                ControlFlow::Break(report) => return Ok(report),
            }
        }
    }
}

impl GcCycle {
    fn scan_slice(&mut self, volume: &Volume) -> Result<(), StoreError> {
        if let Some(mut scan) = self.scan.take() {
            if scan.advance(volume, &self.roots, true)? {
                self.garbage = scan.garbage;
            } else {
                self.scan = Some(scan);
            }
        }
        Ok(())
    }

    /// 一次只做一片标记或一批删除。错误后任务作废，不能沿用部分标记。
    pub fn step(mut self, volume: &Volume) -> Result<ControlFlow<GcReport, Self>, StoreError> {
        if !self.owner.ptr_eq(&Arc::downgrade(&volume.coord)) {
            return Err(StoreError::CorruptValue);
        }
        if self.scan.is_some() {
            self.scan_slice(volume)?;
            return Ok(ControlFlow::Continue(self));
        }
        let Garbage {
            history,
            nodes,
            blocks,
        } = &mut self.garbage;
        if history.is_empty() && nodes.is_empty() && blocks.is_empty() {
            return Ok(ControlFlow::Break(self.report));
        }

        // 在写锁内重读根：并发提交可能复用了快照里已经不可达的同一个哈希。
        let txn = volume.database().begin_write()?;
        if Roots::read(&volume.database().begin_read()?, self.keep)? != self.roots {
            txn.abort()?;
            self.report.interrupted = true;
            return Ok(ControlFlow::Break(self.report));
        }
        // 历史记录先摘掉，任何批次之间退出都不会留下指向已删节点的历史记录。
        if !history.is_empty() {
            let mut table = txn.open_table(ROOTS)?;
            for key in history.drain(history.len().saturating_sub(DELETE_BATCH)..) {
                self.report.history_removed += usize::from(table.remove(key.as_slice())?.is_some());
            }
        } else if !nodes.is_empty() {
            let mut table = txn.open_table(NODES)?;
            for key in nodes.drain(nodes.len().saturating_sub(DELETE_BATCH)..) {
                self.report.nodes_removed += usize::from(table.remove(key)?.is_some());
            }
        } else {
            let mut table = txn.open_table(BLOCKS)?;
            let ids = txn.open_table(SYNC_IDS)?;
            let sync_key = volume.sync_key();
            for key in blocks.drain(blocks.len().saturating_sub(DELETE_BATCH)..) {
                let id = SyncId::derive(&BlockHash::from_bytes(key), &sync_key);
                if ids.get(id.as_bytes())?.is_none() {
                    self.report.blocks_removed += usize::from(table.remove(key)?.is_some());
                }
            }
        }
        txn.commit()?;
        Ok(ControlFlow::Continue(self))
    }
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
    fn a_draft_owns_its_ancestors_even_without_main_history_or_undo_steps() {
        let dir = crate::testing::TempDir::new("gc-parent");
        let volume = dir.volume();
        let draft = volume.open_draft(1).unwrap();
        let name = Volume::draft_root_name(&draft);
        let a = block(1);
        let entity = a.header.entity_id;
        let parent = a.hash().unwrap();
        let b = crate::testing::block(entity, vec![parent], b"revised");
        let head = b.hash().unwrap();
        volume
            .commit(&name, None, CommitBatch::of_blocks(vec![b, a]))
            .unwrap();
        assert_eq!(volume.collect_garbage(1).unwrap().blocks_removed, 0);
        let view = volume.view(&name).unwrap();
        assert_eq!(view.heads(&entity).unwrap(), vec![head]);
        assert_eq!(
            view.block(&head).unwrap().unwrap().header.parents,
            vec![parent]
        );
        assert!(view.block(&parent).unwrap().is_some());
        volume.discard_draft(&draft).unwrap();
        assert_eq!(volume.collect_garbage(1).unwrap().blocks_removed, 2);
        assert!(volume
            .view(MAIN_ROOT)
            .unwrap()
            .block(&parent)
            .unwrap()
            .is_none());
    }

    #[test]
    fn offline_edits_converge_without_sharing_a_local_root_history() {
        let phone = crate::testing::TempDir::new("gc-phone");
        let desktop = crate::testing::TempDir::new("gc-desktop");
        let a = phone.volume();
        let b = desktop.volume();
        let base = block(0);
        let entity = base.header.entity_id;
        let parent = base.hash().unwrap();
        let edit = crate::testing::block(entity, vec![parent], b"offline edit");
        let mut migration = crate::testing::block(entity, vec![parent], b"migrated");
        migration.header.schema_version = BlockHash::from_bytes([7; 32]);
        let mut heads = vec![edit.hash().unwrap(), migration.hash().unwrap()];
        heads.sort_unstable();

        for (volume, first, second) in [(&a, &edit, &migration), (&b, &migration, &edit)] {
            for change in [&base, first, second] {
                volume
                    .commit(
                        MAIN_ROOT,
                        None,
                        CommitBatch::of_blocks(vec![change.clone()]),
                    )
                    .unwrap();
            }
            volume.collect_garbage(1).unwrap();
            assert_eq!(
                volume.view(MAIN_ROOT).unwrap().heads(&entity).unwrap(),
                heads
            );
            let merged = crate::testing::block(entity, heads.clone(), b"resolved");
            let resolved = merged.hash().unwrap();
            volume
                .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![merged]))
                .unwrap();
            volume.collect_garbage(1).unwrap();
            let view = volume.view(MAIN_ROOT).unwrap();
            assert_eq!(view.heads(&entity).unwrap(), vec![resolved]);
            assert_eq!(
                view.block(&resolved).unwrap().unwrap().header.parents,
                heads
            );
            for hash in [parent, heads[0], heads[1]] {
                assert!(view.block(&hash).unwrap().is_some());
            }
        }
    }

    #[test]
    fn history_is_charged_once_and_open_views_outlive_collection() {
        let dir = crate::testing::TempDir::new("gc-retention");
        let volume = dir.volume();
        let first = block(1);
        let id = first.header.entity_id;
        let hash = first.hash().unwrap();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![first]))
            .unwrap();
        let old = volume.view(MAIN_ROOT).unwrap();
        let second = crate::testing::block(id, vec![hash], b"after");
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![second]))
            .unwrap();
        let root = volume.root(MAIN_ROOT).unwrap();
        let both = volume.space_usage(2).unwrap().reachability;
        assert!(both.history_only_nodes.bytes > 0);
        assert_eq!(both.reclaimable_nodes.count, 0);
        let current = volume.space_usage(1).unwrap().reachability;
        assert_eq!(
            current.reclaimable_nodes.bytes,
            both.history_only_nodes.bytes
        );
        assert_eq!(current.retained_blocks.count, 2);
        assert_eq!(current.reclaimable_history.count, 1);
        assert_eq!(volume.root(MAIN_ROOT).unwrap(), root);
        let report = volume.collect_garbage(1).unwrap();
        assert_eq!(report.history_removed, 1);
        assert_eq!(report.nodes_removed as u64, current.reclaimable_nodes.count);
        assert_eq!(old.heads(&id).unwrap(), vec![hash]);
        assert_eq!(volume.root(MAIN_ROOT).unwrap(), root);
        assert!(volume
            .view(MAIN_ROOT)
            .unwrap()
            .block(&hash)
            .unwrap()
            .is_some());
        assert_eq!(volume.collect_garbage(1).unwrap(), GcReport::default());
    }

    #[test]
    fn snapshot_and_undo_log_pin_nodes_until_the_last_reference_is_dropped() {
        let dir = crate::testing::TempDir::new("gc-undo");
        let volume = dir.volume();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block(1)]))
            .unwrap();
        let draft = volume.open_draft(1).unwrap();
        let name = Volume::draft_root_name(&draft);
        let base = volume.root(&name).unwrap();
        let mut first = None;
        for n in [2, 3] {
            let step = crate::DraftStepCommit {
                draft: draft.clone(),
                now_ms: n.into(),
                step: crate::DraftStep {
                    tool: "construct".into(),
                    args: serde_json::json!({}),
                    ok: true,
                    error: None,
                    created: vec![],
                    reads: vec![],
                    writes: vec![],
                    queries: vec![],
                    root_after: None,
                    deps: Vec::new(),
                },
            };
            volume
                .commit_draft_step(None, CommitBatch::of_blocks(vec![block(n)]), step)
                .unwrap();
            first.get_or_insert(volume.root(&name).unwrap().unwrap());
        }
        volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block(4)]))
            .unwrap();
        volume.collect_garbage(1).unwrap();
        volume.undo_draft(&draft, 1, 4).unwrap();
        assert_eq!(volume.root(&name).unwrap(), first);
        assert_eq!(volume.view(&name).unwrap().entities().unwrap().len(), 2);
        assert_eq!(volume.collect_garbage(1).unwrap().blocks_removed, 1);
        volume.undo_draft(&draft, 1, 5).unwrap();
        assert_eq!(volume.root(&name).unwrap(), base);
        assert_eq!(volume.view(&name).unwrap().entities().unwrap().len(), 1);
        assert_eq!(volume.collect_garbage(1).unwrap().blocks_removed, 1);
        assert!(volume
            .list_drafts(6 + crate::DRAFT_TTL_MS)
            .unwrap()
            .is_empty());
        assert!(volume.collect_garbage(1).unwrap().nodes_removed > 0);
        assert_eq!(volume.blockset_ids().unwrap().len(), 2);
    }

    #[test]
    fn interrupted_sweep_keeps_reused_candidates_and_resumes_from_a_new_snapshot() {
        let dir = crate::testing::TempDir::new("gc-interleaved");
        let volume = dir.volume();
        let draft = volume.open_draft(1).unwrap();
        let mut blocks: Vec<_> = (0..=DELETE_BATCH).map(|i| block(i as u8)).collect();
        blocks.sort_by_key(|b| b.hash().unwrap());
        let rescued = blocks[0].clone();
        volume
            .commit(
                &Volume::draft_root_name(&draft),
                None,
                CommitBatch::of_blocks(blocks),
            )
            .unwrap();
        volume.discard_draft(&draft).unwrap();
        let mut cycle = volume.start_gc(1).unwrap();
        loop {
            let ControlFlow::Continue(next) = cycle.step(&volume).unwrap() else {
                panic!("expected more than one delete batch");
            };
            cycle = next;
            if cycle.report.blocks_removed > 0 {
                break;
            }
        }
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![rescued.clone()]),
            )
            .unwrap();
        let result = cycle.step(&volume).unwrap().break_value().unwrap();
        assert!(result.interrupted);
        volume.collect_garbage(1).unwrap();
        assert_eq!(
            volume
                .view(MAIN_ROOT)
                .unwrap()
                .heads(&rescued.header.entity_id)
                .unwrap(),
            vec![rescued.hash().unwrap()]
        );
        assert_eq!(counts(&volume).1, 1);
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
