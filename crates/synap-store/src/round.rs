//! 轮次：把一次提交里多个命名空间的投影变更一次落盘，并通知监听者。
//!
//! 驱动在提交里跑：[`World`] 给出两个根之间变化的实体，
//! 驱动为每个变化的实体算出各命名空间要写的行，提交把行和新根一起落盘。
//! 驱动返回错误时整个提交回滚：根保持原样，下次提交会重试同一批变更。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use synap_core::{Block, EntityId, IndexKey, KeyComponent, ProjNamespace};

use crate::error::StoreError;
use crate::projection::{self, IndexRead, KeyWindow, ProjChange, ProjRow};
use crate::volume::Volume;

/// 一个实体在新旧两个根之间的头块。`before` 是旧根处的头，`after` 是新根处的头。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityUnit {
    /// 哪个实体。
    pub entity: EntityId,
    /// 旧根处的头。新根里才出现的实体，这里是空的。
    pub before: Vec<Block>,
    /// 新根处的头。
    pub after: Vec<Block>,
}

/// 一个实体在新根处的全部当前块。缺命名空间的驱动用它做全量重建。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityState {
    /// 哪个实体。
    pub entity: EntityId,
    /// 新根处的全部当前块。
    pub blocks: Vec<Block>,
}

/// 交给驱动的世界：一次提交前后两个根之间变了的实体。
///
/// 全量实体只有缺命名空间、要整棵重建时才用得到，所以按需读（[`World::all`]）。
/// 旧索引按键回读用 [`World::row`] 和 [`World::prefix`]；整表仍是 [`World::rows`]。
pub struct World<'a> {
    changed: Vec<EntityUnit>,
    existing: &'a BTreeSet<ProjNamespace>,
    all: &'a dyn Fn() -> Result<Vec<EntityState>, StoreError>,
    index: &'a dyn IndexRead,
}

impl<'a> World<'a> {
    pub(crate) fn new(
        changed: Vec<EntityUnit>,
        existing: &'a BTreeSet<ProjNamespace>,
        all: &'a dyn Fn() -> Result<Vec<EntityState>, StoreError>,
        index: &'a dyn IndexRead,
    ) -> Self {
        Self {
            changed,
            existing,
            all,
            index,
        }
    }

    /// 两个根之间头块变了的实体。
    pub fn changed(&self) -> &[EntityUnit] {
        &self.changed
    }

    /// 这个命名空间在旧根里已经有树。没有的要用 [`World::all`] 整棵建。
    pub fn has(&self, namespace: &ProjNamespace) -> bool {
        self.existing.contains(namespace)
    }

    /// 新根上的全部实体和它们的当前块。每次调用都会读一遍整个 heads 树。
    pub fn all(&self) -> Result<Vec<EntityState>, StoreError> {
        (self.all)()
    }

    /// 这个命名空间在旧根上已有的全部行。驱动算不出某条实体的旧行时，
    /// 用它把这些行撤销掉，别把空集当成“旧状态已知”。
    ///
    /// 读失败说明这棵投影树本身不可读；提交应当整体回滚。
    /// 重建时这棵旧树仍能读到；点查和前缀则把命名空间当成还没有。
    pub fn rows(&self, namespace: &ProjNamespace) -> Result<Vec<ProjRow>, StoreError> {
        self.index.rows(namespace)
    }

    /// 旧根上这一行的覆盖值。键不存在是 `None`。
    ///
    /// 命名空间不在旧根上时也是 `None`，重建时一律如此。
    pub fn row(
        &self,
        namespace: &ProjNamespace,
        key: &IndexKey,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        if !self.has(namespace) {
            return Ok(None);
        }
        self.index.row(namespace, key)
    }

    /// 旧根上排序键以这些完整分量开头的行，最多 `limit` 条，按编码升序。
    ///
    /// 前缀的每个元素都是一整段排序分量。空前缀覆盖该命名空间的全部行。
    /// `limit` 为 0，或命名空间不在旧根上（含重建），返回空。
    pub fn prefix(
        &self,
        namespace: &ProjNamespace,
        prefix: &[KeyComponent],
        limit: usize,
    ) -> Result<Vec<ProjRow>, StoreError> {
        if !self.has(namespace) {
            return Ok(Vec::new());
        }
        self.index.prefix(namespace, prefix, limit)
    }
}

