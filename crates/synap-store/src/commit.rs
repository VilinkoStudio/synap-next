//! 写：一次提交就是一个 redb 写事务。新块、新节点、`roots` 里那一项的新值一起落盘，
//! 中途任何一步失败，根保持原样。
//!
//! 块表是所有根共用的（内容寻址，存一份）；一个块**在不在某个根里**，
//! 只看那个根的 `blockset` 树。所以去重、找父块都按根来判断，不按块表。

use std::collections::{BTreeMap, BTreeSet};

use redb::ReadableTable;
use synap_core::{tree, Block, BlockHash, EntityId, NodeHash, NodeSource, SyncId};

use crate::crypto::FrameKind;
use crate::draft::{append_step_in_txn, hex as hex_bytes, DraftStepCommit};
use crate::error::StoreError;
use crate::heads::{decode_heads, encode_heads};
use crate::nodes::{PendingNodes, Sealing, WriteNodes};
use crate::projection;
use crate::roots::{load_root, store_root, RootHash, RootRecord, MAIN_ROOT};
use crate::round::{self, EntityState, EntityUnit, ProjectionDriver, World};
use crate::tables::{BLOCKS, ROOTS, SYNC_IDS};
use crate::view::{entity_key, everything, open_block};
use crate::volume::Volume;
use crate::writing::{edit_in_txn, WritingEdit};

/// 一次提交带进来的东西。投影行不在这里：由这次提交带的驱动根据新旧根算出来。
#[derive(Debug, Default)]
pub struct CommitBatch {
    /// 要放进这个根的块。顺序无关，同批的父子关系提交时自己排；已经在根里的跳过。
    pub blocks: Vec<Block>,
    /// 生效定义的变化：`Some(定义块哈希)` 设为生效，`None` 撤下。
    /// 定义块必须已经在这个根里（之前提交的，或者就在本批）。键由运行时编码。
    pub defs: Vec<(Vec<u8>, Option<BlockHash>)>,
}

impl CommitBatch {
    /// 只带块的一批。
    pub fn of_blocks(blocks: Vec<Block>) -> Self {
        Self {
            blocks,
            defs: Vec::new(),
        }
    }
}

/// 一次提交的结果。
#[derive(Debug)]
pub struct CommitReport {
    /// 提交后的根。什么都没变时就是提交前的根。
    pub root: RootHash,
    /// 新进这个根的块数。
    pub accepted: usize,
    /// 已经在这个根里、跳过的块数。
    pub skipped: usize,
}

/// 和新根同一个事务落盘的本机记录。
pub(crate) enum Alongside {
    /// 草稿日志追加一步。
    Step(Box<DraftStepCommit>),
    /// 工作稿收尾。
    Writing(WritingEdit),
}

impl Alongside {
    /// `record` 是提交之后这个根的记录；没有变化时就是原来那一份。
    fn write(self, txn: &redb::WriteTransaction, record: &RootRecord) -> Result<(), StoreError> {
        match self {
            Self::Step(step) => append_step_in_txn(txn, *step, hex_bytes(&record.encode())),
            Self::Writing(edit) => edit_in_txn(txn, &edit),
        }
    }
}

impl Volume {
    /// 把一批块提交到一个根：落块，更新 `heads`、`blockset`、`defs`，
    /// 跑登记的投影驱动，写出新根——全在同一个事务里。
    ///
    /// `expected` 是调用方以为的当前根，`None` 表示不核对。和库里的不一致就拒绝，
    /// 调用方重读再试。驱动报错时整个提交回滚。
    pub fn commit(
        &self,
        root_name: &str,
        expected: Option<RootHash>,
        batch: CommitBatch,
    ) -> Result<CommitReport, StoreError> {
        let driver = self.coord.driver()?;
        self.commit_impl(root_name, expected, batch, driver.as_deref(), None, false)
    }

    /// 用调用方给的定义算投影，不动登记的默认驱动。
    pub fn commit_with_driver(
        &self,
        root_name: &str,
        expected: Option<RootHash>,
        batch: CommitBatch,
        driver: &dyn ProjectionDriver,
    ) -> Result<CommitReport, StoreError> {
        self.commit_impl(root_name, expected, batch, Some(driver), None, false)
    }

