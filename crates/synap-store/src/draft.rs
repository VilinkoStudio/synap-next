//! 草稿：另一个根，加上一份只存在本机的操作日志。
//!
//! 开草稿不复制数据，只把当时的 main 根记成 `base`，并让 `draft/<id>` 指向同一份根记录。
//! 之后的写入走普通 `commit`，写在草稿这个名字上。日志记下每一步之后的根记录，
//! 退回就是把这个名字指回那份记录。应用只做快进：`base` 仍是现在的 main，就把 main 指到草稿的树。

use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata};
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::roots::{load_root, store_root, RootHash, RootRecord, MAIN_ROOT};
use crate::tables::{DRAFTS, ROOTS};
use crate::volume::Volume;

/// 两份根记录的 heads 差异项：实体 id 文本、前后 Head（缺席为 `None`）。
pub type HeadDelta = (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);

/// 一个投影在两个根之间的行变化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionDelta {
    /// 投影名字。
    pub name: String,
    /// 新增或改了值的行数。
    pub added: u64,
    /// 删掉或改了值的行数。
    pub removed: u64,
    /// 新值里的前几行，原始字节。
    pub first: Vec<Vec<u8>>,
}

/// 同时打开的草稿上限。
pub const DRAFT_LIMIT: usize = 16;
/// 多久不碰就过期。
pub const DRAFT_TTL_MS: u64 = 72 * 60 * 60 * 1000;
/// 重放临时根的名字前缀。
///
/// 这些根只在一次 `apply` 的重放期间存在；卷是独占打开的，所以下次打开卷时
/// 还带着这个前缀的根一定是上一个进程没来得及删的，可以直接回收。
pub const REPLAY_ROOT_PREFIX: &str = "replay/";

/// 日志里的一步。报错的一步 `root_after` 为空，根不动。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DraftStep {
    /// 工具名：`construct`、`call`、`plugin`。
    pub tool: String,
    /// 重放要用的参数。
    pub args: serde_json::Value,
    /// 这一步成功了没有。
    pub ok: bool,
    /// 失败时的原文。
    pub error: Option<String>,
    /// 这一步新建的实体，重放时沿用。
    pub created: Vec<String>,
    /// 读过的实体。
    pub reads: Vec<String>,
    /// 写过的实体。
    pub writes: Vec<String>,
    /// 读过的投影名。
    pub queries: Vec<String>,
    /// 成功时，这一步之后的根记录（`RootRecord::encode` 的十六进制）。
    pub root_after: Option<String>,
    /// 这一步读过的外部状态。旧日志没有这个字段；缺省为空**不代表**没有依赖，
    /// 重放时要按 `reads`/`queries` 与快照保守核对。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<DraftDep>,
}

/// 一步重放要重新核对的状态。
///
/// 记录的是这一步**执行时**看到的值；重放时在同一位置对着当时的根再核一次。
/// 变了就说明重放会得到不一样的语义，不能当成“干净的重放”。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftDep {
    /// 这一步读到的定义集合：根上 `defs` 树的哈希（空定义是 `None`）。
    ///
    /// 定义决定构造结果、迁移路径和投影行；主库后来换了任何定义，
    /// 这一步都不能证明还会算出同样的东西。
    Definitions {
        /// `defs` 树根哈希的十六进制。
        defs: Option<String>,
    },
    /// 一次 rows / group / search 读：怎么查、用哪份定义算、看到什么。
    Query {
        /// `rows`、`group` 或 `search`。
        surface: String,
        /// 读的投影；`search` 里是搜索投影的名字，读不到时为空。
        projection: String,
        /// 投影定义修订（十六进制）。
        definition: String,
        /// 原样保存的查询参数：`rows` 是 `{projection,key,limit}`，`group`
        /// 是那一条查询对象，`search` 是 `{query,limit}`。
        spec: serde_json::Value,
        /// 返回的行与游标的摘要；重放复跑同一查询后必须一致。
        digest: String,
    },
}

/// 一步成功的操作，和它的新根写进同一个事务。
///
/// 提交时把 `step.root_after` 填成提交后的根记录，日志条目与 `roots` 里的新值一起落盘：
/// 成功路径上没有「根动了、日志没写」的窗口。
#[derive(Debug, Clone)]
pub struct DraftStepCommit {
    /// 哪份草稿。
    pub draft: String,
    /// 这一步本身。`ok` 恒为真，`root_after` 由提交填。
    pub step: DraftStep,
    /// 刷新最后改动时间。
    pub now_ms: u64,
}