/// 一个命名空间在一次提交里要写的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceWrite {
    /// 写到哪个投影。
    pub namespace: ProjNamespace,
    /// 行变更。同一键多次出现时后者生效。
    pub ops: Vec<ProjChange>,
}

/// runtime 登记的计算图。store 不关心里面有哪些算子，只在提交里调它。
pub trait ProjectionDriver: Send + Sync {
    /// 这个驱动维护的全部命名空间。根的投影映射里不在这里面的，提交时摘掉。
    fn namespaces(&self) -> BTreeSet<ProjNamespace>;
    /// 旧树的输入语义已变，不能再根据头块差异增量更新。与本批写入在同一事务重算。
    fn requires_rebuild(&self) -> bool {
        false
    }
    /// 按 `World` 算出这次提交要写的行。返回错误则整个提交回滚。
    fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError>;
}

/// 一次提交后，落在监听区间里的行变更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    /// 哪个投影。
    pub namespace: ProjNamespace,
    /// 命中的变更，顺序与提交时一致。
    pub changes: Vec<ProjChange>,
}

/// 一段键区间的监听。放下就解除。
pub struct Watch {
    id: u64,
    rx: Receiver<WatchEvent>,
    coord: Arc<LoopState>,
}

impl Watch {
    /// 取一条已经送到的通知。没有则是 `None`。
    pub fn try_recv(&self) -> Option<WatchEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(mut watches) = self.coord.watches.lock() {
            watches.remove(&self.id);
        }
    }
}

struct WatchReg {
    namespace: ProjNamespace,
    window: KeyWindow,
    tx: Sender<WatchEvent>,
}

pub(crate) struct LoopState {
    driver: Mutex<Option<Arc<dyn ProjectionDriver>>>,
    watches: Mutex<BTreeMap<u64, WatchReg>>,
    next_watch: AtomicU64,
    committing: AtomicBool,
    pub(crate) gc_work: AtomicUsize,
}

impl LoopState {
    pub(crate) fn new() -> Self {
        Self {
            driver: Mutex::new(None),
            watches: Mutex::new(BTreeMap::new()),
            next_watch: AtomicU64::new(1),
            committing: AtomicBool::new(false),
            gc_work: AtomicUsize::new(0),
        }
    }

    /// 拿住当前登记的驱动。提交里调。
    pub(crate) fn driver(&self) -> Result<Option<Arc<dyn ProjectionDriver>>, StoreError> {
        Ok(self.driver.lock().map_err(|_| StoreError::Poison)?.clone())
    }

    /// 占住提交位：同一次提交里重入会把 redb 写事务卡死，先拦下来。
    pub(crate) fn begin(&self) -> Result<CommitGuard<'_>, StoreError> {
        if self.committing.swap(true, Ordering::AcqRel) {
            return Err(StoreError::Reentrant);
        }
        Ok(CommitGuard {
            flag: &self.committing,
        })
    }
}

pub(crate) struct CommitGuard<'a> {
    flag: &'a AtomicBool,
}

impl Drop for CommitGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// 提交成功后，把落在监听区间里的行变更送出去。发送失败（接收端已丢）不算错。
pub(crate) fn notify(coord: &LoopState, writes: &[NamespaceWrite]) -> Result<(), StoreError> {
    let watches = coord.watches.lock().map_err(|_| StoreError::Poison)?;
    for write in writes {
        for reg in watches.values() {
            if reg.namespace != write.namespace {
                continue;
            }
            let mut changes = Vec::new();
            for op in &write.ops {
                if projection::key_in_window(&write.namespace, &reg.window, op.key())? {
                    changes.push(op.clone());
                }
            }
            if changes.is_empty() {
                continue;
            }
            let _ = reg.tx.send(WatchEvent {
                namespace: write.namespace.clone(),
                changes,
            });
        }
    }
    Ok(())
}

impl Volume {
    /// 登记计算图。传 `None` 则摄入只写块。
    pub fn set_driver(&self, driver: Option<Arc<dyn ProjectionDriver>>) -> Result<(), StoreError> {
        *self.coord.driver.lock().map_err(|_| StoreError::Poison)? = driver;
        Ok(())
    }

