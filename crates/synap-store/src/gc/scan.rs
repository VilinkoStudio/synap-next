//! Mark one MVCC snapshot. Only hashes selected for deletion outlive the scan.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use redb::{OwnedRange, ReadTransaction, ReadableTable};
use serde::Serialize;
use synap_core::{open_node, BlockHash, NodeHash, NodeSource, OpenedNode, SyncId};

use crate::nodes::{ReadNodes, Sealing};
use crate::roots::{history_key, load_history, load_root, RootRecord, MAIN_ROOT};
use crate::tables::{BLOCKS, DRAFTS, NODES, ROOTS, SYNC_IDS};
use crate::{StoreError, Volume};

/// Key + stored value bytes, before redb page overhead and outer page encryption.
#[derive(Debug, Default, Serialize)]
pub struct Usage {
    pub count: u64,
    pub bytes: u64,
}

impl Usage {
    fn add(&mut self, key: usize, value: usize) {
        self.count += 1;
        self.bytes += (key + value) as u64;
    }
}

/// The three node buckets are disjoint. Shared nodes count once, against live roots first.
#[derive(Debug, Default, Serialize)]
pub struct Reachability {
    pub live_nodes: Usage,
    pub history_only_nodes: Usage,
    pub reclaimable_nodes: Usage,
    pub retained_blocks: Usage,
    pub reclaimable_blocks: Usage,
    pub retained_history: Usage,
    pub reclaimable_history: Usage,
}

/// The fingerprint includes undo snapshots, even when a draft currently points elsewhere.
#[derive(PartialEq, Eq)]
pub(super) struct Roots {
    live: Vec<RootRecord>,
    history: Vec<RootRecord>,
    history_keys: HashSet<Vec<u8>>,
}

impl Roots {
    pub(super) fn read(txn: &ReadTransaction, keep: usize) -> Result<Self, StoreError> {
        let table = txn.open_table(ROOTS)?;
        let mut live = Vec::new();
        // Do not revisit the entire discarded history under each sweep's writer lock.
        for item in table
            .range(..b"hist/".as_slice())?
            .chain(table.range(b"hist0".as_slice()..)?)
        {
            let (_, value) = item?;
            live.push(RootRecord::decode(value.value())?);
        }
        for item in txn.open_table(DRAFTS)?.iter()? {
            let (_, value) = item?;
            live.extend(Volume::draft_retained_records(value.value())?);
        }
        let mut history = Vec::new();
        let mut history_keys = HashSet::new();
        if let Some((mut current, hash)) = load_root(&table, MAIN_ROOT)? {
            history_keys.insert(history_key(&hash).into_bytes());
            for _ in 1..keep {
                let Some(prev) = current.prev else { break };
                let Some(older) = load_history(&table, &prev)? else {
                    break;
                };
                history_keys.insert(history_key(&prev).into_bytes());
                current = older;
                history.push(current.clone());
            }
        }
        Ok(Self {
            live,
            history,
            history_keys,
        })
    }
}

#[derive(Clone, Copy)]
enum Tree {
    Sealed,
    ProjectionMap,
    Blockset,
}

#[derive(Default)]
pub(super) struct Garbage {
    pub history: Vec<Vec<u8>>,
    pub nodes: Vec<[u8; 32]>,
    pub blocks: Vec<[u8; 32]>,
}

pub(super) struct Scan {
    txn: ReadTransaction,
    stack: Vec<(Tree, NodeHash, bool)>,
    nodes: HashMap<[u8; 32], bool>,
    blockset: HashSet<[u8; 32]>,
    history_rows: OwnedRange<&'static [u8], &'static [u8]>,
    node_rows: OwnedRange<[u8; 32], &'static [u8]>,
    block_rows: OwnedRange<[u8; 32], &'static [u8]>,
    pub usage: Reachability,
    pub garbage: Garbage,
}