    /// 按当前块重建这个根的全部投影：先摘掉已有命名空间，再让驱动用 `World::all`
    /// 整棵写一遍。块、定义和历史都不动；用于修复旧版本写坏的索引。
    pub fn rebuild_projections(
        &self,
        root_name: &str,
        expected: Option<RootHash>,
        driver: &dyn ProjectionDriver,
    ) -> Result<CommitReport, StoreError> {
        self.commit_impl(
            root_name,
            expected,
            CommitBatch::default(),
            Some(driver),
            None,
            true,
        )
    }

    /// 提交到 `draft/<id>`，并在同一个写事务里把这一步追加进日志。
    ///
    /// 成功的一步只有两种落盘结果：新根和 `root_after` 一起在，或者都不在。
    /// 失败的一步由调用方另记（`root_after` 为空，根不动）。
    pub fn commit_draft_step(
        &self,
        expected: Option<RootHash>,
        batch: CommitBatch,
        step: DraftStepCommit,
    ) -> Result<CommitReport, StoreError> {
        let driver = self.coord.driver()?;
        self.commit_draft_step_with_driver(expected, batch, driver.as_deref(), step)
    }

    /// 同 [`Volume::commit_draft_step`]，但用调用方给的驱动算投影，不动登记的驱动。
    pub fn commit_draft_step_with_driver(
        &self,
        expected: Option<RootHash>,
        batch: CommitBatch,
        driver: Option<&dyn ProjectionDriver>,
        step: DraftStepCommit,
    ) -> Result<CommitReport, StoreError> {
        let root_name = crate::draft::draft_root_name(&step.draft);
        self.commit_draft_step_on_with_driver(&root_name, expected, batch, driver, step)
    }

    /// 同 [`Volume::commit_draft_step_with_driver`]，但根名由调用方显式给出。
    /// 和 `step.draft` 推出的根不一致时拒绝：日志和块不能落进两个根。
    pub fn commit_draft_step_on_with_driver(
        &self,
        root_name: &str,
        expected: Option<RootHash>,
        batch: CommitBatch,
        driver: Option<&dyn ProjectionDriver>,
        step: DraftStepCommit,
    ) -> Result<CommitReport, StoreError> {
        if crate::draft::draft_root_name(&step.draft) != root_name {
            return Err(StoreError::DraftRootMismatch(root_name.to_owned()));
        }
        self.commit_impl(
            root_name,
            expected,
            batch,
            driver,
            Some(Alongside::Step(Box::new(step))),
            false,
        )
    }

    pub(crate) fn commit_impl(
        &self,
        root_name: &str,
        expected: Option<RootHash>,
        batch: CommitBatch,
        driver: Option<&dyn ProjectionDriver>,
        alongside: Option<Alongside>,
        rebuild: bool,
    ) -> Result<CommitReport, StoreError> {
        let _guard = self.coord.begin()?;
        let txn = self.database().begin_write()?;
        let current = load_root(&txn.open_table(ROOTS)?, root_name)?;
        if let Some(want) = expected {
            let actual = current.as_ref().map(|(_, hash)| *hash);
            if actual != Some(want) {
                return Err(StoreError::ExpectedRootMismatch {
                    expected: want,
                    actual,
                });
            }
        }
        let (old, old_hash) = match current {
            Some((record, hash)) => (record, Some(hash)),
            None => (RootRecord::empty(), None),
        };

        let codec = self.frame_codec();
        let sync_key = self.sync_key();
        let plain = WriteNodes::new(&txn, Sealing::Plain);
        let sealed = WriteNodes::new(&txn, self.sealing());
        let in_root = |plain: &WriteNodes<'_>, hash: &BlockHash| -> Result<bool, StoreError> {
            let id = SyncId::derive(hash, &sync_key);
            Ok(tree::get(plain, old.blockset, id.as_bytes())?.is_some())
        };