/// 应用前对 main 的核对：哪一种「期望的根」。
#[derive(Debug, Clone, Copy)]
enum BaseCheck {
    /// 快进：main 必须还是打开草稿那天的 `base`。
    DraftBase,
    /// 重放：main 必须还是调用方开始重放时看到的根（空库是 `None`）。
    Expected(Option<RootHash>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DraftMeta {
    id: String,
    /// main 当时的根。空库是 `None`。
    base: Option<String>,
    /// 打开时那份根记录。退回到第 0 步用它。
    snapshot: String,
    opened_ms: u64,
    touched_ms: u64,
    steps: Vec<DraftStep>,
}

/// 草稿日志落盘的字节。
///
/// `DraftMeta` 只装 JSON 原生值（字符串、整数、布尔、数组、对象），`serde_json`
/// 序列化一个 `Value`/原生结构不会失败；这条不变量只在这里成立一次。新增字段
/// 只能用同样的类型，否则先改这里——不要退回 `unwrap`/`expect` 散落各处。
fn encode_meta(meta: &DraftMeta) -> Vec<u8> {
    serde_json::to_vec(meta).expect("draft meta is JSON-native and always serializes")
}

impl Volume {
    /// 开一份草稿，返回 id。什么都不复制。
    pub fn open_draft(&self, now_ms: u64) -> Result<String, StoreError> {
        self.expire_drafts(now_ms)?;
        let txn = self.database().begin_write()?;
        let mut drafts = txn.open_table(DRAFTS)?;
        if drafts.len()? as usize >= DRAFT_LIMIT {
            return Err(StoreError::TooManyDrafts);
        }
        let id = fresh_id();
        let name = draft_root_name(&id);
        let roots = txn.open_table(ROOTS)?;
        let current = load_root(&roots, MAIN_ROOT)?;
        drop(roots);
        let (record, base) = match current {
            Some((record, hash)) => (record, Some(hash)),
            None => (RootRecord::empty(), None),
        };
        store_root(&txn, &name, &record)?;
        let meta = DraftMeta {
            id: id.clone(),
            base: base.map(|hash| hash.hex()),
            snapshot: hex(&record.encode()),
            opened_ms: now_ms,
            touched_ms: now_ms,
            steps: Vec::new(),
        };
        drafts.insert(id.as_bytes(), encode_meta(&meta).as_slice())?;
        drop(drafts);
        txn.commit()?;
        Ok(id)
    }

    /// 草稿根在 `roots` 表里的名字。
    pub fn draft_root_name(id: &str) -> String {
        draft_root_name(id)
    }

    /// 追加一步，并刷新最后改动时间。
    pub fn push_draft_step(
        &self,
        id: &str,
        step: DraftStep,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.with_meta(id, |meta| {
            meta.touched_ms = now_ms;
            meta.steps.push(step);
        })
    }

    /// 退回 n 步：根回到剩下的最后一步，日志截掉这 n 步。
    pub fn undo_draft(&self, id: &str, n: u32, now_ms: u64) -> Result<(), StoreError> {
        if n == 0 {
            return Ok(());
        }
        let meta = self.draft_meta(id)?;
        if n as usize > meta.steps.len() {
            return Err(StoreError::DraftUndo {
                asked: n,
                have: meta.steps.len() as u32,
            });
        }
        let mut meta = meta;
        meta.steps.truncate(meta.steps.len() - n as usize);
        meta.touched_ms = now_ms;
        let encoded = match meta
            .steps
            .iter()
            .rev()
            .find_map(|step| step.root_after.clone())
        {
            Some(hex_text) => unhex(&hex_text)?,
            None => unhex(&meta.snapshot)?,
        };
        let record = RootRecord::decode(&encoded)?;
        let txn = self.database().begin_write()?;
        store_root(&txn, &draft_root_name(id), &record)?;
        txn.open_table(DRAFTS)?
            .insert(id.as_bytes(), encode_meta(&meta).as_slice())?;
        txn.commit()?;
        self.note_gc_work(n as usize);
        Ok(())
    }

    /// 这份草稿还指着的根记录：打开时的快照，加上每一步之后的根。
    pub(crate) fn draft_retained_records(encoded: &[u8]) -> Result<Vec<RootRecord>, StoreError> {
        let meta: DraftMeta =
            serde_json::from_slice(encoded).map_err(|_| StoreError::CorruptValue)?;
        let mut out = Vec::new();
        out.push(RootRecord::decode(&unhex(&meta.snapshot)?)?);
        for step in &meta.steps {
            if let Some(text) = &step.root_after {
                out.push(RootRecord::decode(&unhex(text)?)?);
            }
        }
        Ok(out)
    }

    /// 丢掉草稿。它独占的节点留给回收。
    pub fn discard_draft(&self, id: &str) -> Result<(), StoreError> {
        let _ = self.draft_meta(id)?;
        self.remove_draft(id)
    }

    /// 还开着的草稿，按 id 排序。顺手清掉过期的。
    pub fn list_drafts(&self, now_ms: u64) -> Result<Vec<String>, StoreError> {
        self.expire_drafts(now_ms)?;
        let txn = self.database().begin_read()?;
        let drafts = txn.open_table(DRAFTS)?;
        let mut ids = Vec::new();
        for item in drafts.iter()? {
            let (key, _) = item?;
            let id = std::str::from_utf8(key.value()).map_err(|_| StoreError::CorruptValue)?;
            ids.push(id.to_owned());
        }
        ids.sort();
        Ok(ids)
    }

    /// `base` 还是不是现在的 main。
    pub fn draft_base_is_main(&self, id: &str) -> Result<bool, StoreError> {
        let meta = self.draft_meta(id)?;
        let main = self.root(MAIN_ROOT)?.map(|hash| hash.hex());
        Ok(main == meta.base)
    }

    /// 日志里有没有失败的一步。
    pub fn draft_has_failure(&self, id: &str) -> Result<bool, StoreError> {
        Ok(self.draft_meta(id)?.steps.iter().any(|step| !step.ok))
    }

    /// 日志，给重放和变更集用。
    pub fn draft_steps(&self, id: &str) -> Result<Vec<DraftStep>, StoreError> {
        Ok(self.draft_meta(id)?.steps)
    }

    /// 草稿根现在这份记录的编码（十六进制）。写成功后记进日志。
    pub fn draft_root_hex(&self, id: &str) -> Result<String, StoreError> {
        let txn = self.database().begin_read()?;
        let roots = txn.open_table(ROOTS)?;
        let (record, _) = load_root(&roots, &draft_root_name(id))?
            .ok_or_else(|| StoreError::DraftMissing(id.to_owned()))?;
        Ok(hex(&record.encode()))
    }

    /// 打开时的根，和现在 main 比「读过写过的实体变没变」。
    pub fn draft_snapshot(&self, id: &str) -> Result<RootRecord, StoreError> {
        let meta = self.draft_meta(id)?;
        RootRecord::decode(&unhex(&meta.snapshot)?)
    }

    /// 快进：main 换成草稿现在的树，`prev` 指向旧 main。草稿条目删掉。
    /// main 在这期间动过就拒绝（`DraftStale`），核对在写事务里做。
    pub fn fast_forward_draft(&self, id: &str) -> Result<RootHash, StoreError> {
        self.adopt(id, &draft_root_name(id), BaseCheck::DraftBase)
    }

    /// 把某个根的树安到 main 上，并删掉这个草稿。重放干净之后用。
    ///
    /// `expected_main` 是调用方开始重放时看到的 main 根；写事务里再核对一次，
    /// 不一致就 `DraftStale`，main 和草稿都不动。
    pub fn adopt_draft_root(
        &self,
        id: &str,
        root_name: &str,
        expected_main: Option<RootHash>,
    ) -> Result<RootHash, StoreError> {
        self.adopt(id, root_name, BaseCheck::Expected(expected_main))
    }

    /// 从现在的 main 再分出一个临时根，供重放。
    pub fn fork_root(&self, name: &str) -> Result<(), StoreError> {
        let txn = self.database().begin_write()?;
        let roots = txn.open_table(ROOTS)?;
        let record = load_root(&roots, MAIN_ROOT)?
            .map(|(record, _)| record)
            .unwrap_or_else(RootRecord::empty);
        drop(roots);
        store_root(&txn, name, &record)?;
        txn.commit()?;
        Ok(())
    }

    /// 一次重放的临时根：main 的副本，名字里带本进程 id，说明归谁所有。
    ///
    /// 同名根已经存在时由 `fork_root` 覆盖成当前 main，不会叠出第二份。
    pub fn fork_replay_root(&self, draft: &str) -> Result<String, StoreError> {
        let name = format!("{REPLAY_ROOT_PREFIX}{}/{draft}", std::process::id());
        self.fork_root(&name)?;
        Ok(name)
    }

    /// 删掉一次重放的临时根。只接受带 [`REPLAY_ROOT_PREFIX`] 的名字。
    pub fn drop_replay_root(&self, name: &str) -> Result<(), StoreError> {
        if !name.starts_with(REPLAY_ROOT_PREFIX) || name.len() == REPLAY_ROOT_PREFIX.len() {
            return Err(StoreError::NotReplayRoot(name.to_owned()));
        }
        self.drop_root_name(name)
    }

    /// 独占打开卷之后回收上一次进程留下的重放临时根，返回被删掉的名字。
    ///
    /// 卷是独占打开的（打开时拿不到锁就失败），所以这些根不可能还被别的进程用着。
    pub fn reclaim_replay_roots(&self) -> Result<Vec<String>, StoreError> {
        let txn = self.database().begin_write()?;
        let mut roots = txn.open_table(ROOTS)?;
        let mut stale = Vec::new();
        for item in roots.iter()? {
            let (key, _) = item?;
            let name = std::str::from_utf8(key.value()).map_err(|_| StoreError::CorruptValue)?;
            if name.starts_with(REPLAY_ROOT_PREFIX) {
                stale.push(name.to_owned());
            }
        }
        for name in &stale {
            roots.remove(name.as_bytes())?;
        }
        drop(roots);
        txn.commit()?;
        if !stale.is_empty() {
            self.note_gc_work(crate::GC_PRESSURE);
        }
        stale.sort();
        Ok(stale)
    }

    /// 两棵加密树的差异，按键升序。`defs` 和投影映射都用它。
    pub fn sealed_changes(
        &self,
        before: Option<synap_core::NodeHash>,
        after: Option<synap_core::NodeHash>,
    ) -> Result<Vec<synap_core::Change>, StoreError> {
        let txn = self.database().begin_read()?;
        let nodes = crate::nodes::ReadNodes::new(&txn, self.sealing());
        Ok(synap_core::tree::diff(&nodes, before, after)?)
    }

    /// 投影映射里某个命名空间的树根。没有这棵树时是 `None`。
    pub fn projection_root_of(
        &self,
        record: &RootRecord,
        namespace: &synap_core::ProjNamespace,
    ) -> Result<Option<synap_core::NodeHash>, StoreError> {
        let txn = self.database().begin_read()?;
        let nodes = crate::nodes::ReadNodes::new(&txn, self.sealing());
        let key = crate::projection::map_key(namespace)?;
        let bytes = synap_core::tree::get(&nodes, record.projections, &key)?;
        crate::projection::map_root(bytes)
    }

    /// 两个根之间各投影的增删行。没变化的投影不出现。
    pub fn projection_delta(
        &self,
        before: &RootRecord,
        after: &RootRecord,
        limit: usize,
    ) -> Result<Vec<ProjectionDelta>, StoreError> {
        let txn = self.database().begin_read()?;
        let nodes = crate::nodes::ReadNodes::new(&txn, self.sealing());
        let maps = synap_core::tree::diff(&nodes, before.projections, after.projections)?;
        let mut out = Vec::new();
        for change in maps {
            let (namespace, rest) =
                synap_core::split_namespace(&change.key).map_err(|_| StoreError::CorruptValue)?;
            if !rest.is_empty() {
                return Err(StoreError::CorruptValue);
            }
            let rows = synap_core::tree::diff(
                &nodes,
                crate::projection::map_root(change.before)?,
                crate::projection::map_root(change.after)?,
            )?;
            let mut added = 0u64;
            let mut removed = 0u64;
            let mut first = Vec::new();
            for row in rows {
                match (&row.before, &row.after) {
                    (None, Some(value)) => {
                        added += 1;
                        if first.len() < limit {
                            first.push(value.clone());
                        }
                    }
                    (Some(_), None) => removed += 1,
                    (Some(left), Some(right)) if left != right => {
                        removed += 1;
                        added += 1;
                        if first.len() < limit {
                            first.push(right.clone());
                        }
                    }
                    _ => {}
                }
            }
            if added == 0 && removed == 0 {
                continue;
            }
            out.push(ProjectionDelta {
                name: namespace.proj_id,
                added,
                removed,
                first,
            });
        }
        Ok(out)
    }

    /// 两份根记录的 heads 差异。键是实体 id 的文本。
    pub fn head_delta(
        &self,
        before: &RootRecord,
        after: &RootRecord,
    ) -> Result<Vec<HeadDelta>, StoreError> {
        let txn = self.database().begin_read()?;
        let nodes = crate::nodes::ReadNodes::new(&txn, self.sealing());
        let changes = synap_core::tree::diff(&nodes, before.heads, after.heads)?;
        Ok(changes
            .into_iter()
            .map(|change| (change.key, change.before, change.after))
            .collect())
    }

    /// 草稿现在这份根记录。
    pub fn draft_record(&self, id: &str) -> Result<RootRecord, StoreError> {
        let txn = self.database().begin_read()?;
        let roots = txn.open_table(ROOTS)?;
        let (record, _) = load_root(&roots, &draft_root_name(id))?
            .ok_or_else(|| StoreError::DraftMissing(id.to_owned()))?;
        Ok(record)
    }

    /// 在一份根记录上读实体的头。快照不在 `roots` 表的名字里时用。
    pub fn heads_in(
        &self,
        record: &RootRecord,
        entity: &synap_core::EntityId,
    ) -> Result<Vec<synap_core::BlockHash>, StoreError> {
        let txn = self.database().begin_read()?;
        let nodes = crate::nodes::ReadNodes::new(&txn, self.sealing());
        let encoded = synap_core::tree::get(&nodes, record.heads, entity.as_bytes())?;
        encoded
            .as_deref()
            .map_or(Ok(Vec::new()), crate::heads::decode_heads)
    }

    /// 在一份根记录上读生效的定义：`(定义键, 定义块哈希)`，按键排序。
    pub fn defs_in(
        &self,
        record: &RootRecord,
    ) -> Result<Vec<(Vec<u8>, synap_core::BlockHash)>, StoreError> {
        let txn = self.database().begin_read()?;
        let nodes = crate::nodes::ReadNodes::new(&txn, self.sealing());
        let pairs = crate::view::everything(&nodes, record.defs)?;
        pairs
            .into_iter()
            .map(|(key, value)| Ok((key, crate::view::block_hash(&value)?)))
            .collect()
    }

    /// 删掉一个根名字。不删块。
    pub fn drop_root_name(&self, name: &str) -> Result<(), StoreError> {
        let txn = self.database().begin_write()?;
        txn.open_table(ROOTS)?.remove(name.as_bytes())?;
        txn.commit()?;
        self.note_gc_work(1);
        Ok(())
    }

    fn adopt(&self, id: &str, source: &str, check: BaseCheck) -> Result<RootHash, StoreError> {
        let txn = self.database().begin_write()?;
        let drafts = txn.open_table(DRAFTS)?;
        let meta: DraftMeta = serde_json::from_slice(
            drafts
                .get(id.as_bytes())?
                .ok_or_else(|| StoreError::DraftMissing(id.to_owned()))?
                .value(),
        )
        .map_err(|_| StoreError::CorruptValue)?;
        drop(drafts);
        let roots = txn.open_table(ROOTS)?;
        let (source_record, _) =
            load_root(&roots, source)?.ok_or_else(|| StoreError::DraftMissing(id.to_owned()))?;
        let (old_main_record, old_main) = match load_root(&roots, MAIN_ROOT)? {
            Some((record, hash)) => (record, Some(hash)),
            None => (RootRecord::empty(), None),
        };
        drop(roots);
        // 期望的 main 在这里核一次：调用方读到的值和写事务里的一致才动手。
        let base_ok = match check {
            BaseCheck::DraftBase => meta.base == old_main.map(|hash| hash.hex()),
            BaseCheck::Expected(want) => old_main == want,
        };
        if !base_ok {
            return Err(StoreError::DraftStale);
        }
        let adopted = RootRecord {
            prev: old_main,
            ..source_record
        };
        let nodes = crate::nodes::WriteNodes::new(&txn, self.sealing());
        // 监听者只看 main：这次换根在投影上改了什么，和普通提交一样在提交后通知。
        let writes = crate::projection::changes_between(
            &nodes,
            old_main_record.projections,
            adopted.projections,
        )?;
        let blocks = txn.open_table(crate::tables::BLOCKS)?;
        let mut sync_ids = txn.open_table(crate::tables::SYNC_IDS)?;
        let sync_key = self.sync_key();
        crate::commit::walk_blocks(
            &nodes,
            adopted.heads,
            &blocks,
            &self.frame_codec(),
            |hash| {
                let id = synap_core::SyncId::derive(&hash, &sync_key);
                if sync_ids.get(id.as_bytes())?.is_some() {
                    return Ok(false);
                }
                sync_ids.insert(id.as_bytes(), hash.as_bytes())?;
                Ok(true)
            },
        )?;
        drop(sync_ids);
        drop(blocks);
        let hash = store_root(&txn, MAIN_ROOT, &adopted)?;
        crate::roots::remember(&txn, &adopted)?;
        txn.open_table(ROOTS)?
            .remove(draft_root_name(id).as_bytes())?;
        if source != draft_root_name(id) {
            txn.open_table(ROOTS)?.remove(source.as_bytes())?;
        }
        txn.open_table(DRAFTS)?.remove(id.as_bytes())?;
        txn.commit()?;
        self.note_gc_work(meta.steps.len() + writes.iter().map(|w| w.ops.len()).sum::<usize>());
        // adopt 只写 main：换根成功之后，和普通 main 提交一样推一次投影行变更。
        crate::round::notify(&self.coord, &writes)?;
        Ok(hash)
    }

    fn expire_drafts(&self, now_ms: u64) -> Result<(), StoreError> {
        let stale = {
            let txn = self.database().begin_read()?;
            let drafts = txn.open_table(DRAFTS)?;
            let mut stale = Vec::new();
            for item in drafts.iter()? {
                let (key, value) = item?;
                let meta: DraftMeta =
                    serde_json::from_slice(value.value()).map_err(|_| StoreError::CorruptValue)?;
                if now_ms.saturating_sub(meta.touched_ms) > DRAFT_TTL_MS {
                    let id =
                        std::str::from_utf8(key.value()).map_err(|_| StoreError::CorruptValue)?;
                    stale.push(id.to_owned());
                }
            }
            stale
        };
        for id in stale {
            self.remove_draft(&id)?;
        }
        Ok(())
    }

    fn remove_draft(&self, id: &str) -> Result<(), StoreError> {
        let txn = self.database().begin_write()?;
        txn.open_table(ROOTS)?
            .remove(draft_root_name(id).as_bytes())?;
        txn.open_table(DRAFTS)?.remove(id.as_bytes())?;
        txn.commit()?;
        self.note_gc_work(1);
        Ok(())
    }

    fn draft_meta(&self, id: &str) -> Result<DraftMeta, StoreError> {
        let txn = self.database().begin_read()?;
        let drafts = txn.open_table(DRAFTS)?;
        let Some(guard) = drafts.get(id.as_bytes())? else {
            return Err(StoreError::DraftMissing(id.to_owned()));
        };
        serde_json::from_slice(guard.value()).map_err(|_| StoreError::CorruptValue)
    }

    fn with_meta(&self, id: &str, edit: impl FnOnce(&mut DraftMeta)) -> Result<(), StoreError> {
        let txn = self.database().begin_write()?;
        let mut drafts = txn.open_table(DRAFTS)?;
        let Some(guard) = drafts.get(id.as_bytes())? else {
            return Err(StoreError::DraftMissing(id.to_owned()));
        };
        let mut meta: DraftMeta =
            serde_json::from_slice(guard.value()).map_err(|_| StoreError::CorruptValue)?;
        drop(guard);
        edit(&mut meta);
        drafts.insert(id.as_bytes(), encode_meta(&meta).as_slice())?;
        drop(drafts);
        txn.commit()?;
        Ok(())
    }
}

/// 在提交的写事务里追加一步：日志条目和新根一起落盘。
///
/// `root_after` 是提交刚写下的根记录编码（十六进制）。事务由调用方提交；
/// 这里返回错误时调用方整个提交回滚，根保持原样。
pub(crate) fn append_step_in_txn(
    txn: &redb::WriteTransaction,
    step: DraftStepCommit,
    root_after: String,
) -> Result<(), StoreError> {
    let DraftStepCommit {
        draft,
        mut step,
        now_ms,
    } = step;
    step.ok = true;
    step.error = None;
    step.root_after = Some(root_after);
    let mut drafts = txn.open_table(DRAFTS)?;
    let Some(guard) = drafts.get(draft.as_bytes())? else {
        return Err(StoreError::DraftMissing(draft));
    };
    let mut meta: DraftMeta =
        serde_json::from_slice(guard.value()).map_err(|_| StoreError::CorruptValue)?;
    drop(guard);
    meta.touched_ms = now_ms;
    meta.steps.push(step);
    drafts.insert(
        draft.as_bytes(),
        encode_meta(&meta).as_slice(),
    )?;
    Ok(())
}

pub(crate) fn draft_root_name(id: &str) -> String {
    format!("draft/{id}")
}

fn fresh_id() -> String {
    hex(&rand::random::<[u8; 16]>())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 15) as usize] as char);
    }
    text
}