impl Scan {
    pub(super) fn new(txn: ReadTransaction, roots: &Roots) -> Result<Self, StoreError> {
        let mut stack = Vec::new();
        // LIFO: walk live roots first so history gets charged only for exclusive nodes.
        for (records, historical) in [(&roots.history, true), (&roots.live, false)] {
            for root in records {
                for (kind, hash) in [
                    (Tree::Sealed, root.heads),
                    (Tree::Sealed, root.defs),
                    (Tree::ProjectionMap, root.projections),
                    (Tree::Blockset, root.blockset),
                ] {
                    if let Some(hash) = hash {
                        stack.push((kind, hash, historical));
                    }
                }
            }
        }
        Ok(Self {
            history_rows: txn
                .open_table(ROOTS)?
                .range_owned(b"hist/".as_slice()..b"hist0".as_slice())?,
            node_rows: txn.open_table(NODES)?.range_owned(..)?,
            block_rows: txn.open_table(BLOCKS)?.range_owned(..)?,
            txn,
            stack,
            nodes: HashMap::new(),
            blockset: HashSet::new(),
            usage: Reachability::default(),
            garbage: Garbage::default(),
        })
    }

    /// Cooperate with the foreground between slices. A node is the smallest mark unit.
    pub(super) fn advance(
        &mut self,
        volume: &Volume,
        roots: &Roots,
        collect: bool,
    ) -> Result<bool, StoreError> {
        let start = Instant::now();
        let plain = ReadNodes::new(&self.txn, Sealing::Plain);
        let sealed = ReadNodes::new(&self.txn, volume.sealing());
        let sync_ids = self.txn.open_table(SYNC_IDS)?;
        let sync_key = volume.sync_key();
        let mut budget = 512;
        while budget > 0 && start.elapsed() < Duration::from_millis(8) {
            budget -= 1;
            if let Some((kind, hash, historical)) = self.stack.pop() {
                if self.nodes.contains_key(hash.as_bytes()) {
                    continue;
                }
                self.nodes.insert(*hash.as_bytes(), historical);
                let source = if matches!(kind, Tree::Blockset) {
                    &plain
                } else {
                    &sealed
                };
                match open_node(&source.load(&hash)?)? {
                    OpenedNode::Internal { children } => {
                        self.stack
                            .extend(children.into_iter().map(|(_, h)| (kind, h, historical)));
                    }
                    OpenedNode::Leaf { entries } => match kind {
                        Tree::ProjectionMap => {
                            for (_, value) in entries {
                                if !value.is_empty() {
                                    let bytes =
                                        value.try_into().map_err(|_| StoreError::CorruptValue)?;
                                    self.stack.push((
                                        Tree::Sealed,
                                        NodeHash::from_bytes(bytes),
                                        historical,
                                    ));
                                }
                            }
                        }
                        Tree::Blockset => {
                            // The set, not the heads, owns all ancestors and draft-only blocks.
                            for (key, _) in entries {
                                self.blockset
                                    .insert(key.try_into().map_err(|_| StoreError::CorruptValue)?);
                            }
                        }
                        Tree::Sealed => {}
                    },
                }
            } else if let Some(item) = self.history_rows.next() {
                let (key, value) = item?;
                let key = key.value();
                if roots.history_keys.contains(key) {
                    self.usage
                        .retained_history
                        .add(key.len(), value.value().len());
                } else {
                    self.usage
                        .reclaimable_history
                        .add(key.len(), value.value().len());
                    if collect {
                        self.garbage.history.push(key.to_vec());
                    }
                }
            } else if let Some(item) = self.node_rows.next() {
                let (key, value) = item?;
                let n = value.value().len();
                match self.nodes.get(&key.value()) {
                    Some(false) => self.usage.live_nodes.add(32, n),
                    Some(true) => self.usage.history_only_nodes.add(32, n),
                    None => {
                        self.usage.reclaimable_nodes.add(32, n);
                        if collect {
                            self.garbage.nodes.push(key.value());
                        }
                    }
                }
            } else if let Some(item) = self.block_rows.next() {
                let (key, value) = item?;
                let id = SyncId::derive(&BlockHash::from_bytes(key.value()), &sync_key);
                if self.blockset.contains(id.as_bytes()) || sync_ids.get(id.as_bytes())?.is_some() {
                    self.usage.retained_blocks.add(32, value.value().len());
                } else {
                    self.usage.reclaimable_blocks.add(32, value.value().len());
                    if collect {
                        self.garbage.blocks.push(key.value());
                    }
                }
            } else {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