        // 1. 挑出这个根里还没有的块，父块排在子块前面。
        let mut fresh = Vec::new();
        let mut skipped = 0;
        let mut in_batch = BTreeSet::new();
        for block in batch.blocks {
            let hash = block.hash()?;
            if !in_batch.insert(hash) || in_root(&plain, &hash)? {
                skipped += 1;
                continue;
            }
            fresh.push((hash, block));
        }
        let fresh = parents_first(fresh, |parent| in_root(&plain, parent))?;

        // 2. 块帧落盘（别的根已经写过的不重写），再核对父块的实体和 Schema。
        {
            let mut blocks = txn.open_table(BLOCKS)?;
            for (hash, block) in &fresh {
                if blocks.get(hash.as_bytes())?.is_none() {
                    let frame = codec.seal(FrameKind::Block, &block.canonical_bytes()?)?;
                    blocks.insert(hash.as_bytes(), frame.as_slice())?;
                }
            }
            for (_, block) in &fresh {
                for parent in block.sorted_parents() {
                    let guard = blocks
                        .get(parent.as_bytes())?
                        .ok_or(StoreError::MissingParent)?;
                    let parent = open_block(&codec, guard.value())?;
                    if parent.header.entity_id != block.header.entity_id {
                        return Err(StoreError::ParentEntity);
                    }
                    if parent.header.schema_id != block.header.schema_id {
                        return Err(StoreError::SchemaMismatch);
                    }
                }
            }
        }