fn unhex(text: &str) -> Result<Vec<u8>, StoreError> {
    if !text.len().is_multiple_of(2) {
        return Err(StoreError::CorruptValue);
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_val(bytes[i])?;
        let lo = hex_val(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

fn hex_val(byte: u8) -> Result<u8, StoreError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(StoreError::CorruptValue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit::CommitBatch;
    use crate::testing::{block, eid, TempDir};
    use redb::ReadableDatabase;

    #[test]
    fn draft_write_stays_off_main_until_fast_forward() {
        let dir = TempDir::new("draft");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        let entity = eid(1);
        let written = block(entity, vec![], b"a1");
        volume
            .commit(
                &Volume::draft_root_name(&id),
                None,
                CommitBatch {
                    blocks: vec![written],
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        assert!(volume
            .view(MAIN_ROOT)
            .unwrap()
            .heads(&entity)
            .unwrap()
            .is_empty());
        assert_eq!(
            volume
                .view(&Volume::draft_root_name(&id))
                .unwrap()
                .heads(&entity)
                .unwrap()
                .len(),
            1
        );

        let root = volume.root(&Volume::draft_root_name(&id)).unwrap().unwrap();
        let record = {
            let txn = volume.database().begin_read().unwrap();
            let roots = txn.open_table(ROOTS).unwrap();
            load_root(&roots, &Volume::draft_root_name(&id))
                .unwrap()
                .unwrap()
                .0
        };
        volume
            .push_draft_step(
                &id,
                DraftStep {
                    tool: "construct".into(),
                    args: serde_json::json!({"title": "a"}),
                    ok: true,
                    error: None,
                    created: vec!["e".into()],
                    reads: vec![],
                    writes: vec!["e".into()],
                    queries: vec![],
                    root_after: Some(hex(&record.encode())),
                    deps: Vec::new(),
                },
                2,
            )
            .unwrap();
        let _ = root;
        volume.fast_forward_draft(&id).unwrap();
        assert_eq!(
            volume
                .view(MAIN_ROOT)
                .unwrap()
                .heads(&entity)
                .unwrap()
                .len(),
            1
        );
        assert!(volume.list_drafts(3).unwrap().is_empty());
    }

    #[test]
    fn undo_restores_the_root_and_truncates_the_log() {
        let dir = TempDir::new("draft-undo");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        let snapshot = volume.draft_snapshot(&id).unwrap();
        let entity = eid(2);
        volume
            .commit(
                &Volume::draft_root_name(&id),
                None,
                CommitBatch {
                    blocks: vec![block(entity, vec![], b"b1")],
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        let txn = volume.database().begin_read().unwrap();
        let after = load_root(
            &txn.open_table(ROOTS).unwrap(),
            &Volume::draft_root_name(&id),
        )
        .unwrap()
        .unwrap()
        .0;
        drop(txn);
        volume
            .push_draft_step(
                &id,
                DraftStep {
                    tool: "construct".into(),
                    args: serde_json::json!({}),
                    ok: true,
                    error: None,
                    created: vec![],
                    reads: vec![],
                    writes: vec![],
                    queries: vec![],
                    root_after: Some(hex(&after.encode())),
                    deps: Vec::new(),
                },
                2,
            )
            .unwrap();
        volume.undo_draft(&id, 1, 3).unwrap();
        let restored = {
            let txn = volume.database().begin_read().unwrap();
            load_root(
                &txn.open_table(ROOTS).unwrap(),
                &Volume::draft_root_name(&id),
            )
            .unwrap()
            .unwrap()
            .0
        };
        assert_eq!(restored, snapshot);
        assert!(volume.draft_steps(&id).unwrap().is_empty());
        assert!(volume
            .view(&Volume::draft_root_name(&id))
            .unwrap()
            .heads(&entity)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn fast_forward_refuses_when_main_moved() {
        let dir = TempDir::new("draft-stale");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks: vec![block(eid(3), vec![], b"m")],
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        let err = volume.fast_forward_draft(&id).unwrap_err();
        assert!(matches!(err, StoreError::DraftStale));
        assert_eq!(volume.list_drafts(2).unwrap(), vec![id]);
    }

    fn ok_step(tool: &str) -> DraftStep {
        DraftStep {
            tool: tool.into(),
            args: serde_json::json!({}),
            ok: true,
            error: None,
            created: Vec::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            queries: Vec::new(),
            root_after: None,
            deps: Vec::new(),
        }
    }

    #[test]
    fn replay_roots_belong_to_one_process_and_restart_reclaims_them() {
        let dir = TempDir::new("replay-root");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        let name = volume.fork_replay_root("crashed").unwrap();
        assert!(name.starts_with(REPLAY_ROOT_PREFIX), "{name}");
        assert!(name.contains(&std::process::id().to_string()), "{name}");
        assert!(volume.root(&name).unwrap().is_some());
        // 别的根不许从这个入口删。
        assert!(matches!(
            volume.drop_replay_root(MAIN_ROOT),
            Err(StoreError::NotReplayRoot(_))
        ));
        assert!(matches!(
            volume.drop_replay_root(&Volume::draft_root_name(&id)),
            Err(StoreError::NotReplayRoot(_))
        ));
        // 重启：遗留的重放根被回收，main 与用户草稿都还在。
        let main = volume.root(MAIN_ROOT).unwrap();
        assert_eq!(volume.reclaim_replay_roots().unwrap(), vec![name.clone()]);
        assert!(volume.root(&name).unwrap().is_none());
        assert_eq!(volume.root(MAIN_ROOT).unwrap(), main);
        assert_eq!(volume.list_drafts(2).unwrap(), vec![id]);
    }

    #[test]
    fn a_logged_step_without_dependency_fields_reads_as_no_dependencies() {
        let legacy: DraftStep = serde_json::from_value(serde_json::json!({
            "tool": "get",
            "args": {"entity": "x"},
            "ok": true,
            "error": null,
            "created": [],
            "reads": ["x"],
            "writes": [],
            "queries": ["p"],
            "root_after": null
        }))
        .expect("legacy step");
        assert!(
            legacy.deps.is_empty(),
            "a missing field is an empty list, never a dependency"
        );
        // 空依赖不写进日志：旧读端也能解码新写下的空步骤。
        let bytes = serde_json::to_vec(&legacy).unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("deps"));
        // 新字段能原样往返，重放核对用的是记录时的值。
        let dep = DraftDep::Definitions {
            defs: Some("ab".to_owned()),
        };
        let step = DraftStep {
            deps: vec![dep.clone()],
            ..legacy
        };
        let round: DraftStep =
            serde_json::from_slice(&serde_json::to_vec(&step).unwrap()).unwrap();
        assert_eq!(round.deps, vec![dep]);
    }

    #[test]
    fn a_committed_step_records_its_own_root() {
        let dir = TempDir::new("draft-step");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        let entity = eid(4);
        volume
            .commit_draft_step(
                None,
                CommitBatch::of_blocks(vec![block(entity, vec![], b"s1")]),
                DraftStepCommit {
                    draft: id.clone(),
                    step: ok_step("construct"),
                    now_ms: 2,
                },
            )
            .unwrap();
        let steps = volume.draft_steps(&id).unwrap();
        assert_eq!(steps.len(), 1);
        assert!(steps[0].ok);
        let root_hex = volume.draft_root_hex(&id).unwrap();
        assert_eq!(steps[0].root_after.as_deref(), Some(root_hex.as_str()));
        assert_eq!(
            steps[0].root_after,
            Some(hex(&volume.draft_record(&id).unwrap().encode()))
        );
        assert_eq!(
            volume
                .view(&Volume::draft_root_name(&id))
                .unwrap()
                .heads(&entity)
                .unwrap()
                .len(),
            1
        );

        // 根没变的提交也要把这一步记下来，`root_after` 就是现在的根。
        volume
            .commit_draft_step(
                None,
                CommitBatch::default(),
                DraftStepCommit {
                    draft: id.clone(),
                    step: ok_step("plugin"),
                    now_ms: 3,
                },
            )
            .unwrap();
        let steps = volume.draft_steps(&id).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].root_after, steps[0].root_after);
        assert_eq!(volume.draft_root_hex(&id).unwrap(), root_hex);
    }

    #[test]
    fn adopt_refuses_when_main_moved_during_replay() {
        let dir = TempDir::new("draft-adopt-stale");
        let volume = dir.volume();
        let id = volume.open_draft(1).unwrap();
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(eid(5), vec![], b"m1")]),
            )
            .unwrap();
        let seen = volume.root(MAIN_ROOT).unwrap();
        let temp = "replay/test";
        volume.fork_root(temp).unwrap();
        // 重放期间 main 被别人挪了。
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(eid(6), vec![], b"m2")]),
            )
            .unwrap();
        let moved = volume.root(MAIN_ROOT).unwrap();
        let err = volume.adopt_draft_root(&id, temp, seen).unwrap_err();
        assert!(matches!(err, StoreError::DraftStale));
        // main、草稿、临时根都没动。
        assert_eq!(volume.root(MAIN_ROOT).unwrap(), moved);
        assert_eq!(volume.list_drafts(2).unwrap(), vec![id.clone()]);
        assert!(volume.root(temp).unwrap().is_some());

        // 核对用的是写事务里的 main：传当前的根就能换上。
        volume.adopt_draft_root(&id, temp, moved).unwrap();
        assert!(volume.list_drafts(3).unwrap().is_empty());
    }
}