    /// 监听一个投影的键区间。通知在提交成功之后送到。
    pub fn watch(&self, namespace: ProjNamespace, window: KeyWindow) -> Result<Watch, StoreError> {
        let id = self.coord.next_watch.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.coord
            .watches
            .lock()
            .map_err(|_| StoreError::Poison)?
            .insert(
                id,
                WatchReg {
                    namespace,
                    window,
                    tx,
                },
            );
        Ok(Watch {
            id,
            rx,
            coord: Arc::clone(&self.coord),
        })
    }
}

#[cfg(test)]
mod tests {
    use synap_core::BlockHash;

    use super::*;
    use crate::commit::CommitBatch;
    use crate::roots::{RootRecord, MAIN_ROOT};
    use crate::testing::{block, eid, key, ns, TempDir};

    /// `plan` 看到的一批实体写入：实体、读集、写集。
    type SeenWrites = Vec<(EntityId, Vec<BlockHash>, Vec<BlockHash>)>;

    /// 记下每次 `plan` 看到的变化，不写任何行。
    #[derive(Default)]
    struct Capture {
        seen: Mutex<Vec<SeenWrites>>,
    }

    impl ProjectionDriver for Capture {
        fn namespaces(&self) -> BTreeSet<ProjNamespace> {
            BTreeSet::new()
        }

        fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
            let hashes = |blocks: &[Block]| -> Vec<BlockHash> {
                let mut out: Vec<_> = blocks.iter().map(|b| b.hash().unwrap()).collect();
                out.sort();
                out
            };
            let changed = world
                .changed()
                .iter()
                .map(|unit| (unit.entity, hashes(&unit.before), hashes(&unit.after)))
                .collect();
            self.seen.lock().unwrap().push(changed);
            Ok(vec![])
        }
    }

    /// 每个变化的实体写一行。
    struct OneRow {
        namespace: ProjNamespace,
    }

    impl ProjectionDriver for OneRow {
        fn namespaces(&self) -> BTreeSet<ProjNamespace> {
            BTreeSet::from([self.namespace.clone()])
        }

        fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
            let ops = world
                .changed()
                .iter()
                .map(|unit| ProjChange::Put {
                    key: key(unit.entity, 1),
                    value: vec![unit.after.len() as u8],
                })
                .collect();
            Ok(vec![NamespaceWrite {
                namespace: self.namespace.clone(),
                ops,
            }])
        }
    }

    fn batch(blocks: Vec<Block>) -> CommitBatch {
        CommitBatch {
            blocks,
            ..CommitBatch::default()
        }
    }

    #[test]
    fn world_changed_matches_brute_force() {
        let dir = TempDir::new("round");
        let volume = dir.volume();
        let capture = Arc::new(Capture::default());
        volume.set_driver(Some(capture.clone())).unwrap();

        // 第一轮：两个实体各一块。
        let (a, b, c) = (eid(1), eid(2), eid(3));
        let first = volume
            .commit(
                MAIN_ROOT,
                None,
                batch(vec![block(a, vec![], b"a1"), block(b, vec![], b"b1")]),
            )
            .unwrap();
        assert_eq!(first.accepted, 2);

        // 第二轮：a 追一块，c 是新实体。
        let before = volume.view(MAIN_ROOT).unwrap();
        let a1 = before.heads(&a).unwrap().pop().unwrap();
        volume
            .commit(
                MAIN_ROOT,
                Some(first.root),
                batch(vec![block(a, vec![a1], b"a2"), block(c, vec![], b"c1")]),
            )
            .unwrap();

        // 逐实体比较新旧视图的头块。
        let after = volume.view(MAIN_ROOT).unwrap();
        let mut expected = Vec::new();
        for entity in [a, b, c] {
            let mut old = before.heads(&entity).unwrap();
            let mut new = after.heads(&entity).unwrap();
            old.sort();
            new.sort();
            if old != new {
                expected.push((entity, old, new));
            }
        }
        let seen = capture.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].len(), 2);
        assert_eq!(seen[1], expected);
    }

    #[test]
    fn expected_root_rejects_stale() {
        let dir = TempDir::new("round");
        let volume = dir.volume();
        let a = eid(1);
        let first = volume
            .commit(MAIN_ROOT, None, batch(vec![block(a, vec![], b"a1")]))
            .unwrap();
        let a1 = volume
            .view(MAIN_ROOT)
            .unwrap()
            .heads(&a)
            .unwrap()
            .pop()
            .unwrap();
        let second = volume
            .commit(
                MAIN_ROOT,
                Some(first.root),
                batch(vec![block(a, vec![a1], b"a2")]),
            )
            .unwrap();
        // 拿着旧期望再提交，被拒绝。
        let err = volume
            .commit(
                MAIN_ROOT,
                Some(first.root),
                batch(vec![block(a, vec![a1], b"a3")]),
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::ExpectedRootMismatch { .. }));
        // 拿着最新的根，重试成功。
        let report = volume
            .commit(
                MAIN_ROOT,
                Some(second.root),
                batch(vec![block(a, vec![a1], b"a3")]),
            )
            .unwrap();
        assert_eq!((report.accepted, report.skipped), (1, 0));
        assert_ne!(report.root, second.root);
    }

    #[test]
    fn watch_receives_committed_changes() {
        let dir = TempDir::new("round");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(OneRow {
                namespace: namespace.clone(),
            })))
            .unwrap();
        let watch = volume.watch(namespace.clone(), KeyWindow::All).unwrap();
        let other = volume.watch(ns("other"), KeyWindow::All).unwrap();

        // 草稿上的提交不惊动监听者。
        volume
            .commit("draft/x", None, batch(vec![block(eid(9), vec![], b"d")]))
            .unwrap();
        assert!(watch.try_recv().is_none());

        volume
            .commit(MAIN_ROOT, None, batch(vec![block(eid(1), vec![], b"a1")]))
            .unwrap();
        let event = watch.try_recv().expect("watch must fire");
        assert_eq!(event.namespace, namespace);
        assert_eq!(event.changes.len(), 1);
        // 别的命名空间的监听收不到。
        assert!(other.try_recv().is_none());
    }

    #[test]
    fn watch_range_filters_inclusive_start_exclusive_end_and_prefix() {
        use synap_core::KeyScalar;

        struct PayloadLenRow {
            namespace: ProjNamespace,
        }

        impl ProjectionDriver for PayloadLenRow {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let ops = world
                    .changed()
                    .iter()
                    .map(|unit| {
                        let len = unit
                            .after
                            .first()
                            .map_or(0, |head| head.payload.len() as i64);
                        ProjChange::Put {
                            key: key(unit.entity, len),
                            value: Vec::new(),
                        }
                    })
                    .collect();
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }

        let dir = TempDir::new("round-range");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(PayloadLenRow {
                namespace: namespace.clone(),
            })))
            .unwrap();
        let watch = volume
            .watch(
                namespace.clone(),
                KeyWindow::Range {
                    prefix: Vec::new(),
                    start: 2,
                    end: 3,
                },
            )
            .unwrap();
        let disjoint = volume
            .watch(
                namespace.clone(),
                KeyWindow::Range {
                    prefix: vec![KeyComponent::asc(KeyScalar::Int(9))],
                    start: 2,
                    end: 3,
                },
            )
            .unwrap();

        // 首分量 1：在下界之外。
        volume
            .commit(MAIN_ROOT, None, batch(vec![block(eid(1), vec![], b"x")]))
            .unwrap();
        assert!(watch.try_recv().is_none());
        assert!(disjoint.try_recv().is_none());

        // 首分量 2：含下界，命中。
        volume
            .commit(MAIN_ROOT, None, batch(vec![block(eid(2), vec![], b"xx")]))
            .unwrap();
        let event = watch.try_recv().expect("range must fire");
        assert_eq!(event.namespace, namespace);
        assert_eq!(event.changes.len(), 1);
        assert!(disjoint.try_recv().is_none());

        // 首分量 3：不含上界。
        volume
            .commit(MAIN_ROOT, None, batch(vec![block(eid(3), vec![], b"xxx")]))
            .unwrap();
        assert!(watch.try_recv().is_none());
        assert!(disjoint.try_recv().is_none());
    }

    #[test]
    fn empty_commit_on_fresh_vault_establishes_root() {
        let dir = TempDir::new("round");
        let volume = dir.volume();
        // 空库上空提交：把空记录写下去。
        let first = volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        assert_eq!(first.accepted, 0);
        assert_eq!(first.root, RootRecord::empty().hash());
        assert_eq!(volume.root(MAIN_ROOT).unwrap(), Some(first.root));
        // 再来一次：根已存在，原样返回。
        let second = volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        assert_eq!(second.root, first.root);
    }
}