        // 3. heads：每个块顶替它的父块。
        let mut heads_root = old.heads;
        let mut touched: BTreeMap<EntityId, Vec<BlockHash>> = BTreeMap::new();
        for (hash, block) in &fresh {
            let entity = block.header.entity_id;
            let heads = match touched.entry(entity) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let stored = tree::get(&sealed, old.heads, entity.as_bytes())?;
                    entry.insert(stored.as_deref().map_or(Ok(Vec::new()), decode_heads)?)
                }
            };
            let parents = block.sorted_parents();
            heads.retain(|head| !parents.contains(head));
            heads.push(*hash);
            heads.sort_unstable();
            heads.dedup();
        }
        // 整批按键排好、一次改树：被后续块取代的中间节点不落盘。
        let mut head_ops = Vec::with_capacity(touched.len());
        for (entity, heads) in &touched {
            head_ops.push((entity.as_bytes().to_vec(), Some(encode_heads(heads)?)));
        }
        let mut pending = PendingNodes::new(&txn, self.sealing());
        heads_root = tree::edit_batch(&mut pending, heads_root, head_ops)?.root;
        pending.flush(heads_root)?;

        // 4. blockset 只含同步身份，和盲中继上的树完全相同。
        //    `sync_ids` 只在 main 上记：进过 main 的块永远不删，草稿里的块不在这张表里。
        let mut blockset_root = old.blockset;
        {
            let mut sync_ids = txn.open_table(SYNC_IDS)?;
            let mut ids = Vec::with_capacity(fresh.len());
            for (hash, _) in &fresh {
                let id = SyncId::derive(hash, &sync_key);
                ids.push((id.as_bytes().to_vec(), Some(Vec::new())));
                if root_name == MAIN_ROOT {
                    sync_ids.insert(id.as_bytes(), hash.as_bytes())?;
                }
            }
            let mut pending = PendingNodes::new(&txn, Sealing::Plain);
            blockset_root = tree::edit_batch(&mut pending, blockset_root, ids)?.root;
            pending.flush(blockset_root)?;
        }

        // 5. defs。指向的定义块必须在新的 blockset 里。同一键多次出现时后者生效。
        let defs_touched = batch.defs.len();
        let mut def_ops = Vec::with_capacity(defs_touched);
        for (key, change) in batch.defs {
            match change {
                Some(hash) => {
                    let id = SyncId::derive(&hash, &sync_key);
                    if tree::get(&plain, blockset_root, id.as_bytes())?.is_none() {
                        return Err(StoreError::MissingBlock);
                    }
                    def_ops.push((key, Some(hash.as_bytes().to_vec())));
                }
                None => def_ops.push((key, None)),
            }
        }
        let mut pending = PendingNodes::new(&txn, self.sealing());
        let defs_root = tree::edit_batch(&mut pending, old.defs, def_ops)?.root;
        pending.flush(defs_root)?;

        // 6. 投影：驱动看新旧两个 heads 树的差异，算出各命名空间的行；
        //    映射里驱动不再维护的命名空间（定义变了、插件停了）在这次提交里摘掉。
        //    行树和映射各只写一次：新树走批量构建，已有树走批量编辑。
        let rebuild = rebuild || driver.is_some_and(ProjectionDriver::requires_rebuild);
        let mut projections_root = old.projections;
        let mut writes = Vec::new();
        let mut invalidated = rebuild;
        if let Some(driver) = driver {
            let mut existing = projection::namespaces(&sealed, old.projections)?;
            // 重建时所有命名空间都会重新算，不需要驱动再报一次清单。
            let live = if rebuild {
                BTreeSet::new()
            } else {
                driver.namespaces()
            };
            let mut map_ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
            if rebuild {
                for namespace in &existing {
                    map_ops.push((projection::map_key(namespace)?, None));
                }
                existing.clear();
            } else {
                for namespace in existing.difference(&live) {
                    map_ops.push((projection::map_key(namespace)?, None));
                    invalidated = true;
                }
            }
            let fetch = |hash: &BlockHash| -> Result<Block, StoreError> {
                let blocks = txn.open_table(BLOCKS)?;
                let guard = blocks
                    .get(hash.as_bytes())?
                    .ok_or(StoreError::CorruptValue)?;
                open_block(&codec, guard.value())
            };
            let changed = if rebuild {
                Vec::new()
            } else {
                changed_entities(&sealed, old.heads, heads_root, &fetch)?
            };
            let all = || current_entities(&sealed, heads_root, &fetch);
            let index = projection::IndexSnapshot {
                nodes: &sealed,
                map: old.projections,
            };
            let world = World::new(changed, &existing, &all, &index);
            writes = driver.plan(&world)?;
            let mut seen = BTreeSet::new();
            for write in &writes {
                if !seen.insert(&write.namespace) {
                    return Err(StoreError::DuplicateNamespace);
                }
                let map_key = projection::map_key(&write.namespace)?;
                // 重建或刚摘掉的命名空间没有旧行可复用；否则按旧映射读原位重建。
                let previous = if rebuild || !live.contains(&write.namespace) {
                    None
                } else {
                    projection::map_root(tree::get(&sealed, old.projections, &map_key)?)?
                };
                let mut pending = PendingNodes::new(&txn, self.sealing());
                let root =
                    projection::apply_rows(&mut pending, previous, &write.namespace, &write.ops)?;
                pending.flush(root)?;
                map_ops.push((map_key, Some(projection::map_value(root))));
            }
            let mut pending = PendingNodes::new(&txn, self.sealing());
            projections_root = tree::edit_batch(&mut pending, projections_root, map_ops)?.root;
            pending.flush(projections_root)?;
        }
        // 这次提交写进了多少行/块；重建或摘树会一次丢下整棵旧树，直接按大额记。
        let mut weight = fresh.len() + defs_touched;
        weight += writes.iter().map(|write| write.ops.len()).sum::<usize>();
        if invalidated {
            weight = weight.max(crate::gc::GC_PRESSURE);
        }

        // 7. 新根。内容没变就是空转：根不变，`prev` 链也不断。
        //    库里还没有这个根时（空库上的空提交），把空记录写下去。
        let new = RootRecord {
            heads: heads_root,
            blockset: blockset_root,
            defs: defs_root,
            projections: projections_root,
            prev: old_hash,
        };
        let unchanged = RootRecord {
            prev: old.prev,
            ..new.clone()
        } == old;
        if let Some(old_hash) = old_hash.filter(|_| unchanged) {
            // 没有根要写，但随行的本机记录仍要落盘（日志里的 `root_after` 就是现在的根）。
            match alongside {
                Some(alongside) => {
                    alongside.write(&txn, &old)?;
                    txn.commit()?;
                }
                None => txn.abort()?,
            }
            return Ok(CommitReport {
                root: old_hash,
                accepted: 0,
                skipped,
            });
        }
        // 重算写的是整树，监听者只应收到新旧根间的净变化（包括撤销的行）。
        if rebuild && root_name == MAIN_ROOT {
            writes = projection::changes_between(&sealed, old.projections, projections_root)?;
        }
        let root = store_root(&txn, root_name, &new)?;
        if root_name == MAIN_ROOT {
            crate::roots::remember(&txn, &new)?;
        }
        if let Some(alongside) = alongside {
            alongside.write(&txn, &new)?;
        }
        txn.commit()?;
        // 提交真的写了树才记账；空转（根没变）不制造垃圾。
        if weight > 0 {
            self.note_gc_work(weight);
        }
        // 监听者看的是库本身；草稿上的提交不惊动它们。
        if root_name == MAIN_ROOT {
            round::notify(&self.coord, &writes)?;
        }
        Ok(CommitReport {
            root,
            accepted: fresh.len(),
            skipped,
        })
    }
}

/// 把块排成父块在前。`present` 回答一个父块是不是本来就有（不在这一批里）。
/// 有父块既不在批里、也不在 `present` 里时报 [`StoreError::MissingParent`]。
pub(crate) fn parents_first(
    mut pending: Vec<(BlockHash, Block)>,
    mut present: impl FnMut(&BlockHash) -> Result<bool, StoreError>,
) -> Result<Vec<(BlockHash, Block)>, StoreError> {
    let mut placed = BTreeSet::new();
    let mut ordered = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let waiting = pending.len();
        let mut rest = Vec::new();
        for (hash, block) in pending {
            let mut ready = true;
            for parent in block.sorted_parents() {
                if !placed.contains(&parent) && !present(&parent)? {
                    ready = false;
                    break;
                }
            }
            if ready {
                placed.insert(hash);
                ordered.push((hash, block));
            } else {
                rest.push((hash, block));
            }
        }
        if rest.len() == waiting {
            return Err(StoreError::MissingParent);
        }
        pending = rest;
    }
    Ok(ordered)
}

/// 从 heads 找出根拥有的块。`visit` 返回 false 表示该块和它的祖先已处理。
pub(crate) fn walk_blocks(
    nodes: &impl NodeSource,
    heads: Option<NodeHash>,
    blocks: &impl ReadableTable<[u8; 32], &'static [u8]>,
    codec: &crate::crypto::FrameCodec,
    mut visit: impl FnMut(BlockHash) -> Result<bool, StoreError>,
) -> Result<(), StoreError> {
    let mut pending = Vec::new();
    for (_, value) in everything(nodes, heads)? {
        pending.extend(decode_heads(&value)?);
    }
    while let Some(hash) = pending.pop() {
        if !visit(hash)? {
            continue;
        }
        let frame = blocks
            .get(hash.as_bytes())?
            .ok_or(StoreError::CorruptValue)?;
        let block = open_block(codec, frame.value())?;
        pending.extend(block.header.parents);
    }
    Ok(())
}

/// 两个 heads 树之间变了的实体，带上新旧两边的头块。
fn changed_entities(
    nodes: &impl NodeSource,
    before: Option<NodeHash>,
    after: Option<NodeHash>,
    fetch: &impl Fn(&BlockHash) -> Result<Block, StoreError>,
) -> Result<Vec<EntityUnit>, StoreError> {
    let blocks = |value: Option<Vec<u8>>| -> Result<Vec<Block>, StoreError> {
        let Some(value) = value else {
            return Ok(Vec::new());
        };
        decode_heads(&value)?.iter().map(fetch).collect()
    };
    tree::diff(nodes, before, after)?
        .into_iter()
        .map(|change| {
            Ok(EntityUnit {
                entity: entity_key(&change.key)?,
                before: blocks(change.before)?,
                after: blocks(change.after)?,
            })
        })
        .collect()
}

/// 一个 heads 树上的全部实体和它们的头块。只在驱动要全量重建时才读。
fn current_entities(
    nodes: &impl NodeSource,
    heads: Option<NodeHash>,
    fetch: &impl Fn(&BlockHash) -> Result<Block, StoreError>,
) -> Result<Vec<EntityState>, StoreError> {
    everything(nodes, heads)?
        .into_iter()
        .map(|(key, value)| {
            Ok(EntityState {
                entity: entity_key(&key)?,
                blocks: decode_heads(&value)?
                    .iter()
                    .map(fetch)
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{block, eid, TempDir};

    fn batch(blocks: Vec<Block>) -> CommitBatch {
        CommitBatch {
            blocks,
            ..CommitBatch::default()
        }
    }

    #[test]
    fn a_block_belongs_to_a_root_not_to_the_block_table() {
        let dir = TempDir::new("commit");
        let volume = dir.volume();
        let a = eid(1);
        let first = block(a, vec![], b"a1");
        let first_hash = first.hash().unwrap();

        // 先在草稿里写过：块表里有了，main 里还没有。
        volume
            .commit("draft/x", None, batch(vec![first.clone()]))
            .unwrap();
        assert!(volume
            .view(MAIN_ROOT)
            .unwrap()
            .heads(&a)
            .unwrap()
            .is_empty());

        // 草稿里的块不能当 main 的父块。
        let child = block(a, vec![first_hash], b"a2");
        let err = volume
            .commit(MAIN_ROOT, None, batch(vec![child.clone()]))
            .unwrap_err();
        assert!(matches!(err, StoreError::MissingParent));

        // 同一个块再提交到 main：算新进 main，不当成重复跳过。
        let report = volume.commit(MAIN_ROOT, None, batch(vec![first])).unwrap();
        assert_eq!((report.accepted, report.skipped), (1, 0));
        assert_eq!(
            volume.view(MAIN_ROOT).unwrap().heads(&a).unwrap(),
            vec![first_hash]
        );

        // 再来一次才是重复。
        let again = volume
            .commit(MAIN_ROOT, None, batch(vec![child.clone(), child]))
            .unwrap();
        assert_eq!((again.accepted, again.skipped), (1, 1));
    }

    #[test]
    fn a_draft_step_cannot_be_committed_under_another_root() {
        let dir = TempDir::new("commit-root");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        let step = DraftStepCommit {
            draft: id.clone(),
            step: crate::draft::DraftStep {
                tool: "construct".into(),
                args: serde_json::json!({}),
                ok: true,
                error: None,
                created: Vec::new(),
                reads: Vec::new(),
                writes: Vec::new(),
                queries: Vec::new(),
                root_after: None,
                deps: Vec::new(),
            },
            now_ms: 2,
        };
        let err = volume
            .commit_draft_step_on_with_driver(
                "draft/somebody-else",
                None,
                batch(vec![block(eid(1), vec![], b"x")]),
                None,
                step,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::DraftRootMismatch(_)), "{err}");
        assert!(volume.draft_steps(&id).unwrap().is_empty());
        assert!(volume
            .view(&Volume::draft_root_name(&id))
            .unwrap()
            .entities()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn children_may_come_before_parents_in_one_batch() {
        let dir = TempDir::new("commit");
        let volume = dir.volume();
        let a = eid(1);
        let parent = block(a, vec![], b"a1");
        let child = block(a, vec![parent.hash().unwrap()], b"a2");
        let child_hash = child.hash().unwrap();
        volume
            .commit(MAIN_ROOT, None, batch(vec![child, parent]))
            .unwrap();
        assert_eq!(
            volume.view(MAIN_ROOT).unwrap().heads(&a).unwrap(),
            vec![child_hash]
        );
    }

    fn node_count(volume: &Volume) -> usize {
        use redb::{ReadableDatabase, ReadableTableMetadata};
        let txn = volume.database().begin_read().unwrap();
        txn.open_table(crate::tables::NODES).unwrap().len().unwrap() as usize
    }

    fn mark(
        source: &impl NodeSource,
        stack: &mut Vec<NodeHash>,
        seen: &mut std::collections::HashSet<NodeHash>,
    ) -> usize {
        let mut added = 0;
        while let Some(hash) = stack.pop() {
            if !seen.insert(hash) {
                continue;
            }
            added += 1;
            let bytes = source.load(&hash).unwrap();
            if let synap_core::OpenedNode::Internal { children } =
                synap_core::open_node(&bytes).unwrap()
            {
                for (_, child) in children {
                    stack.push(child);
                }
            }
        }
        added
    }

    /// 一个根记录能走到的全部节点。
    fn reachable_nodes(volume: &Volume, record: &RootRecord) -> usize {
        use redb::ReadableDatabase;
        use std::collections::HashSet;

        let txn = volume.database().begin_read().unwrap();
        let sealed = crate::nodes::ReadNodes::new(&txn, volume.sealing());
        let plain = crate::nodes::ReadNodes::new(&txn, crate::nodes::Sealing::Plain);
        let mut seen = HashSet::new();
        let mut sealed_stack = [record.heads, record.defs, record.projections]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let mut plain_stack = [record.blockset].into_iter().flatten().collect::<Vec<_>>();
        if let Some(map) = record.projections {
            for (_, value) in crate::view::everything(&sealed, Some(map)).unwrap() {
                if let Ok(raw) = <[u8; 32]>::try_from(value.as_slice()) {
                    sealed_stack.push(NodeHash::from_bytes(raw));
                }
            }
        }
        let mut total = mark(&sealed, &mut sealed_stack, &mut seen);
        total += mark(&plain, &mut plain_stack, &mut seen);
        total
    }

    #[test]
    fn a_large_fresh_commit_writes_only_reachable_nodes() {
        let dir = TempDir::new("commit-fresh-gc");
        let volume = dir.volume();
        let a = eid(1);
        let mut blocks = Vec::new();
        let mut parents = Vec::new();
        for n in 0..400u32 {
            let next = block(a, parents.clone(), &n.to_be_bytes());
            parents = vec![next.hash().unwrap()];
            blocks.push(next);
        }
        let report = volume.commit(MAIN_ROOT, None, batch(blocks)).unwrap();
        assert_eq!(report.accepted, 400);
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(node_count(&volume), reachable_nodes(&volume, view.record()));
        let gc = volume.collect_garbage(crate::gc::MAIN_HISTORY).unwrap();
        assert_eq!(gc.nodes_removed, 0, "{gc:?}");
    }

    #[test]
    fn incremental_batches_leave_no_unreachable_nodes() {
        let dir = TempDir::new("commit-inc-gc");
        let volume = dir.volume();
        for round in 0..4u8 {
            let mut blocks = Vec::new();
            for n in 0..50u8 {
                blocks.push(block(eid(round * 50 + n + 1), Vec::new(), &[round, n]));
            }
            volume.commit(MAIN_ROOT, None, batch(blocks)).unwrap();
            let gc = volume.collect_garbage(crate::gc::MAIN_HISTORY).unwrap();
            assert_eq!(gc.nodes_removed, 0, "round {round}: {gc:?}");
        }
    }

    #[test]
    fn a_projection_rebuild_writes_only_reachable_rows() {
        use crate::projection::ProjChange;
        use crate::round::NamespaceWrite;
        use crate::testing::{key, ns};

        struct Rows {
            namespace: synap_core::ProjNamespace,
            tag: u8,
        }

        impl Rows {
            fn value(&self, count: usize) -> Vec<u8> {
                format!("{}-{count}", self.tag).into_bytes()
            }
        }

        impl ProjectionDriver for Rows {
            fn namespaces(&self) -> BTreeSet<synap_core::ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let ops = if world.has(&self.namespace) {
                    world
                        .changed()
                        .iter()
                        .map(|unit| ProjChange::Put {
                            key: key(unit.entity, 1),
                            value: self.value(unit.after.len()),
                        })
                        .collect()
                } else {
                    world
                        .all()?
                        .into_iter()
                        .map(|state| ProjChange::Put {
                            key: key(state.entity, 1),
                            value: self.value(state.blocks.len()),
                        })
                        .collect()
                };
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }

        let dir = TempDir::new("commit-rebuild-gc");
        let volume = dir.volume();
        volume
            .set_driver(Some(std::sync::Arc::new(Rows {
                namespace: ns("notes"),
                tag: 1,
            })))
            .unwrap();
        // 重建用另一份内容，确保真的重写了行（内容没变时内容寻址会空转）。
        let driver = Rows {
            namespace: ns("notes"),
            tag: 2,
        };
        let blocks = (1..=200u8)
            .map(|n| block(eid(n), Vec::new(), &[n]))
            .collect();
        volume.commit(MAIN_ROOT, None, batch(blocks)).unwrap();
        let before = node_count(&volume);
        volume
            .rebuild_projections(MAIN_ROOT, None, &driver)
            .unwrap();
        assert!(node_count(&volume) > before);
        let gc = volume.collect_garbage(crate::gc::MAIN_HISTORY).unwrap();
        assert_eq!(gc.nodes_removed, 0, "{gc:?}");

        // 一次删光 200 行：合并会让路径反复改写，暂存池只落最终走得到的节点。
        struct Clear {
            namespace: synap_core::ProjNamespace,
        }

        impl ProjectionDriver for Clear {
            fn namespaces(&self) -> BTreeSet<synap_core::ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let ops = world
                    .rows(&self.namespace)?
                    .into_iter()
                    .map(|row| ProjChange::Delete { key: row.key })
                    .collect();
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }
        volume
            .set_driver(Some(std::sync::Arc::new(Clear {
                namespace: ns("notes"),
            })))
            .unwrap();
        volume.commit(MAIN_ROOT, None, batch(Vec::new())).unwrap();
        let gc = volume.collect_garbage(crate::gc::MAIN_HISTORY).unwrap();
        assert_eq!(gc.nodes_removed, 0, "{gc:?}");
        let view = volume.view(MAIN_ROOT).unwrap();
        let page = view
            .projection_range(
                &ns("notes"),
                &crate::projection::KeyWindow::All,
                crate::projection::ScanDir::Forward,
                None,
                10,
            )
            .unwrap();
        assert!(page.rows.is_empty());
    }

    #[test]
    fn duplicate_def_keys_use_the_last_value() {
        let dir = TempDir::new("commit-defs-dup");
        let volume = dir.volume();
        let first = block(eid(1), vec![], b"def1");
        let second = block(eid(2), vec![], b"def2");
        let first_hash = first.hash().unwrap();
        let second_hash = second.hash().unwrap();
        let key = b"schema notes/item@1".to_vec();
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks: vec![first, second],
                    defs: vec![
                        (key.clone(), Some(first_hash)),
                        (key.clone(), Some(second_hash)),
                    ],
                },
            )
            .unwrap();
        assert_eq!(
            volume.view(MAIN_ROOT).unwrap().defs().unwrap(),
            vec![(key.clone(), second_hash)]
        );

        // 同一批里先设后撤：留下的是最后一条。
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    defs: vec![(key.clone(), Some(second_hash)), (key.clone(), None)],
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        assert!(volume.view(MAIN_ROOT).unwrap().defs().unwrap().is_empty());
        // 空转的提交不写根。
        let before = volume.view(MAIN_ROOT).unwrap().root();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        assert_eq!(volume.view(MAIN_ROOT).unwrap().root(), before);
    }

    #[test]
    fn defs_point_at_blocks_in_the_root() {
        let dir = TempDir::new("commit");
        let volume = dir.volume();
        let definition = block(eid(1), vec![], b"def");
        let hash = definition.hash().unwrap();
        let key = b"schema notes/item@1".to_vec();

        // 指向不在根里的块：拒绝。
        let err = volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    defs: vec![(key.clone(), Some(hash))],
                    ..CommitBatch::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::MissingBlock));

        // 和定义块同批：生效。
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks: vec![definition],
                    defs: vec![(key.clone(), Some(hash))],
                },
            )
            .unwrap();
        assert_eq!(
            volume.view(MAIN_ROOT).unwrap().defs().unwrap(),
            vec![(key.clone(), hash)]
        );

        // 撤下。
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    defs: vec![(key, None)],
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        assert!(volume.view(MAIN_ROOT).unwrap().defs().unwrap().is_empty());
    }
}
