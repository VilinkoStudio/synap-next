//! 把类型系统接到 store 上：插件块、实体写入、一轮投影。
//!
//! 这一层不实现 merge/upgrade/冲突；单实体出现多个 Head 时，读取侧先按 Hlc 取最新的一个
//! 并记一条 [`Issue`]，写入侧报错。
//!
//! 错误按范围隔离：坏插件只停用它自己，坏实体只让它在投影里缺席，
//! 都记成 [`Issue`]；库本身永远能打开。
//! 每次提交都显式带上目标根、这个根上的定义和按这套定义算投影的驱动
//! （[`CommitTarget`]），不再临时替换卷上登记的全局驱动：那样在切换的间隙
//! 别的提交会拿错定义算投影。Lua 状态不需要跨线程，也没有 `ingest -> driver -> Lua` 的回环。

use serde::Serialize;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use synap_core::{
    Block, BlockHash, BlockHeader, CanonicalValue, EntityId, Hlc, IndexKey, KeyComponent,
    KeyScalar, NodeHash, ProjNamespace, SchemaId, TraitId,
};
use synap_store::{
    CommitBatch, CommitReport, DraftDep, DraftStep, DraftStepCommit, KeyWindow, NamespaceWrite,
    ProjChange, ProjectionDriver, RootHash, ScanDir, StoreError, View, Volume, World, MAIN_ROOT,
};

use crate::error::PluginError;
use crate::plugin::Plugin;
use crate::pool::{Pool, PoolError};
use crate::projection::{self, Delta, Stage};
use crate::registry::{Definitions, Registry};
use crate::revision::{self, DefKey, DefinitionRecord};
use crate::text::to_json;
use crate::types::VersionedName;
use crate::SEARCH_PROJECTION;

mod batch;
mod entity;
mod oplog;
mod writing;

pub use batch::{BatchOp, BATCH_OP_LIMIT};
use entity::{EntityExecutor, EntityOp};
pub use writing::{Writing, WritingConflict, WritingPublish, WritingReceipt};

pub(crate) type Row = (IndexKey, Vec<u8>);

/// 系统内置用户实体时间流投影名：按实体最新写入 HLC 倒序，
/// 作为全新空库的默认初始页面兜底（不依赖任何插件或 `std/Temporal@1`）。
pub const SYS_TIMELINE: &str = "sys/timeline";

/// Reverse references from user entities.
pub const SYS_BACKLINKS: &str = "sys/backlinks";

pub fn sys_backlinks_namespace() -> ProjNamespace {
    ProjNamespace {
        proj_id: SYS_BACKLINKS.into(),
        def_hash: *blake3::hash(b"synap:sys/backlinks@1").as_bytes(),
    }
}

/// 原有反链的首键是 UUID 文本。接受 ref 作首分量，保留原索引和游标。
pub(crate) fn normalize_prefix(projection: &str, prefix: &mut [KeyComponent]) {
    if let (SYS_BACKLINKS, Some(first)) = (projection, prefix.first_mut()) {
        if let KeyScalar::Ref(id) = &first.scalar {
            first.scalar = KeyScalar::Text(id.to_string());
        }
    }
}

fn system_namespace(name: &str) -> Option<ProjNamespace> {
    match name {
        SYS_TIMELINE => Some(sys_timeline_namespace()),
        SYS_BACKLINKS => Some(sys_backlinks_namespace()),
        _ => None,
    }
}

/// `sys/timeline` 的固定物理命名空间。
pub fn sys_timeline_namespace() -> ProjNamespace {
    ProjNamespace {
        proj_id: SYS_TIMELINE.to_owned(),
        // A new namespace rebuilds existing vaults with the current row filter.
        def_hash: *blake3::hash(b"synap:sys/timeline@2").as_bytes(),
    }
}

/// 记下来、但不阻断库运行的问题：停用的插件、投影里缺席的实体、未合并的分叉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// 出问题的东西，例如 `plugin me.course` 或 `entity 0193…`。
    pub subject: String,
    /// 给人（和 AI）看的原因。
    pub message: String,
}

const MAX_ISSUES: usize = 1000;

/// Engine 的错误。
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// 插件层错误。
    #[error("plugin: {0}")]
    Plugin(#[from] PluginError),
    /// 存储层错误。
    #[error("store: {0}")]
    Store(#[from] StoreError),
    /// 规范值编解码错误。
    #[error("codec: {0}")]
    Codec(#[from] synap_core::CoreError),
    /// 实体不存在。
    #[error("entity `{0}` does not exist")]
    EntityNotFound(EntityId),
    /// An existing entity already has a tombstone head.
    #[error("entity `{0}` is already deleted")]
    Deleted(EntityId),
    /// Internal definitions may only be changed through definition operations.
    #[error("cannot delete runtime definition `{0}`")]
    RuntimeDefinition(EntityId),
    /// Host-protected entities may be read, edited and hidden, but not deleted.
    #[error("entity `{0}` is protected and cannot be deleted")]
    Protected(EntityId),
    /// 单实体多 Head 需要 merge，本层还没实现。
    #[error("entity `{entity}` has {heads} heads; merge is not implemented")]
    MultipleHeads {
        /// 实体。
        entity: EntityId,
        /// Head 数。
        heads: usize,
    },
    /// 数据块引用的插件版本不在本机。
    #[error("schema `{0}` is not owned by a loaded plugin")]
    UnknownSchema(String),
    /// 同一个插件 id 的来源已经安装，且内容不同。
    #[error("plugin `{0}` is already installed with a different source")]
    PluginConflict(String),
    /// No plugin has this namespace on the selected root.
    #[error("plugin `{0}` is unknown")]
    UnknownPlugin(String),
    /// 投影名不存在。
    #[error("projection `{0}` is unknown")]
    UnknownProjection(String),
    /// 声明式视图不存在。
    #[error("view `{0}` is unknown")]
    UnknownView(String),
    /// 发现了多个同名 Schema（不同大版本），本层不会选。
    #[error("schema `{0}` has several loaded major versions")]
    AmbiguousSchema(String),
    /// 线程池错误。
    #[error("pool: {0}")]
    Pool(#[from] PoolError),
    /// worker 内的错误。`PluginError` 不是 `Send`，跨线程只带文本。
    #[error("worker: {0}")]
    Worker(String),
    /// 读写明文导出目录失败。
    #[error("io: {0}")]
    Io(String),
    /// 破坏性导入被拒绝：输入不完整，或者空集清库没有确认。
    #[error("import refused: {0}")]
    ImportRefused(String),
    /// 草稿重放遇到日志里没有的工具，或参数对不上。
    #[error("draft: {0}")]
    Draft(String),
    /// 调用参数不合法，例如空的批量读取。
    #[error("{0}")]
    InvalidInput(String),
    /// 请求数量或结果大小超过上限。
    #[error("{0}")]
    TooLarge(String),
    /// 旧版本的记录不能直接按新版 Trait 写：先显式迁移，或修好插件的 `upgrade` 再重试。
    ///
    /// 旧 head 保留，原因随错误返回；迁移块只由父块和目标定义决定。
    #[error("schema `{schema}` needs migration before it can be written: {reason}")]
    MigrationRequired {
        /// 记录所属的 Schema。
        schema: String,
        /// 升级失败或升级结果仍不可用的原因。
        reason: String,
    },
    /// 工作稿没存上或没发布：已有的正文和工作稿都没动。
    #[error("writing: {0}")]
    Writing(#[from] WritingConflict),
    /// 草稿已经换到 main 上，但重新加载失败：不能当作没应用。
    #[error("draft applied to main, but reloading it failed: {message}")]
    AppliedReload {
        /// 重新加载时的错误原文。
        message: String,
    },
}

/// 单调 HLC。物理时间只前进不后退；同一毫秒靠 logical 排序。
struct Clock {
    physical_ms: u64,
    logical: u16,
    node_id: u32,
}

impl Clock {
    fn new(node_id: u32) -> Self {
        Self {
            physical_ms: 0,
            logical: 0,
            node_id,
        }
    }

    /// 观察到一个已有的时间戳，保证之后发出的都比它大。
    fn observe(&mut self, seen: Hlc) {
        if (seen.physical_ms, seen.logical) > (self.physical_ms, self.logical) {
            self.physical_ms = seen.physical_ms;
            self.logical = seen.logical;
        }
    }

    /// 比所有父块都新的时间戳。
    fn after(&mut self, parents: &[Hlc]) -> Hlc {
        for parent in parents {
            self.observe(*parent);
        }
        self.next()
    }

    fn next(&mut self) -> Hlc {
        let now = now_ms();
        if now > self.physical_ms {
            self.physical_ms = now;
            self.logical = 0;
        } else if let Some(logical) = self.logical.checked_add(1) {
            self.logical = logical;
        } else {
            self.physical_ms = self.physical_ms.saturating_add(1);
            self.logical = 0;
        }
        Hlc {
            physical_ms: self.physical_ms,
            logical: self.logical,
            node_id: self.node_id,
        }
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 一棵定义树在内存里的样子：注册表、它的解释器和 worker。
///
/// 定义树按内容寻址，根哈希相同就是同一批定义，所以各个根可以共用一份。
struct Loaded {
    /// 出自哪棵树。`None` 是空树，或者有定义块没读出来：都不拿来共用。
    defs: Option<NodeHash>,
    registry: Rc<Registry>,
    pool: Arc<Pool>,
}

impl Loaded {
    fn new(
        defs: Option<NodeHash>,
        registry: Registry,
        workers: usize,
    ) -> Result<Self, EngineError> {
        Ok(Self {
            defs,
            pool: Arc::new(Pool::new(registry.definitions_arc(), workers)?),
            registry: Rc::new(registry),
        })
    }

    fn is(&self, defs: Option<NodeHash>) -> bool {
        defs.is_some() && self.defs == defs
    }

    fn owns(&self, registry: &Registry) -> bool {
        std::ptr::eq(&*self.registry, registry)
    }
}

/// 一个库的运行时：插件、写入、投影。
pub struct Engine {
    volume: Volume,
    /// main 上生效的定义。
    main: Loaded,
    /// 最近一次用到的另一套定义，通常是正在试装插件的草稿。最多留一套。
    trial: RefCell<Option<Loaded>>,
    /// 当前加载的每个插件的定义指纹。不写进数据块。
    plugins: BTreeMap<String, BlockHash>,
    /// 见过的 Schema 修订 → 插件 id。旧修订上的数据用当前代码读。
    versions: BTreeMap<BlockHash, String>,
    /// main 上有待补算的旧修订；仅缓存当前根的状态，撤销要以恢复的根为准。
    unsettled: bool,
    startup_plugins: BTreeSet<String>,
    /// 实体操作的唯一执行者：时钟、署名和删除保护都在里面。
    executor: EntityExecutor,
    issues: Arc<Mutex<Vec<Issue>>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("plugins", &self.plugins)
            .finish_non_exhaustive()
    }
}

/// 应用一份草稿的结果。提醒时原草稿还在。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftApply {
    /// 已经换成 main。
    Applied,
    /// 重放成功了，但 main 改过草稿读过或写过的实体。没有换根。
    Warning {
        /// 被两边都碰过的实体。
        entities: Vec<String>,
    },
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 15) as usize] as char);
    }
    text
}

fn unhex(text: &str) -> Result<Vec<u8>, EngineError> {
    if !text.len().is_multiple_of(2) {
        return Err(EngineError::Draft("bad hex".into()));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let hi = hex_val(bytes[index])?;
        let lo = hex_val(bytes[index + 1])?;
        out.push((hi << 4) | lo);
        index += 2;
    }
    Ok(out)
}

fn hex_val(byte: u8) -> Result<u8, EngineError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(EngineError::Draft("bad hex".into())),
    }
}

/// 读结果的摘要：同一批行、同一个游标序列得到同一个十六进制串。
///
/// `serde_json::to_vec` 对 `Value` 不会失败（数值已经过 JSON 校验，键都是字符串），
/// 这条不变量只在这里成立一次。
fn digest_json(value: &serde_json::Value) -> String {
    let bytes = serde_json::to_vec(value).expect("JSON values always serialize");
    hex_bytes(blake3::hash(&bytes).as_bytes())
}

fn rows_digest(rows: &[serde_json::Value]) -> String {
    digest_json(&json!({ "rows": rows }))
}

struct CountingWriter(usize);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serialized JSON byte length of one value, without keeping the bytes.
fn json_encoded_len<T: Serialize>(value: &T) -> Result<usize, EngineError> {
    let mut sink = CountingWriter(0);
    serde_json::to_writer(&mut sink, value).map_err(|err| EngineError::Io(err.to_string()))?;
    Ok(sink.0)
}

fn batch_get_too_large() -> EngineError {
    EngineError::TooLarge(format!(
        "batch get result exceeds {} bytes",
        crate::read::MAX_RESULT_BYTES
    ))
}

fn push_batch_result(
    results: &mut Vec<serde_json::Value>,
    total: &mut usize,
    item: serde_json::Value,
) -> Result<(), EngineError> {
    let next = json_encoded_len(&item)?
        .checked_add(usize::from(!results.is_empty()))
        .and_then(|bytes| total.checked_add(bytes))
        .ok_or_else(batch_get_too_large)?;
    if next > crate::read::MAX_RESULT_BYTES {
        return Err(batch_get_too_large());
    }
    *total = next;
    results.push(item);
    Ok(())
}

/// `rows` 接口的排序键分量进日志的形状：和 `VaultFacts::rows` 的输入一致。
fn key_scalar_json(scalar: &KeyScalar) -> serde_json::Value {
    match scalar {
        KeyScalar::Null => serde_json::Value::Null,
        KeyScalar::Bool(value) => json!(value),
        KeyScalar::Int(value) => json!(value),
        KeyScalar::Text(text) => json!(text),
        KeyScalar::Bytes(bytes) => json!({ "$bytes": hex_bytes(bytes) }),
        KeyScalar::Ref(id) => json!({ "$ref": id.to_string() }),
    }
}

/// 从日志里的形状还原排序键分量；认不出就是证明不了，不能当成空窗口。
fn key_scalars(value: &serde_json::Value) -> Result<Vec<KeyScalar>, ()> {
    let serde_json::Value::Array(items) = value else {
        return Err(());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(match item {
            serde_json::Value::Null => KeyScalar::Null,
            serde_json::Value::Bool(value) => KeyScalar::Bool(*value),
            serde_json::Value::Number(value) => KeyScalar::Int(value.as_i64().ok_or(())?),
            serde_json::Value::String(text) => KeyScalar::Text(text.clone()),
            serde_json::Value::Object(map) if map.len() == 1 => {
                if let Some(serde_json::Value::String(text)) = map.get("$ref") {
                    KeyScalar::Ref(text.parse().map_err(|_| ())?)
                } else if let Some(serde_json::Value::String(text)) = map.get("$bytes") {
                    KeyScalar::Bytes(unhex(text).map_err(|_| ())?)
                } else {
                    return Err(());
                }
            }
            _ => return Err(()),
        });
    }
    Ok(out)
}

struct SchemaBump {
    name: String,
    major: u16,
    key: String,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

fn schema_key(key: &str) -> Option<(String, u16)> {
    let rest = key.strip_prefix("schema ")?;
    let (name, major) = rest.rsplit_once('@')?;
    Some((name.to_owned(), major.parse().ok()?))
}

fn def_entry(
    key: &str,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
) -> Result<serde_json::Value, EngineError> {
    let kind = match (&before, &after) {
        (None, Some(_)) => "added",
        (Some(_), None) => "removed",
        _ => "revision",
    };
    let side = |bytes: &Option<Vec<u8>>| -> serde_json::Value {
        let Some(bytes) = bytes else {
            return serde_json::Value::Null;
        };
        if kind != "revision" {
            if let Some((_, major)) = schema_key(key) {
                return json!(format!("@{major}"));
            }
        }
        json!(hex_bytes(bytes))
    };
    Ok(json!({
        "key": key,
        "from": side(&before),
        "to": side(&after),
        "kind": kind,
    }))
}

fn migration_summary(steps: &[DraftStep]) -> serde_json::Value {
    let mut migrated = 0u64;
    let mut failed = Vec::new();
    for step in steps {
        let Some(migration) = step.args.get("migration") else {
            continue;
        };
        migrated += migration
            .get("migrated")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        if let Some(items) = migration.get("failed").and_then(|value| value.as_array()) {
            failed.extend(items.clone());
        }
    }
    json!({ "migrated": migrated, "failed": failed })
}

/// 一次批量实体读取最多接受的实体 id 数；与 surface 的契约同值。
pub const MAX_BATCH_ENTITIES: usize = 32;

/// 一次提交绑定的目标：根名、这个根上的定义、按这套定义算投影的驱动。
///
/// 写路径都从这里提交，不再临时替换卷上登记的驱动。插件变更时先用候选定义
/// 建好 [`Registry`]，再用它建目标：提交成功时投影按候选定义算，失败时整个
/// 事务回滚，另一个根和它的索引都不受影响。
pub(crate) struct CommitTarget<'a> {
    root: &'a str,
    driver: EngineDriver,
}

impl CommitTarget<'_> {
    /// 这次提交算投影用的驱动。
    pub(crate) fn driver(&self) -> &EngineDriver {
        &self.driver
    }

    /// 把一批块提交到这个根。
    pub(crate) fn commit(
        &self,
        volume: &Volume,
        expected: Option<RootHash>,
        batch: CommitBatch,
    ) -> Result<CommitReport, StoreError> {
        volume.commit_with_driver(self.root, expected, batch, &self.driver)
    }

    /// 单独执行一项实体操作并提交，不记日志。main 直写和重放都走这里。
    fn commit_op(
        &self,
        volume: &Volume,
        executor: &mut EntityExecutor,
        registry: &Registry,
        op: &EntityOp<'_>,
    ) -> Result<(), EngineError> {
        let (seen, change) = executor.run_at(registry, volume.view(self.root)?, op)?;
        self.commit(volume, Some(seen), CommitBatch::of_blocks(change.blocks))?;
        Ok(())
    }

    /// 提交到草稿根，并把这一步写进同一个事务的日志。
    pub(crate) fn commit_step(
        &self,
        volume: &Volume,
        expected: Option<RootHash>,
        batch: CommitBatch,
        step: DraftStepCommit,
    ) -> Result<CommitReport, StoreError> {
        volume.commit_draft_step_on_with_driver(
            self.root,
            expected,
            batch,
            Some(&self.driver),
            step,
        )
    }
}

impl Engine {
    /// 打开一个库。`sources` 里是随包发行/用户安装的插件源码，它们是各插件的当前版本：
    /// 与库里一致就复用，不一致就写入新版本块。`node_id` 传 0 表示从设备身份派生。
    pub fn open(volume: Volume, sources: &[&[u8]], node_id: u32) -> Result<Self, EngineError> {
        Self::open_with_workers(volume, sources, node_id, 1)
    }

    /// 指定投影 worker 数。每个 worker 一套自己的解释器。
    pub fn open_with_workers(
        volume: Volume,
        sources: &[&[u8]],
        node_id: u32,
        workers: usize,
    ) -> Result<Self, EngineError> {
        // 调用方没给 node_id（传 0）时，从本设备的 DeviceId 派生，保证不同设备的 Hlc 不撞。
        let node_id = if node_id == 0 {
            let bytes = volume.device_id();
            let bytes = bytes.as_bytes();
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).max(1)
        } else {
            node_id
        };
        let mut clock = Clock::new(node_id);
        let mut issues = Vec::new();
        // 卷是独占打开的：上一个进程在做重放时崩掉，`replay/` 下的临时根留在这里，
        // root 表会一直留着它们引用的块。打开卷就是重启点，归我们回收。
        for name in volume.reclaim_replay_roots().map_err(EngineError::from)? {
            issues.push(Issue {
                subject: format!("replay root `{name}`"),
                message: "left over by an interrupted replay; reclaimed".to_owned(),
            });
        }
        let mut versions: BTreeMap<BlockHash, String> = BTreeMap::new();
        // 每个定义身份的当前记录。磁盘上的源码再盖过来。
        let mut stored: BTreeMap<DefKey, DefinitionRecord> = BTreeMap::new();
        let mut loaded_defs;
        let mut head_versions = BTreeMap::new();
        let pending;

        // 1. 生效的定义只看 main 根上的 `defs` 树。库里别的定义块（旧修订、同步来的）
        //    不生效，只用来认出旧数据写在哪个 Schema 修订上。顺带把时钟追到库里最新的块。
        {
            let view = volume.view(MAIN_ROOT)?;
            loaded_defs = view.record().defs;
            pending = view.projection_exists(&pending_revisions())?;
            for (key, hash) in view.defs()? {
                let record = view
                    .block(&hash)?
                    .ok_or(StoreError::MissingBlock)
                    .map_err(EngineError::from)
                    .and_then(|block| Ok(DefinitionRecord::decode(&block.payload)?));
                match record {
                    Ok(record) if record.key().encode() == key => {
                        stored.insert(record.key().clone(), record);
                    }
                    Ok(record) => issues.push(Issue {
                        subject: format!("definition {}", record.key()),
                        message: "is filed under another key; ignored".to_owned(),
                    }),
                    Err(error) => {
                        loaded_defs = None;
                        issues.push(Issue {
                            subject: format!("definition block {hash}"),
                            message: format!("cannot be loaded: {error}"),
                        });
                    }
                }
            }
            for entity in view.entities()? {
                for hash in view.heads(&entity)? {
                    let Some(block) = view.block(&hash)? else {
                        continue;
                    };
                    // 定义块不在时间轴上，不能推时钟。
                    if block.header.schema_id.as_str() != "sys/definition" {
                        clock.observe(block.header.hlc);
                        if !block.header.is_tombstone && !is_runtime_block(&block.header.schema_id)
                        {
                            head_versions
                                .insert(block.header.schema_version, block.header.schema_id);
                        }
                        continue;
                    }
                    if let Ok(record) = DefinitionRecord::decode(&block.payload) {
                        if record.schema_name().is_some() {
                            versions.insert(
                                BlockHash::from_bytes(record.revision()),
                                record.owner().to_owned(),
                            );
                        }
                    }
                }
            }
        }
        // 2. 已存定义先收集引用与归属，再验证整批可满足：缺依赖、成环和坏源码
        //    分别停用相关插件，无关插件与旧版可用定义照常生效。`sources` 是收件箱，
        //    不在这里写 main。
        let (registry, resolution) =
            crate::resolve::registry_from_records(stored.values().cloned())?;
        for rejection in resolution.rejected() {
            issues.push(Issue {
                subject: format!("plugin {}", rejection.owner),
                message: format!("disabled: {rejection}"),
            });
        }
        let mut plugins: BTreeMap<String, BlockHash> = BTreeMap::new();
        for plugin in registry.definitions().plugins() {
            plugins.insert(
                plugin.id().to_owned(),
                revision::fingerprint(plugin.records()),
            );
            for record in plugin.records() {
                if record.schema_name().is_some() {
                    versions.insert(
                        BlockHash::from_bytes(record.revision()),
                        plugin.id().to_owned(),
                    );
                }
            }
        }

        let issues = Arc::new(Mutex::new(issues));
        let executor = EntityExecutor::new(clock, volume.device_id());
        // 旧修订不一定带定义块。每次重开都要恢复归属，只有尚未补算的根需要重建。
        for (version, schema) in head_versions {
            remember_revision(&mut versions, registry.definitions(), &schema, version);
        }
        let mut engine = Self {
            volume,
            main: Loaded::new(loaded_defs, registry, workers)?,
            trial: RefCell::new(None),
            plugins,
            versions,
            unsettled: false,
            startup_plugins: BTreeSet::new(),
            executor,
            issues: Arc::clone(&issues),
        };
        // 登记 main 的默认驱动：只给不经过 Engine 的直连提交（同步收帧等）兜底。
        engine
            .volume
            .set_driver(Some(Arc::new(EngineDriver::new(&engine))))?;
        // 回填：库里已有的数据（驱动注册之前落盘的）在这里一次性追上投影；
        // 已经追上的话就是一次空转，不写新根。
        let mut target = engine.main_target();
        target.driver.rebuild = pending;
        target.commit(&engine.volume, None, CommitBatch::default())?;
        // 收件箱：每个源码开草稿、装、应用。失败记 issue，main 的 defs 不动。
        engine.accept_sources(sources);
        Ok(engine)
    }

    /// Protect host-chosen entity ids from deletion while leaving ordinary
    /// writes (rename, hide, restore) available. Intended for startup use.
    pub fn protect_pages(&mut self, pages: impl IntoIterator<Item = EntityId>) {
        self.executor.protect(pages);
    }

    /// Entity ids whose deletion this engine currently refuses.
    pub fn protected_pages(&self) -> &BTreeSet<EntityId> {
        self.executor.protected()
    }

    /// 记下来但没有阻断运行的问题，最早的在前。
    pub fn issues(&self) -> Vec<Issue> {
        self.issues
            .lock()
            .map(|issues| issues.clone())
            .unwrap_or_default()
    }

    fn note(&self, subject: String, message: String) {
        note(&self.issues, subject, message);
    }

    pub(crate) fn next_hlc(&mut self, parents: &[Hlc]) -> Hlc {
        self.executor.after(parents)
    }

    pub(crate) fn schema_of(&self, block: &Block) -> Result<Option<VersionedName>, EngineError> {
        self.schema_for_block(&block.header.schema_id, block.header.schema_version)
    }

    /// 关掉运行时，交回卷（换插件后重开用）。
    pub fn into_volume(self) -> Volume {
        self.volume
    }

    /// 底层卷，测试与读取侧用。
    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// 已加载的插件。
    pub fn registry(&self) -> &Registry {
        &self.main.registry
    }

    /// 某个插件当前定义的指纹。全部修订的哈希，不写进数据块。
    pub fn plugin_version(&self, plugin_id: &str) -> Option<BlockHash> {
        self.plugins.get(plugin_id).copied()
    }

    /// 投影 worker 数。
    pub fn worker_count(&self) -> usize {
        self.main.pool.size()
    }

    /// 投影的物理命名空间。名字不存在时是 `None`。
    pub fn projection_namespace(&self, name: &str) -> Option<ProjNamespace> {
        namespace_in(&self.main.registry, name)
    }

    /// 某个根上的投影物理命名空间：main 用缓存的注册表，草稿用该根的定义。
    pub fn projection_namespace_at(&self, root: &str, name: &str) -> Option<ProjNamespace> {
        if root == MAIN_ROOT {
            return self.projection_namespace(name);
        }
        let registry = self.registry_at(root).ok()?;
        namespace_in(&registry, name)
    }

    /// 在 main 上直接做一项操作：算完就提交，随后追平投影。
    fn write_main(&mut self, op: &EntityOp<'_>) -> Result<(), EngineError> {
        self.main_target()
            .commit_op(&self.volume, &mut self.executor, &self.main.registry, op)
    }

    /// 在草稿里做一项操作，记成一步。
    ///
    /// 成功的一步和新根在同一个事务里落盘；失败的一步只记日志，根不动。
    fn write_draft(&mut self, draft: &str, op: &EntityOp<'_>) -> Result<(), EngineError> {
        let root = Volume::draft_root_name(draft);
        self.check_draft_root(&root)?;
        let registry = self.registry_at(&root)?;
        let deps = self.draft_definition_dep(draft)?;
        let result = self.commit_draft_op(draft, &root, &registry, op, deps.clone());
        if let Err(error) = &result {
            let step = oplog::failed_step(op, error, deps);
            self.volume.push_draft_step(draft, step, now_ms())?;
        }
        result
    }

    fn commit_draft_op(
        &mut self,
        draft: &str,
        root: &str,
        registry: &Registry,
        op: &EntityOp<'_>,
        deps: Vec<DraftDep>,
    ) -> Result<(), EngineError> {
        let view = self.volume.view(root)?;
        let (seen, change) = self.executor.run_at(registry, view, op)?;
        let step = DraftStepCommit {
            draft: draft.to_owned(),
            step: oplog::applied_step(op, &change, deps),
            now_ms: now_ms(),
        };
        self.commit_target(root, registry)?.commit_step(
            &self.volume,
            Some(seen),
            CommitBatch::of_blocks(change.blocks),
            step,
        )?;
        Ok(())
    }

    /// 在 main 上构造一条新实体。
    pub fn create(
        &mut self,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<EntityId, EngineError> {
        let entity = EntityId::new();
        self.write_main(&EntityOp::construct(entity, schema, args))?;
        Ok(entity)
    }

    /// 在一份草稿里构造。新建的 id 记进日志，重放时沿用。
    pub fn create_in_draft(
        &mut self,
        draft: &str,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<EntityId, EngineError> {
        let entity = EntityId::new();
        self.write_draft(draft, &EntityOp::construct(entity, schema, args))?;
        Ok(entity)
    }

    /// 在选定的根上给 subject 挂一项能力。返回新实体的 ID，来源不产生新版本。
    pub fn attach_in(
        &mut self,
        subject: EntityId,
        trait_id: &TraitId,
        schema: Option<&VersionedName>,
        args: CanonicalValue,
        draft: Option<&str>,
    ) -> Result<EntityId, EngineError> {
        let entity = EntityId::new();
        let op = EntityOp::Attach {
            entity,
            subject,
            trait_id: Cow::Borrowed(trait_id),
            provider: schema.map(Cow::Borrowed),
            args: Cow::Owned(args),
        };
        match draft {
            Some(draft) => self.write_draft(draft, &op)?,
            None => self.write_main(&op)?,
        }
        Ok(entity)
    }

    /// 在 main 上调一个 Trait 写方法。
    pub fn write(
        &mut self,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        self.write_main(&EntityOp::call(entity, trait_id, method, args))
    }

    /// 在草稿里调写方法。读集和写集都记这个实体。
    pub fn write_in_draft(
        &mut self,
        draft: &str,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        self.write_draft(draft, &EntityOp::call(entity, trait_id, method, args))
    }

    /// 显式重试一条落后实体的迁移：写被 [`EngineError::MigrationRequired`] 拒绝后，
    /// 修好插件的 `upgrade` 再调这里。
    ///
    /// 成功返回迁移后的头块哈希；已经是最新定义时返回 `None`，重复调用不会再写块。
    /// 失败不写任何块：旧 head 与原因原样保留。
    pub fn migrate_entity(&mut self, entity: EntityId) -> Result<Option<BlockHash>, EngineError> {
        let view = self.volume.view(MAIN_ROOT)?;
        let heads = view.heads(&entity)?;
        let (head_hash, head) = match heads.as_slice() {
            [] => return Ok(None),
            [hash] => (
                *hash,
                view.block(hash)?
                    .ok_or(EngineError::EntityNotFound(entity))?,
            ),
            _ => {
                return Err(EngineError::MultipleHeads {
                    entity,
                    heads: heads.len(),
                })
            }
        };
        drop(view);
        if head.header.is_tombstone
            || head.header.schema_version.is_zero()
            || is_runtime_block(&head.header.schema_id)
        {
            return Ok(None);
        }
        let current = entity::bring_current(&self.main.registry, head_hash, &head)?;
        let Some(block) = current.migration else {
            return Ok(None);
        };
        self.main_target()
            .commit(self.volume(), None, CommitBatch::of_blocks(vec![block]))?;
        Ok(Some(current.hash))
    }

    /// Append a tombstone to a live entity on main.
    pub fn delete(&mut self, entity: EntityId) -> Result<(), EngineError> {
        self.write_main(&EntityOp::Delete { entity })
    }

    /// Append a tombstone and its undoable operation to the same draft transaction.
    pub fn delete_in_draft(&mut self, draft: &str, entity: EntityId) -> Result<(), EngineError> {
        self.write_draft(draft, &EntityOp::Delete { entity })
    }

    /// 明文导入的墓碑：与其它入口同一条删除规则。
    pub(crate) fn tombstone(
        &mut self,
        parent: BlockHash,
        head: &Block,
    ) -> Result<Block, EngineError> {
        self.executor.tombstone(parent, head)
    }

    /// 开一份草稿。
    pub fn open_draft(&self) -> Result<String, EngineError> {
        let id = self.volume.open_draft(now_ms())?;
        if self.unsettled {
            // 草稿从第零步就按唯一大版本解释旧修订，不能沿用缺行的索引。
            if let Err(error) = self.rebuild_projections(&Volume::draft_root_name(&id)) {
                self.volume.discard_draft(&id)?;
                return Err(error);
            }
        }
        Ok(id)
    }

    /// 还开着的草稿。
    pub fn list_drafts(&self) -> Result<Vec<String>, EngineError> {
        Ok(self.volume.list_drafts(now_ms())?)
    }

    /// 丢掉一份草稿。
    pub fn discard_draft(&self, id: &str) -> Result<(), EngineError> {
        self.volume.discard_draft(id)?;
        // 试装的定义多半跟着这份草稿一起不要了；还有别的草稿在用就再解析一次。
        self.trial.take();
        Ok(())
    }

    /// 退回 n 步。再读这份草稿，就是那一步之前的状态。
    pub fn undo_draft(&self, id: &str, n: u32) -> Result<(), EngineError> {
        self.volume.undo_draft(id, n, now_ms())?;
        // 退回到开草稿时的快照（包括只剩读操作、失败步骤）时，main 可能早已推进。
        if n != 0 {
            let root = Volume::draft_root_name(id);
            if self
                .volume
                .view(&root)?
                .projection_exists(&pending_revisions())?
            {
                self.rebuild_projections(&root)?;
            }
        }
        Ok(())
    }

    /// `get` 记进日志：重放时如果这个实体在 main 上变了，要提醒。
    pub fn note_read(&self, draft: &str, entity: &str) -> Result<(), EngineError> {
        let ok: Result<(), EngineError> = Ok(());
        let deps = self.draft_definition_dep(draft)?;
        self.record_step(
            draft,
            "get",
            json!({ "entity": entity }),
            &ok,
            Vec::new(),
            vec![entity.to_owned()],
            Vec::new(),
            Vec::new(),
            deps,
        )
    }

    /// `get_many` 记进日志：同一步记下所有读取实体，重放时按它们核对 main。
    pub fn note_read_many(&self, draft: &str, entities: &[EntityId]) -> Result<(), EngineError> {
        let ok: Result<(), EngineError> = Ok(());
        let deps = self.draft_definition_dep(draft)?;
        let mut reads = Vec::with_capacity(entities.len());
        for entity in entities {
            let text = entity.to_string();
            if !reads.contains(&text) {
                reads.push(text);
            }
        }
        self.record_step(
            draft,
            "get",
            json!({ "entities": &reads }),
            &ok,
            Vec::new(),
            reads,
            Vec::new(),
            Vec::new(),
            deps,
        )
    }

    /// `query` 记进日志：重放时如果这个投影的行变了，要提醒。
    ///
    /// 只记了投影名，没有窗口和结果：重放按整棵投影树比对，比记录窗口更保守。
    pub fn note_query(&self, draft: &str, projection: &str) -> Result<(), EngineError> {
        let ok: Result<(), EngineError> = Ok(());
        let deps = self.draft_definition_dep(draft)?;
        self.record_step(
            draft,
            "query",
            json!({ "projection": projection }),
            &ok,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![projection.to_owned()],
            deps,
        )
    }

    /// `rows` 记进日志：投影、定义修订、前缀/上限和这一页的摘要。
    /// 重放复跑同一个窗口；窗口外的修改不算相关。
    pub fn note_rows(
        &self,
        draft: &str,
        projection: &str,
        key: Option<&[KeyScalar]>,
        limit: usize,
        rows: &[serde_json::Value],
    ) -> Result<(), EngineError> {
        let root = Volume::draft_root_name(draft);
        let namespace = self
            .projection_namespace_at(&root, projection)
            .ok_or_else(|| EngineError::UnknownProjection(projection.to_owned()))?;
        let key = key.map(|key| {
            serde_json::Value::Array(key.iter().map(key_scalar_json).collect::<Vec<_>>())
        });
        let spec = json!({ "projection": projection, "key": key, "limit": limit });
        let dep = DraftDep::Query {
            surface: "rows".to_owned(),
            projection: projection.to_owned(),
            definition: hex_bytes(&namespace.def_hash),
            spec: spec.clone(),
            digest: rows_digest(rows),
        };
        self.note_dependency(draft, spec, vec![dep])
    }

    /// 组查询记进日志：每个命名查询一条依赖，各自带定义修订、窗口和行摘要。
    pub fn note_group(
        &self,
        draft: &str,
        queries: &serde_json::Value,
        result: &serde_json::Value,
    ) -> Result<(), EngineError> {
        let root = Volume::draft_root_name(draft);
        let mut deps = self.draft_definition_dep(draft)?;
        if let Some(results) = result.get("results").and_then(|v| v.as_object()) {
            for (name, spec) in queries.as_object().into_iter().flatten() {
                // 少一条结果就是少一条依赖：宁可让这次读失败，也不能事后当成没依赖。
                let Some(single) = results.get(name) else {
                    return Err(EngineError::Draft(format!(
                        "group read `{name}` has no result to record"
                    )));
                };
                let projection = spec
                    .get("projection")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                // 这条查询当时用的定义由运行时随结果返回；没有就现查这份根。
                let definition = single
                    .get("definition")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        self.projection_namespace_at(&root, &projection)
                            .map(|ns| hex_bytes(&ns.def_hash))
                    })
                    .unwrap_or_default();
                deps.push(DraftDep::Query {
                    surface: "group".to_owned(),
                    projection,
                    definition,
                    spec: spec.clone(),
                    digest: digest_json(&json!({
                        "rows": single.get("rows").cloned().unwrap_or(serde_json::Value::Null),
                        "next": single.get("next").cloned().unwrap_or(serde_json::Value::Null),
                    })),
                });
            }
        }
        self.note_dependency(draft, json!({ "queries": queries }), deps)
    }

    /// 搜索记进日志：查询词、上限和结果摘要。搜索索引也是投影，重放前必核定义。
    pub fn note_search(
        &self,
        draft: &str,
        query: &str,
        limit: usize,
        rows: &[serde_json::Value],
    ) -> Result<(), EngineError> {
        let root = Volume::draft_root_name(draft);
        let definition = self
            .projection_namespace_at(&root, SEARCH_PROJECTION)
            .map(|ns| hex_bytes(&ns.def_hash))
            .unwrap_or_default();
        let spec = json!({ "query": query, "limit": limit });
        let mut deps = self.draft_definition_dep(draft)?;
        deps.push(DraftDep::Query {
            surface: "search".to_owned(),
            projection: SEARCH_PROJECTION.to_owned(),
            definition,
            spec: spec.clone(),
            digest: rows_digest(rows),
        });
        self.note_dependency(draft, spec, deps)
    }

    /// 把一次只读依赖记成一步：`root_after` 是记录时的草稿根，重放不重跑它。
    fn note_dependency(
        &self,
        draft: &str,
        args: serde_json::Value,
        deps: Vec<DraftDep>,
    ) -> Result<(), EngineError> {
        let ok: Result<(), EngineError> = Ok(());
        self.record_step(
            draft,
            "query",
            args,
            &ok,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            deps,
        )
    }

    /// 这一步开始时草稿根上的定义集合。
    pub(crate) fn draft_definition_dep(&self, draft: &str) -> Result<Vec<DraftDep>, EngineError> {
        let root = Volume::draft_root_name(draft);
        let view = self.volume.view(&root)?;
        Ok(vec![DraftDep::Definitions {
            defs: view.record().defs.map(|hash| hex_bytes(hash.as_bytes())),
        }])
    }

    /// 读一页投影行：`rows` 接口在某个根上的实现，也是依赖核对复跑的同一条路径。
    ///
    /// `key` 是排序键前缀；没有就顺着整条索引走。
    pub fn rows_at(
        &self,
        root: &str,
        projection: &str,
        key: Option<&[KeyScalar]>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, EngineError> {
        self.check_known_root(root)?;
        let namespace = self
            .projection_namespace_at(root, projection)
            .ok_or_else(|| EngineError::UnknownProjection(projection.to_owned()))?;
        let window = match key {
            Some(key) => {
                let mut prefix: Vec<_> = key.iter().cloned().map(KeyComponent::asc).collect();
                normalize_prefix(projection, &mut prefix);
                KeyWindow::Prefix(prefix)
            }
            None => KeyWindow::All,
        };
        let page = self.volume.view(root)?.projection_range(
            &namespace,
            &window,
            ScanDir::Forward,
            None,
            limit,
        )?;
        let mut rows = Vec::with_capacity(page.rows.len());
        for row in page.rows {
            let value = CanonicalValue::decode(&row.value)?;
            rows.push(crate::text::to_json(&value));
        }
        Ok(rows)
    }

    /// 应用。main 没动就快进；动了且 `rebase` 为真就重放，干净才换根。
    /// 重放报错或只是提醒时，原草稿不动。
    ///
    /// 换根那一步核对 main：快进对 `base`，重放对开始重放时看到的根。核对在写事务里，
    /// 期间 main 被别人挪了就 `DraftStale`，草稿原样留着。
    ///
    /// 重放前/中逐项核对草稿记下的依赖（定义集合与每一次 rows/group/search 读）：
    /// 任何一项在 main 上已经变了，就停在这里返回 `Warning`——main 不动，草稿留着，
    /// 调用方看到底哪一项变了。无关的修改不挡重放。
    pub fn apply_draft(&mut self, id: &str, rebase: bool) -> Result<DraftApply, EngineError> {
        if self.volume.draft_base_is_main(id)? {
            self.reject_protected_tombstones(&Volume::draft_root_name(id))?;
            self.volume.fast_forward_draft(id)?;
            return self.reload_applied();
        }
        if !rebase {
            return Err(StoreError::DraftStale.into());
        }
        self.reject_protected_tombstones(&Volume::draft_root_name(id))?;
        // 重放开始时的 main；换根时再核对，重放期间 main 动了就拒绝。
        let expected = self.volume.root(MAIN_ROOT)?;
        let steps = self.volume.draft_steps(id)?;
        // 旧日志没有记录定义依赖：只有 main 的定义还停在打开草稿时那一份，
        // 才能证明重放用的是同一套定义。这里只看定义，数据变更不影响这条判断。
        let legacy = steps.iter().any(|step| step.ok && step.deps.is_empty());
        if legacy {
            let snapshot = self.volume.draft_snapshot(id)?;
            let main = self.volume.view(MAIN_ROOT)?;
            if snapshot.defs != main.record().defs {
                return Ok(DraftApply::Warning {
                    entities: vec!["definitions".to_owned()],
                });
            }
        }
        let temp = self.volume.fork_replay_root(id)?;
        if self.unsettled {
            if let Err(error) = self.rebuild_projections(&temp) {
                self.volume.drop_replay_root(&temp)?;
                return Err(error);
            }
        }
        let mut conflicts = Vec::new();
        for step in &steps {
            // 先记下这一步开始前的定义，再重放：重放本身的错误（比如迁移闸门）
            // 优先于“依赖变了”的警告，两者的先后不能被核对顺序改掉。
            let before_defs = self
                .volume
                .view(&temp)
                .map(|view| view.record().defs)
                .map_err(|_| ());
            if let Err(err) = self.replay_step(&temp, step) {
                let _ = self.volume.drop_replay_root(&temp);
                return Err(err);
            }
            if step.ok {
                if let Err(mut mismatch) = self.verify_step_deps(&temp, step, before_defs) {
                    conflicts.append(&mut mismatch);
                    break;
                }
            }
        }
        if !conflicts.is_empty() {
            let _ = self.volume.drop_replay_root(&temp);
            conflicts.sort();
            conflicts.dedup();
            return Ok(DraftApply::Warning {
                entities: conflicts,
            });
        }
        let touched = self.touched_by_main(id)?;
        if !touched.is_empty() {
            self.volume.drop_replay_root(&temp)?;
            return Ok(DraftApply::Warning { entities: touched });
        }
        // 换根失败（比如重放期间 main 动了）时 main 没动，临时根可以丢。
        if let Err(err) = self.volume.adopt_draft_root(id, &temp, expected) {
            let _ = self.volume.drop_replay_root(&temp);
            return Err(err.into());
        }
        self.reload_applied()
    }

    /// A draft that would add a tombstone for a protected entity is refused
    /// even when it was recorded before the host registered protection.
    fn reject_protected_tombstones(&self, draft_root: &str) -> Result<(), EngineError> {
        if self.executor.protected().is_empty() {
            return Ok(());
        }
        let draft = self.volume.view(draft_root)?;
        let main = self.volume.view(MAIN_ROOT)?;
        for &entity in self.executor.protected() {
            let main_heads = main.heads(&entity)?;
            for hash in draft.heads(&entity)? {
                if main_heads.contains(&hash) {
                    continue;
                }
                if draft
                    .block(&hash)?
                    .is_some_and(|block| block.header.is_tombstone)
                {
                    return Err(EngineError::Protected(entity));
                }
            }
        }
        Ok(())
    }

    /// 重放到这一步之前，核对此步记下的依赖是否还成立。
    ///
    /// 比较的是“这一步当时看到的”和“重放到这里时的根”：重放根从当前 main 分出来，
    /// 再按草稿日志重演，所以 main 上任何相关变化都会在这里显形。返回变了的对象名；
    /// 读不出来（投影没了、根坏了）也算证明不了，不能当成没变。
    fn verify_step_deps(
        &self,
        root: &str,
        step: &DraftStep,
        before_defs: Result<Option<synap_core::NodeHash>, ()>,
    ) -> Result<(), Vec<String>> {
        let mut changed = Vec::new();
        for dep in &step.deps {
            let subject = match dep {
                DraftDep::Definitions { defs } => {
                    let current = before_defs
                        .as_ref()
                        .map(|defs| defs.map(|hash| hex_bytes(hash.as_bytes())));
                    match current {
                        Ok(current) if current == *defs => None,
                        _ => Some("definitions".to_owned()),
                    }
                }
                DraftDep::Query { .. } => self.verify_query_dep(root, dep),
            };
            if let Some(subject) = subject {
                changed.push(subject);
            }
        }
        if changed.is_empty() {
            Ok(())
        } else {
            Err(changed)
        }
    }

    fn verify_query_dep(&self, root: &str, dep: &DraftDep) -> Option<String> {
        let DraftDep::Query {
            surface,
            projection,
            definition,
            spec,
            digest,
        } = dep
        else {
            return None;
        };
        let label = if surface == "search" {
            let query = spec
                .get("query")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            format!("search:{query}")
        } else {
            format!("projection:{projection}")
        };
        match surface.as_str() {
            "rows" => self.verify_rows_dep(root, projection, definition, spec, digest),
            "group" => self.verify_group_dep(root, definition, spec, digest),
            "search" => self.verify_search_dep(root, definition, spec, digest),
            _ => Some(label),
        }
    }

    fn verify_rows_dep(
        &self,
        root: &str,
        projection: &str,
        definition: &str,
        spec: &serde_json::Value,
        digest: &str,
    ) -> Option<String> {
        let label = format!("projection:{projection}");
        let namespace = self.projection_namespace_at(root, projection)?;
        if hex_bytes(&namespace.def_hash) != definition {
            return Some(label);
        }
        let key = match spec.get("key") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => match key_scalars(value) {
                Ok(key) => Some(key),
                Err(()) => return Some(label),
            },
        };
        let Some(limit) = spec
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as usize)
        else {
            return Some(label);
        };
        match self.rows_at(root, projection, key.as_deref(), limit) {
            Ok(rows) if rows_digest(&rows) == digest => None,
            _ => Some(label),
        }
    }

    fn verify_group_dep(
        &self,
        root: &str,
        definition: &str,
        spec: &serde_json::Value,
        digest: &str,
    ) -> Option<String> {
        let projection = spec
            .get("projection")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let label = format!("projection:{projection}");
        let body = json!({ "queries": { "dep": spec } });
        let Ok(result) = crate::read::read_group_at(self, &body, root) else {
            return Some(label);
        };
        let single = &result["results"]["dep"];
        if single["definition"].as_str() != Some(definition) {
            return Some(label);
        }
        let digest_again = digest_json(&json!({
            "rows": single["rows"].clone(),
            "next": single["next"].clone(),
        }));
        if digest_again == digest {
            None
        } else {
            Some(label)
        }
    }

    fn verify_search_dep(
        &self,
        root: &str,
        definition: &str,
        spec: &serde_json::Value,
        digest: &str,
    ) -> Option<String> {
        let query = spec.get("query").and_then(serde_json::Value::as_str)?;
        let label = format!("search:{query}");
        let Some(limit) = spec
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as usize)
        else {
            return Some(label);
        };
        let namespace = self.projection_namespace_at(root, SEARCH_PROJECTION);
        let current = namespace
            .as_ref()
            .map(|ns| hex_bytes(&ns.def_hash))
            .unwrap_or_default();
        if current != definition {
            return Some(label);
        }
        match self.search_at(root, query, limit) {
            Ok(rows) if rows_digest(&rows) == digest => None,
            _ => Some(label),
        }
    }

    /// 换根已经落盘之后刷新内存里的 main。加载失败不能当没应用：
    /// main 已经是草稿的树了，返回明确的「已应用、加载失败」。
    fn reload_applied(&mut self) -> Result<DraftApply, EngineError> {
        match self.reload_main() {
            Ok(()) => Ok(DraftApply::Applied),
            Err(err) => Err(EngineError::AppliedReload {
                message: err.to_string(),
            }),
        }
    }

    /// Install a host preset once. A fixed genesis clock makes separately
    /// initialized replicas produce the same initial block for a preset ID.
    /// Existing heads, including tombstones, preserve subsequent user choices.
    pub fn ensure_preset(
        &mut self,
        entity: EntityId,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        if self.volume.view(MAIN_ROOT)?.heads(&entity)?.is_empty() {
            let genesis = Hlc {
                physical_ms: 0,
                logical: 0,
                node_id: 0,
            };
            let block = entity::construct(&self.main.registry, entity, schema, args, genesis)?;
            self.main_target()
                .commit(self.volume(), None, CommitBatch::of_blocks(vec![block]))?;
        }
        Ok(())
    }

    /// Replace or retire a host preset whose exact head the host recognized.
    /// Like schema upgrades, use the parent clock so replicas converge. A
    /// replacement must pass the current constructor for the same schema.
    pub fn migrate_preset(
        &mut self,
        entity: EntityId,
        expected: BlockHash,
        schema: &VersionedName,
        replacement: Option<&CanonicalValue>,
    ) -> Result<(), EngineError> {
        let root = self.volume.root(MAIN_ROOT)?;
        let (parent, head) = entity::live_head(&self.volume.view(MAIN_ROOT)?, entity)?;
        if parent != expected
            || head.header.schema_id != schema.name
            || is_runtime_block(&schema.name)
        {
            return Err(EngineError::MigrationRequired {
                schema: schema.to_string(),
                reason: "preset head or schema changed".into(),
            });
        }
        let block = if let Some(args) = replacement {
            let payload = self
                .main
                .registry
                .construct_at(schema, args, head.header.hlc)?;
            entity::migration_block(&self.main.registry, parent, &head, schema, &payload)?
        } else {
            Block {
                header: BlockHeader {
                    parents: vec![parent],
                    author: None,
                    is_tombstone: true,
                    ..head.header
                },
                payload: Vec::new(),
            }
        };
        self.main_target()
            .commit(self.volume(), root, CommitBatch::of_blocks(vec![block]))?;
        Ok(())
    }

    /// 只写日志、不动根的一步：`get`/`query` 的读记录，或者失败的一步。
    /// 成功且改了根的步骤由提交自己追加（`Volume::commit_draft_step`），不走这里。
    #[allow(
        clippy::too_many_arguments,
        reason = "草稿步骤的完整记录就是这些字段，调用方都是同一层封装"
    )]
    fn record_step(
        &self,
        draft: &str,
        tool: &str,
        args: serde_json::Value,
        result: &Result<(), EngineError>,
        created: Vec<String>,
        reads: Vec<String>,
        writes: Vec<String>,
        queries: Vec<String>,
        deps: Vec<DraftDep>,
    ) -> Result<(), EngineError> {
        let root_after = if result.is_ok() {
            Some(self.volume.draft_root_hex(draft)?)
        } else {
            None
        };
        self.volume.push_draft_step(
            draft,
            DraftStep {
                tool: tool.to_owned(),
                args,
                ok: result.is_ok(),
                error: result.as_ref().err().map(|err| err.to_string()),
                created,
                reads,
                writes,
                queries,
                root_after,
                deps,
            },
            now_ms(),
        )?;
        Ok(())
    }

    /// 读一个实体在某个视图上的完整形状。调用方保证视图和注册表属于同一份快照；
    /// 单条 get 与批量 get 共用这份渲染，形状只有一份。
    pub(crate) fn entity_doc(
        &self,
        view: &View,
        registry: &Registry,
        root: &str,
        entity: EntityId,
        head_hashes: &[BlockHash],
    ) -> Result<serde_json::Value, EngineError> {
        let mut heads = Vec::with_capacity(head_hashes.len());
        for hash in head_hashes {
            if let Some(block) = view.block(hash)? {
                heads.push(block);
            }
        }
        let latest = heads
            .iter()
            .max_by_key(|block| block.header.hlc)
            .ok_or(EngineError::EntityNotFound(entity))?
            .clone();
        let mut history = Vec::new();
        let mut cursor = Some(latest.clone());
        while let Some(block) = cursor.take() {
            if history.len() >= 50 {
                break;
            }
            history.push(json!({
                "block": block.hash()?.to_string(),
                "at_ms": block.header.hlc.physical_ms,
                "deleted": block.header.is_tombstone,
            }));
            if let Some(parent) = block.header.parents.first() {
                cursor = view.block(parent)?;
            }
        }
        let schema = if root == MAIN_ROOT {
            self.schema_of(&latest)?
        } else {
            registry.sole_schema(&latest.header.schema_id)
        };
        let mut out = json!({
            "id": entity.to_string(),
            "schema_id": latest.header.schema_id.to_string(),
            "deleted": latest.header.is_tombstone,
            "heads": heads.len(),
            "history": history,
        });
        if latest.header.is_tombstone {
            return Ok(out);
        }
        let Some(schema) = schema else {
            out["error"] = json!("its plugin is not loaded");
            return Ok(out);
        };
        out["schema"] = json!(schema.to_string());
        let payload = CanonicalValue::decode(&latest.payload)?;
        let fields = registry.fields(&schema, &payload)?;
        out["fields"] = to_json(&CanonicalValue::Map(fields));
        let mut traits = serde_json::Map::new();
        for trait_id in registry.schema_traits(&schema) {
            match registry.extract(&schema, &trait_id, &payload) {
                Ok(Some(value)) => {
                    traits.insert(trait_id.to_string(), to_json(&value));
                }
                Ok(None) => {}
                Err(error) => {
                    traits.insert(trait_id.to_string(), json!({ "error": error.to_string() }));
                }
            }
        }
        out["traits"] = serde_json::Value::Object(traits);
        Ok(out)
    }

    /// 在同一份快照里按顺序读一批实体：成功项保持单条 `get` 的形状，
    /// 缺失、head 集合与预期不符或读不出时分别标成 `missing` / `changed` / `error`。
    ///
    /// `expected_heads` 是实体到预期 head 集合的比较基准；只有集合完全相同才返回正文，
    /// 不符时只给当前 head 列表，不泄漏新文本。结果超过 1 MiB 或实体数超过上限时整批拒绝。
    pub fn get_many_at(
        &self,
        root: &str,
        entities: &[EntityId],
        expected_heads: &BTreeMap<EntityId, BTreeSet<BlockHash>>,
    ) -> Result<serde_json::Value, EngineError> {
        if entities.is_empty() {
            return Err(EngineError::InvalidInput(
                "batch get needs at least one entity id".to_owned(),
            ));
        }
        if entities.len() > MAX_BATCH_ENTITIES {
            return Err(EngineError::TooLarge(format!(
                "batch get accepts at most {MAX_BATCH_ENTITIES} entities"
            )));
        }
        let draft_registry = self.registry_on(root)?;
        let registry = draft_registry.as_deref().unwrap_or_else(|| self.registry());
        let view = self.volume().view(root)?;
        let snapshot = view.root().hex();
        // `{"snapshot":` + snapshot + `,"results":[` + items + `]}`
        let mut total = 26usize
            .checked_add(json_encoded_len(&snapshot)?)
            .ok_or_else(batch_get_too_large)?;
        if total > crate::read::MAX_RESULT_BYTES {
            return Err(batch_get_too_large());
        }
        let mut results = Vec::with_capacity(entities.len());
        for &entity in entities {
            let id = entity.to_string();
            let heads = match view.heads(&entity) {
                Ok(heads) => heads,
                Err(_) => {
                    push_batch_result(
                        &mut results,
                        &mut total,
                        json!({
                            "id": id,
                            "status": "error",
                            "message": "entity could not be read",
                        }),
                    )?;
                    continue;
                }
            };
            if heads.is_empty() {
                push_batch_result(
                    &mut results,
                    &mut total,
                    json!({ "id": id, "status": "missing" }),
                )?;
                continue;
            }
            if let Some(expected) = expected_heads.get(&entity) {
                let actual: BTreeSet<BlockHash> = heads.iter().copied().collect();
                if &actual != expected {
                    let mut current: Vec<String> =
                        heads.iter().map(|hash| hash.to_string()).collect();
                    current.sort();
                    push_batch_result(
                        &mut results,
                        &mut total,
                        json!({
                            "id": id,
                            "status": "changed",
                            "heads": current,
                        }),
                    )?;
                    continue;
                }
            }
            match self.entity_doc(&view, registry, root, entity, &heads) {
                Ok(entity_value) => push_batch_result(
                    &mut results,
                    &mut total,
                    json!({
                        "id": id,
                        "status": "ok",
                        "entity": entity_value,
                    }),
                )?,
                Err(_) => push_batch_result(
                    &mut results,
                    &mut total,
                    json!({
                        "id": id,
                        "status": "error",
                        "message": "entity could not be read",
                    }),
                )?,
            }
        }
        Ok(json!({ "snapshot": snapshot, "results": results }))
    }

    fn replay_step(&mut self, root: &str, step: &DraftStep) -> Result<(), EngineError> {
        if !step.ok || step.tool == "get" || step.tool == "query" {
            return Ok(());
        }
        self.replay_action(root, step)
    }

    fn replay_action(&mut self, root: &str, step: &DraftStep) -> Result<(), EngineError> {
        let args = &step.args;
        match step.tool.as_str() {
            "construct" | "attach" | "call" | "delete" => {
                let op = oplog::decode_step(&step.tool, args)?;
                let registry = self.registry_at(root)?;
                self.commit_target(root, &registry)?.commit_op(
                    &self.volume,
                    &mut self.executor,
                    &registry,
                    &op,
                )
            }
            "remove_view" => {
                let id = VersionedName::parse(args["view"].as_str().unwrap_or(""))?;
                self.remove_view_on(root, &id)
            }
            "plugin" => {
                let source = unhex(args["source"].as_str().unwrap_or(""))?;
                self.install_plugin_on(root, &source).map(|_| ())
            }
            // 明文导入的块原样重放：内容、父块、时间戳都在日志里，重放不重新生成。
            "import" => {
                let mut blocks = Vec::new();
                for item in args["blocks"].as_array().into_iter().flatten() {
                    let bytes = unhex(item.as_str().unwrap_or(""))?;
                    let block = Block::from_canonical_bytes(&bytes)?;
                    if block.header.is_tombstone
                        && self.executor.protected().contains(&block.header.entity_id)
                    {
                        return Err(EngineError::Protected(block.header.entity_id));
                    }
                    blocks.push(block);
                }
                let registry = self.registry_at(root)?;
                self.commit_target(root, &registry)?.commit(
                    self.volume(),
                    None,
                    CommitBatch::of_blocks(blocks),
                )?;
                Ok(())
            }
            "batch" => {
                // 逐项提交到临时根，每一步都照实读根上的头；同一批共用一个提交目标。
                let ops = oplog::decode_batch(args)?;
                let registry = self.registry_at(root)?;
                let target = self.commit_target(root, &registry)?;
                for op in ops {
                    target.commit_op(&self.volume, &mut self.executor, &registry, &op?)?;
                }
                Ok(())
            }
            other => Err(EngineError::Draft(format!("cannot replay `{other}`"))),
        }
    }

    fn touched_by_main(&self, id: &str) -> Result<Vec<String>, EngineError> {
        let snapshot = self.volume.draft_snapshot(id)?;
        let snapshot_registry = self.registry_in(&snapshot)?;
        let main = self.volume.view(MAIN_ROOT)?;
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for step in self.volume.draft_steps(id)? {
            let queries = step.queries.clone();
            for text in step.reads.into_iter().chain(step.writes) {
                if !seen.insert(text.clone()) {
                    continue;
                }
                let entity: EntityId = text
                    .parse()
                    .map_err(|err: synap_core::CoreError| EngineError::Draft(err.to_string()))?;
                let then = self.volume.heads_in(&snapshot, &entity)?;
                let now = main.heads(&entity)?;
                if then != now {
                    out.push(text);
                }
            }
            for name in queries {
                // 读的是快照时的定义：投影的修订变了，命名空间就不同，main 上自然读不到同一个树根。
                let Some(namespace) = namespace_in(&snapshot_registry, &name) else {
                    continue;
                };
                let then = self.volume.projection_root_of(&snapshot, &namespace)?;
                let now_root = self.volume.projection_root_of(main.record(), &namespace)?;
                if then != now_root && seen.insert(format!("projection:{name}")) {
                    out.push(format!("projection:{name}"));
                }
            }
        }
        Ok(out)
    }

    /// `sources` 是 `plugins/` 收件箱。每个文件开一份草稿、装上、应用。
    /// 装不上就记 issue，main 的定义保持原样。已经生效且修订没变的源码跳过。
    fn accept_sources(&mut self, sources: &[&[u8]]) {
        // 收件箱按一个候选集解析：文件名顺序不是依赖顺序，先收集再安装。
        let mut candidates = Vec::new();
        for source in sources {
            match Plugin::load(source) {
                Ok(plugin) => {
                    self.startup_plugins.insert(plugin.id().to_owned());
                    candidates.push((plugin, *source));
                }
                Err(error) => self.note(
                    "plugin source".to_owned(),
                    format!("cannot be loaded: {error}"),
                ),
            }
        }
        if candidates.is_empty() {
            return;
        }
        let stored = match self.stored_defs(MAIN_ROOT) {
            Ok(stored) => stored,
            Err(error) => {
                self.note(
                    "plugin source".to_owned(),
                    format!("cannot read the installed definitions: {error}"),
                );
                return;
            }
        };
        let mut candidate_groups: Vec<Vec<DefinitionRecord>> = Vec::new();
        let mut by_owner: BTreeMap<String, (&[u8], Plugin)> = BTreeMap::new();
        for (plugin, source) in candidates {
            let id = plugin.id().to_owned();
            // 收件箱里的插件不能占用别的插件已声明的定义；冲突的只跳过这一份。
            if let Some((key, previous)) = plugin.records().iter().find_map(|record| {
                stored
                    .get(record.key())
                    .filter(|previous| previous.owner() != id)
                    .map(|previous| (record.key().clone(), previous.owner().to_owned()))
            }) {
                self.note(
                    format!("plugin {id}"),
                    format!("not applied: `{key}` is already declared by plugin `{previous}`"),
                );
                continue;
            }
            candidate_groups.push(plugin.records().to_vec());
            by_owner.insert(id, (source, plugin));
        }
        let resolution = crate::resolve::resolve(crate::resolve::overlay(
            stored.values().cloned(),
            candidate_groups,
        ));
        for rejection in resolution.rejected() {
            if by_owner.contains_key(&rejection.owner) {
                self.note(
                    format!("plugin {}", rejection.owner),
                    format!("not applied: {rejection}"),
                );
            }
        }
        for owner in resolution.order() {
            let Some((source, plugin)) = by_owner.get(owner) else {
                continue;
            };
            if already_current(&stored, plugin) {
                continue;
            }
            match self.plugin_via_draft(source, true) {
                Ok(report) => {
                    if report.get("warning").is_some() {
                        if let Some(id) = report
                            .pointer("/changeset/draft")
                            .and_then(|value| value.as_str())
                        {
                            let _ = self.discard_draft(id);
                        }
                        self.note(
                            format!("plugin {}", plugin.id()),
                            format!("not applied: {report}"),
                        );
                    } else if let Err(error) =
                        self.main_target()
                            .commit(self.volume(), None, CommitBatch::default())
                    {
                        self.note(
                            format!("plugin {}", plugin.id()),
                            format!("projections were not rebuilt: {error}"),
                        );
                    }
                }
                Err(error) => self.note(format!("plugin {}", plugin.id()), error.to_string()),
            }
        }
    }

    /// 每个插件版本的实体数：谁还是当前版本，谁只剩旧数据。
    pub fn version_facts(&self) -> Result<Vec<serde_json::Value>, EngineError> {
        self.version_facts_at(MAIN_ROOT)
    }

    /// [`version_facts`](Self::version_facts) 的按根版本：定义、实体与归属都按 `root` 解释。
    /// 草稿里新增的插件与实体在这里可见；main 推进后，已开出的草稿仍按它自己的根解释。
    pub fn version_facts_at(&self, root: &str) -> Result<Vec<serde_json::Value>, EngineError> {
        self.metadata_at(root)?.version_facts()
    }

    /// 元数据与点查先确认草稿存在：未知 id 直接报缺失，不返回空库样子的结果。
    pub(crate) fn check_draft_root(&self, root: &str) -> Result<(), EngineError> {
        if root == MAIN_ROOT {
            return Ok(());
        }
        let id = root
            .strip_prefix("draft/")
            .ok_or_else(|| EngineError::Draft(format!("unknown root `{root}`")))?;
        self.volume.draft_record(id).map(|_| ()).map_err(Into::into)
    }

    /// 引擎内部用的根校验：main、草稿，以及重放时的临时根。
    ///
    /// 临时根不属于调用方，只在 `apply_draft` 的核对里出现；外部 surfaced 的读接口
    /// 仍然走 [`check_draft_root`](Self::check_draft_root)，不接受临时根。
    pub(crate) fn check_known_root(&self, root: &str) -> Result<(), EngineError> {
        if root == MAIN_ROOT || root.starts_with(synap_store::REPLAY_ROOT_PREFIX) {
            return Ok(());
        }
        self.check_draft_root(root)
    }

    /// 把一份插件源码装进某个根：定义块、兼容性检查、迁移块都写在这个根上。
    pub fn install_plugin_on(
        &mut self,
        root: &str,
        source: &[u8],
    ) -> Result<serde_json::Value, EngineError> {
        self.install_plugin_step(root, source, None)
    }

    /// 随时撤下一条已安装的视图：只动这个根的 `defs`，不碰实体、投影和别的定义。
    ///
    /// 视图不参与实体解码，撤下后已有数据照常读写；重开库时它也不会被合成回来。
    /// 撤下后同一 `@major` 再装回来按新安装处理。
    pub fn remove_view_on(&mut self, root: &str, id: &VersionedName) -> Result<(), EngineError> {
        self.remove_view_step(root, id, None)
    }

    /// Remove a view only in the given draft and record the change for undo/replay.
    pub fn stage_remove_view(
        &mut self,
        draft: &str,
        id: &VersionedName,
    ) -> Result<(), EngineError> {
        let root = Volume::draft_root_name(draft);
        self.check_draft_root(&root)?;
        self.remove_view_step(&root, id, Some(draft))
    }

    fn remove_view_step(
        &mut self,
        root: &str,
        id: &VersionedName,
        draft: Option<&str>,
    ) -> Result<(), EngineError> {
        let key = DefKey::View(id.clone());
        let mut stored = self.stored_defs(root)?;
        let removed = stored.remove(&key).ok_or_else(|| {
            EngineError::Draft(format!("view `{id}` is not installed on root `{root}`"))
        })?;
        let (registry, resolution) = crate::resolve::registry_from_records(stored.into_values())?;
        for rejection in resolution.rejected() {
            self.note(
                format!("plugin {}", rejection.owner),
                format!("disabled: {rejection}"),
            );
        }
        let batch = CommitBatch {
            blocks: Vec::new(),
            defs: vec![(key.encode(), None)],
        };
        let target = self.commit_target(root, &registry)?;
        if let Some(draft) = draft {
            let deps = self.draft_definition_dep(draft)?;
            let step = DraftStepCommit {
                draft: draft.to_owned(),
                now_ms: now_ms(),
                step: DraftStep {
                    tool: "remove_view".into(),
                    args: json!({ "view": id.to_string(), "plugin": removed.owner() }),
                    ok: true,
                    error: None,
                    created: vec![],
                    reads: vec![],
                    writes: vec![],
                    queries: vec![],
                    root_after: None,
                    deps,
                },
            };
            target.commit_step(self.volume(), None, batch, step)?;
        } else {
            target.commit(self.volume(), None, batch)?;
        }
        if root == MAIN_ROOT {
            self.reload_main()?;
        }
        Ok(())
    }

    /// [`remove_view_on`](Self::remove_view_on) 的 main 版本。
    pub fn remove_view(&mut self, id: &VersionedName) -> Result<(), EngineError> {
        self.remove_view_on(MAIN_ROOT, id)
    }

    /// 收同步来的帧：帧里的定义块按与安装同一套规则校验（兼容、归属、候选注册表），
    /// 通过后把块和 `defs` 变更一次提交进 main。校验失败整批拒绝：`defs`、`heads`、
    /// `blockset` 都不动，main 上的旧定义继续用。
    pub fn ingest_sync_frames(
        &mut self,
        frames: &[(synap_core::SyncId, Vec<u8>)],
    ) -> Result<usize, EngineError> {
        let blocks = self.volume.decode_frames(frames)?;
        let stored = self.stored_defs(MAIN_ROOT)?;
        let mut candidate = stored.clone();
        let mut defs = Vec::new();
        for block in &blocks {
            if block.header.schema_id.as_str() != "sys/definition" {
                continue;
            }
            let record = DefinitionRecord::decode(&block.payload)?;
            if let Some(previous) = stored.get(record.key()) {
                if previous.owner() != record.owner() {
                    return Err(EngineError::Draft(format!(
                        "`{}` is already declared by plugin {}",
                        record.key(),
                        previous.owner()
                    )));
                }
                if previous.revision() == record.revision() {
                    continue;
                }
                previous
                    .ensure_compatible(&record)
                    .map_err(EngineError::Draft)?;
            }
            candidate.insert(record.key().clone(), record.clone());
            defs.push((record.key().encode(), Some(block.hash()?)));
        }
        if defs.is_empty() {
            let unknown = blocks.iter().any(|block| {
                let head = &block.header;
                !head.is_tombstone
                    && !head.schema_version.is_zero()
                    && !self.versions.contains_key(&head.schema_version)
                    && self.main.registry.sole_schema(&head.schema_id).is_some()
            });
            let mut target = self.main_target();
            target.driver.pending |= unknown;
            let report = target.commit(self.volume(), None, CommitBatch { blocks, defs })?;
            self.unsettled |= unknown && report.accepted != 0;
            return Ok(report.accepted + report.skipped);
        }
        // 候选注册表和迁移块先算出来：任何一步失败都不落盘，main 上不会留下半套定义。
        // 帧里的定义走与安装、收件箱同一套候选集校验；有插件不可满足时整批拒绝，
        // main 上的旧定义继续用（谁生效留给同步协调器决定）。
        let incoming: BTreeSet<String> = blocks
            .iter()
            .filter(|block| block.header.schema_id.as_str() == "sys/definition")
            .filter_map(|block| DefinitionRecord::decode(&block.payload).ok())
            .map(|record| record.owner().to_owned())
            .collect();
        let (registry, resolution) =
            crate::resolve::registry_from_records(candidate.into_values())?;
        if let Some(rejection) = resolution
            .rejected()
            .iter()
            .find(|rejection| incoming.contains(&rejection.owner))
        {
            return Err(EngineError::Draft(format!(
                "sync definitions refused: {rejection}"
            )));
        }
        let (_, migration) = self.migration_blocks(MAIN_ROOT, &registry)?;
        let target = self.commit_target(MAIN_ROOT, &registry)?;
        let mut batch = CommitBatch { blocks, defs };
        batch.blocks.extend(migration);
        let report = target.commit(self.volume(), None, batch)?;
        // 帧里的定义已经生效：重载 main 的注册表，后续读写用新定义。
        if let Err(err) = self.reload_main() {
            return Err(EngineError::AppliedReload {
                message: err.to_string(),
            });
        }
        Ok(report.accepted + report.skipped)
    }

    /// 某个根上生效的定义，按身份索引。
    fn stored_defs(&self, root: &str) -> Result<BTreeMap<DefKey, DefinitionRecord>, EngineError> {
        let view = self.volume.view(root)?;
        let mut stored = BTreeMap::new();
        for (key, hash) in view.defs()? {
            let block = view.block(&hash)?.ok_or(StoreError::MissingBlock)?;
            let record = DefinitionRecord::decode(&block.payload)?;
            if record.key().encode() == key {
                stored.insert(record.key().clone(), record);
            }
        }
        Ok(stored)
    }

    /// 装插件。`draft` 有值时，整次安装和日志里那一步在同一个事务里落盘。
    fn install_plugin_step(
        &mut self,
        root: &str,
        source: &[u8],
        draft: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        let plugin = Plugin::load(source)?;
        let view = self.volume.view(root)?;
        let mut stored: BTreeMap<DefKey, crate::revision::DefinitionRecord> = BTreeMap::new();
        for (key, hash) in view.defs()? {
            let block = view.block(&hash)?.ok_or(StoreError::MissingBlock)?;
            let record = crate::revision::DefinitionRecord::decode(&block.payload)?;
            if record.key().encode() == key {
                stored.insert(record.key().clone(), record);
            }
        }
        drop(view);
        if let Some(message) = incompatible(&stored, &plugin) {
            return Err(EngineError::Draft(message));
        }
        for record in plugin.records() {
            if let Some(previous) = stored.get(record.key()) {
                if previous.owner() != plugin.id() {
                    return Err(EngineError::Draft(format!(
                        "`{}` is already declared by plugin {}",
                        record.key(),
                        previous.owner()
                    )));
                }
            }
        }
        let mut batch = CommitBatch::default();
        for previous in stored
            .values()
            .filter(|record| record.owner() == plugin.id())
        {
            if !plugin
                .records()
                .iter()
                .any(|record| record.key() == previous.key())
            {
                batch.defs.push((previous.key().encode(), None));
            }
        }
        for record in plugin.records() {
            let current = stored
                .get(record.key())
                .map(crate::revision::DefinitionRecord::revision);
            if current != Some(record.revision()) {
                let block = revision::definition_block(record);
                let hash = block
                    .hash()
                    .map_err(|err| EngineError::Draft(format!("hash {}: {err}", record.key())))?;
                batch.defs.push((record.key().encode(), Some(hash)));
                batch.blocks.push(block);
            }
        }
        // 候选定义：这批变更生效后的样子。注册表、迁移都在它上面算，
        // 全部通过后才一次性提交；任何一步失败，根上不留半套定义。
        let mut candidate = stored.clone();
        for key in stored.keys() {
            if candidate
                .get(key)
                .is_some_and(|record| record.owner() == plugin.id())
                && !plugin.records().iter().any(|record| record.key() == key)
            {
                candidate.remove(key);
            }
        }
        for record in plugin.records() {
            candidate.insert(record.key().clone(), record.clone());
        }
        let (registry, resolution) =
            crate::resolve::registry_from_records(candidate.into_values())?;
        if !resolution.contains(plugin.id()) {
            let reason = resolution
                .rejection(plugin.id())
                .map(ToString::to_string)
                .unwrap_or_else(|| "the candidate definitions are not satisfiable".to_owned());
            return Err(EngineError::Draft(format!(
                "plugin `{}` cannot be installed: {reason}",
                plugin.id()
            )));
        }
        let (migration, blocks) = self.migration_blocks(root, &registry)?;
        batch.blocks.extend(blocks);
        let deps = match draft {
            Some(draft) => self.draft_definition_dep(draft)?,
            None => Vec::new(),
        };
        let step = draft.map(|draft| DraftStepCommit {
            draft: draft.to_owned(),
            step: DraftStep {
                tool: "plugin".into(),
                args: json!({ "source": hex_bytes(source), "plugin": plugin.id(), "migration": migration.clone() }),
                ok: true,
                error: None,
                created: Vec::new(),
                reads: Vec::new(),
                writes: Vec::new(),
                queries: Vec::new(),
                root_after: None,
                deps: deps.clone(),
            },
            now_ms: now_ms(),
        });
        if !batch.blocks.is_empty() || !batch.defs.is_empty() || step.is_some() {
            let target = self.commit_target(root, &registry)?;
            match step {
                Some(step) => {
                    target.commit_step(self.volume(), None, batch, step)?;
                }
                None => {
                    target.commit(self.volume(), None, batch)?;
                    if root == MAIN_ROOT {
                        self.reload_main()?;
                    }
                }
            }
        }
        Ok(migration)
    }

    /// 在草稿里装插件，并记一步日志。成功的一步和它的新根在同一个事务里落盘。
    pub fn stage_plugin(
        &mut self,
        draft: &str,
        source: &[u8],
    ) -> Result<serde_json::Value, EngineError> {
        let _ = self.volume.draft_steps(draft)?;
        let root = Volume::draft_root_name(draft);
        let result = self.install_plugin_step(&root, source, Some(draft));
        if result.is_err() {
            // 提交已整体回滚，根没动；失败的一步只记日志。
            self.record_step(
                draft,
                "plugin",
                json!({ "source": hex_bytes(source), "migration": serde_json::Value::Null }),
                &result
                    .as_ref()
                    .map(|_| ())
                    .map_err(|err| EngineError::Draft(err.to_string())),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )?;
        }
        result
    }

    /// 按依赖顺序把一组源码装进同一个草稿，导入与收件箱共用同一套候选集解析。
    ///
    /// 返回 `{ installed: [{index, plugin}], errors: [{index, message}] }`，
    /// 下标指向调用方给的 `sources`。缺依赖、成环和坏源码分别记在 `errors` 里，
    /// 能装的先装，不因一份坏文件挡住无关插件；调用方决定是否保留草稿。
    pub fn stage_plugins(
        &mut self,
        draft: &str,
        sources: &[&[u8]],
    ) -> Result<serde_json::Value, EngineError> {
        let root = Volume::draft_root_name(draft);
        self.check_draft_root(&root)?;
        let stored = self.stored_defs(&root)?;
        let mut candidate_groups: Vec<Vec<DefinitionRecord>> = Vec::new();
        let mut by_owner: BTreeMap<String, (usize, &[u8])> = BTreeMap::new();
        let mut errors = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            match Plugin::load(source) {
                Ok(plugin) => {
                    let id = plugin.id().to_owned();
                    if let Some((key, previous)) = plugin.records().iter().find_map(|record| {
                        stored
                            .get(record.key())
                            .filter(|previous| previous.owner() != id)
                            .map(|previous| (record.key().clone(), previous.owner().to_owned()))
                    }) {
                        errors.push(json!({
                            "index": index,
                            "message": format!("`{key}` is already declared by plugin `{previous}`"),
                        }));
                        continue;
                    }
                    candidate_groups.push(plugin.records().to_vec());
                    by_owner.insert(id, (index, *source));
                }
                Err(error) => errors.push(json!({
                    "index": index,
                    "message": format!("cannot be loaded: {error}"),
                })),
            }
        }
        let resolution = crate::resolve::resolve(crate::resolve::overlay(
            stored.values().cloned(),
            candidate_groups,
        ));
        let mut installed = Vec::new();
        for owner in resolution.order() {
            let Some((index, source)) = by_owner.get(owner) else {
                continue;
            };
            match self.stage_plugin(draft, source) {
                Ok(_) => installed.push(json!({"index": index, "plugin": owner})),
                Err(error) => errors.push(json!({"index": index, "message": error.to_string()})),
            }
        }
        for rejection in resolution.rejected() {
            if let Some((index, _)) = by_owner.get(&rejection.owner) {
                errors.push(json!({"index": index, "message": rejection.to_string()}));
            }
        }
        errors.sort_by_key(|error| error["index"].as_u64());
        Ok(json!({"installed": installed, "errors": errors}))
    }

    /// 不带 install：装进临时草稿，返回变更集，然后丢掉。带 install：装上并应用。
    pub fn plugin_via_draft(
        &mut self,
        source: &[u8],
        install: bool,
    ) -> Result<serde_json::Value, EngineError> {
        let id = self.open_draft()?;
        if let Err(err) = self.stage_plugin(&id, source) {
            let _ = self.discard_draft(&id);
            return Err(err);
        }
        let mut report = self.changeset(&id, 20)?;
        if !install {
            self.discard_draft(&id)?;
            // The draft is gone: reporting its id would hand the caller a
            // handle that no longer exists.
            if let Some(map) = report.as_object_mut() {
                map.insert("draft".to_owned(), serde_json::Value::Null);
            }
            return Ok(report);
        }
        match self.apply_draft(&id, true)? {
            DraftApply::Applied => Ok(report),
            DraftApply::Warning { entities } => Ok(json!({
                "warning": entities,
                "changeset": report,
            })),
        }
    }

    /// 变更集：日志加上 base 与草稿根的实体差异。
    pub fn changeset(&self, id: &str, limit: usize) -> Result<serde_json::Value, EngineError> {
        let steps = self.volume.draft_steps(id)?;
        let base = self.volume.draft_snapshot(id)?;
        let current = self.volume.draft_record(id)?;
        let deltas = self.volume.head_delta(&base, &current)?;
        let mut created = 0u64;
        let mut changed = 0u64;
        let mut deleted = 0u64;
        let mut sample = Vec::new();
        let base_root = MAIN_ROOT;
        let current_root = Volume::draft_root_name(id);
        for (key, _before, _after) in deltas {
            // Definition records live in the same head tree, keyed by a derived
            // id that no `get` resolves. Only real entities belong in these
            // counters, so a definition-only draft reports zero entities.
            let Ok(bytes) = <[u8; 16]>::try_from(key.as_slice()) else {
                continue;
            };
            let Ok(entity) = synap_core::EntityId::try_from_bytes(bytes) else {
                continue;
            };
            let before = self.payload_json(base_root, &base, &entity)?;
            let after = self.payload_json(&current_root, &current, &entity)?;
            if before.is_null() && after.is_null() {
                continue;
            }
            let kind = match (before.is_null(), after.is_null()) {
                (true, false) => {
                    created += 1;
                    "created"
                }
                (false, true) => {
                    deleted += 1;
                    "deleted"
                }
                _ => {
                    changed += 1;
                    "changed"
                }
            };
            if sample.len() >= limit {
                continue;
            }
            sample.push(json!({
                "id": entity.to_string(),
                "kind": kind,
                "before": before,
                "after": after,
            }));
        }
        let main_moved = !self.volume.draft_base_is_main(id)?;
        let step_json: Vec<_> = steps
            .iter()
            .map(|step| {
                let mut item = json!({ "tool": step.tool, "ok": step.ok });
                if step.ok
                    && step.tool == "batch"
                    && step.args["ops"]
                        .as_array()
                        .is_some_and(|ops| ops.iter().any(|op| op["tool"] == "delete"))
                {
                    item["contains_delete"] = json!(true);
                }
                if let Some(plugin) = step.args.get("plugin").and_then(|value| value.as_str()) {
                    item["plugin"] = json!(plugin);
                    item["reload_on_open"] = json!(self.startup_plugins.contains(plugin));
                }
                if let Some(error) = &step.error {
                    item["error"] = json!(error);
                }
                if let Some(migration) = step.args.get("migration") {
                    if !migration.is_null() {
                        item["migration"] = migration.clone();
                    }
                }
                item
            })
            .collect();
        let definitions = self.definition_changes(&base, &current)?;
        let projections = self.projection_changes(&base, &current, limit)?;
        let migration = migration_summary(&steps);
        Ok(json!({
            "draft": id,
            "main_moved": main_moved,
            "root": current.hash().hex(),
            "steps": step_json,
            "definitions": definitions,
            "migration": migration,
            "entities": {
                "created": created,
                "changed": changed,
                "deleted": deleted,
                "sample": sample,
            },
            "projections": projections,
        }))
    }

    fn definition_changes(
        &self,
        before: &synap_store::RootRecord,
        after: &synap_store::RootRecord,
    ) -> Result<Vec<serde_json::Value>, EngineError> {
        let changes = self.volume.sealed_changes(before.defs, after.defs)?;
        let view = self.volume.view(MAIN_ROOT)?;
        let mut schemas: Vec<SchemaBump> = Vec::new();
        let mut other = Vec::new();
        for change in changes {
            let key = String::from_utf8(change.key.clone())
                .map_err(|_| EngineError::Draft("definition key is not utf-8".into()))?;
            if let Some((name, major)) = schema_key(&key) {
                schemas.push(SchemaBump {
                    name,
                    major,
                    key,
                    before: change.before,
                    after: change.after,
                });
                continue;
            }
            other.push(def_entry(&key, change.before, change.after)?);
        }
        let _ = view;
        let mut out = other;
        let names: Vec<String> = schemas.iter().map(|item| item.name.clone()).collect();
        let mut seen = BTreeSet::new();
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            let group: Vec<&SchemaBump> = schemas.iter().filter(|item| item.name == name).collect();
            let removed: Vec<&SchemaBump> = group
                .iter()
                .copied()
                .filter(|item| item.before.is_some() && item.after.is_none())
                .collect();
            let added: Vec<&SchemaBump> = group
                .iter()
                .copied()
                .filter(|item| item.before.is_none() && item.after.is_some())
                .collect();
            if removed.len() == 1 && added.len() == 1 && removed[0].major != added[0].major {
                out.push(json!({
                    "key": format!("schema {name}"),
                    "from": format!("@{}", removed[0].major),
                    "to": format!("@{}", added[0].major),
                    "kind": "major",
                }));
                continue;
            }
            for item in group {
                out.push(def_entry(
                    &item.key,
                    item.before.clone(),
                    item.after.clone(),
                )?);
            }
        }
        Ok(out)
    }

    fn projection_changes(
        &self,
        before: &synap_store::RootRecord,
        after: &synap_store::RootRecord,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, EngineError> {
        let deltas = self.volume.projection_delta(before, after, limit)?;
        let mut out = Vec::with_capacity(deltas.len());
        for delta in deltas {
            if delta.name.starts_with(projection::INTERNAL) {
                continue;
            }
            let first: Vec<serde_json::Value> = delta
                .first
                .iter()
                .map(|bytes| match CanonicalValue::decode(bytes) {
                    Ok(value) => crate::text::to_json(&value),
                    Err(_) => json!(hex_bytes(bytes)),
                })
                .collect();
            out.push(json!({
                "name": delta.name,
                "added": delta.added,
                "removed": delta.removed,
                "first": first,
            }));
        }
        Ok(out)
    }

    fn payload_json(
        &self,
        root: &str,
        record: &synap_store::RootRecord,
        entity: &EntityId,
    ) -> Result<serde_json::Value, EngineError> {
        let heads = self.volume.heads_in(record, entity)?;
        let Some(hash) = heads.first() else {
            return Ok(serde_json::Value::Null);
        };
        let view = self.volume.view(root)?;
        let Some(block) = view.block(hash)? else {
            return Ok(serde_json::Value::Null);
        };
        if block.header.is_tombstone || is_runtime_block(&block.header.schema_id) {
            return Ok(serde_json::Value::Null);
        }
        let Ok(value) = CanonicalValue::decode(&block.payload) else {
            return Ok(serde_json::Value::Null);
        };
        Ok(crate::text::to_json(&value))
    }

    /// 新定义读不了这条记录时，返回原因。字段和 extract 都要过。
    fn unreadable(
        registry: &Registry,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Option<String> {
        if let Err(error) = registry.fields(schema, payload) {
            return Some(error.to_string());
        }
        for trait_id in registry.schema_traits(schema) {
            if let Err(error) = registry.extract(schema, &trait_id, payload) {
                return Some(error.to_string());
            }
        }
        None
    }

    /// 迁移块：按 `registry` 把根上旧的实体记录升到当前修订。只算不提交。
    fn migration_blocks(
        &self,
        root: &str,
        registry: &Registry,
    ) -> Result<(serde_json::Value, Vec<Block>), EngineError> {
        let view = self.volume.view(root)?;
        let mut blocks = Vec::new();
        let mut failed = Vec::new();
        let mut migrated = 0u64;
        for entity in view.entities()? {
            let heads = view.heads(&entity)?;
            if heads.len() != 1 {
                continue;
            }
            let Some(head) = view.block(&heads[0])? else {
                continue;
            };
            if head.header.is_tombstone
                || head.header.schema_version.is_zero()
                || head.header.schema_id.as_str() == "sys/plugin"
                || head.header.schema_id.as_str() == "sys/definition"
            {
                continue;
            }
            let Some(schema) = registry.sole_schema(&head.header.schema_id) else {
                continue;
            };
            let old = match CanonicalValue::decode(&head.payload) {
                Ok(old) => old,
                Err(error) => {
                    failed.push(json!({
                        "entity": entity.to_string(),
                        "error": error.to_string(),
                    }));
                    continue;
                }
            };
            // 与写路径同一道版本闸门：安装时的迁移和写前的补迁移得到同一个块。
            match entity::migrated_payload(registry, &schema, head.header.schema_version, &old) {
                Ok(None) => {
                    if let Some(error) = Self::unreadable(registry, &schema, &old) {
                        failed.push(json!({
                            "entity": entity.to_string(),
                            "error": error,
                            "record": crate::text::to_json(&old),
                        }));
                    }
                }
                Ok(Some(payload)) => {
                    blocks.push(entity::migration_block(
                        registry, heads[0], &head, &schema, &payload,
                    )?);
                    migrated += 1;
                }
                Err(error) => failed.push(json!({
                    "entity": entity.to_string(),
                    "error": error.to_string(),
                    "record": crate::text::to_json(&old),
                })),
            }
        }
        drop(view);
        Ok((json!({ "migrated": migrated, "failed": failed }), blocks))
    }

    pub(crate) fn registry_at(&self, root: &str) -> Result<Rc<Registry>, EngineError> {
        self.registry_in(self.volume.view(root)?.record())
    }

    /// 按一份根记录上的定义建注册表。块表是全局的，视图只用来取定义块。
    /// 和 main 或最近用过的那套是同一棵树时直接共用，否则解析一遍并留作最近一套。
    pub(crate) fn registry_in(
        &self,
        record: &synap_store::RootRecord,
    ) -> Result<Rc<Registry>, EngineError> {
        if self.main.is(record.defs) {
            return Ok(Rc::clone(&self.main.registry));
        }
        if let Some(trial) = &*self.trial.borrow() {
            if trial.is(record.defs) {
                return Ok(Rc::clone(&trial.registry));
            }
        }
        let view = self.volume.view(MAIN_ROOT)?;
        let mut records = Vec::new();
        for (key, hash) in self.volume.defs_in(record)? {
            let block = view.block(&hash)?.ok_or(StoreError::MissingBlock)?;
            let record = crate::revision::DefinitionRecord::decode(&block.payload)?;
            if record.key().encode() != key {
                continue;
            }
            records.push(record);
        }
        drop(view);
        let (registry, resolution) = crate::resolve::registry_from_records(records)?;
        for rejection in resolution.rejected() {
            self.note(
                format!("plugin {}", rejection.owner),
                format!("disabled: {rejection}"),
            );
        }
        let loaded = Loaded::new(record.defs, registry, self.worker_count())?;
        let registry = Rc::clone(&loaded.registry);
        self.trial.replace(Some(loaded));
        Ok(registry)
    }

    /// main 上的提交目标：用引擎当前的注册表和池。
    pub(crate) fn main_target(&self) -> CommitTarget<'static> {
        CommitTarget {
            root: MAIN_ROOT,
            driver: EngineDriver::new(self),
        }
    }

    /// 用 `registry`（这个根的当前定义，或插件变更后的候选定义）建提交目标。
    /// 驱动只跟着这次提交走，不登记到卷上：另一个根同时提交也不会拿错定义。
    pub(crate) fn commit_target<'a>(
        &self,
        root: &'a str,
        registry: &'a Registry,
    ) -> Result<CommitTarget<'a>, EngineError> {
        let mut driver = self.driver_for_registry(registry)?;
        // 直接装定义或同步带定义的批次不经过草稿，必须随这笔写入一起补算。
        driver.rebuild = root == MAIN_ROOT && self.unsettled;
        Ok(CommitTarget { root, driver })
    }

    /// 重算这个根上的全部投影行：块、定义和历史都不动，只按当前定义把索引整棵重建。
    ///
    /// 旧版本可能用错定义写过草稿索引（例如草稿导入用了 main 的驱动，少了新插件的行）。
    /// 这些索引用这里恢复；正常提交不需要重建。
    pub fn rebuild_projections(&self, root: &str) -> Result<(), EngineError> {
        let draft_registry = if root == MAIN_ROOT {
            None
        } else {
            Some(self.registry_at(root)?)
        };
        let target = match &draft_registry {
            Some(registry) => self.commit_target(root, registry)?,
            None => self.main_target(),
        };
        self.volume
            .rebuild_projections(root, None, target.driver())?;
        Ok(())
    }

    /// 用 `registry` 的定义建一个投影驱动，不登记到卷上。已经加载的定义用它现成的 worker，
    /// 还没落盘的候选定义单独建一组。
    fn driver_for_registry(&self, registry: &Registry) -> Result<EngineDriver, EngineError> {
        let trial = self.trial.borrow();
        let loaded = [Some(&self.main), trial.as_ref()]
            .into_iter()
            .flatten()
            .find(|loaded| loaded.owns(registry));
        let defs = registry.definitions_arc();
        let pool = match loaded {
            Some(loaded) => Arc::clone(&loaded.pool),
            None => Arc::new(Pool::new(Arc::clone(&defs), self.worker_count())?),
        };
        Ok(EngineDriver {
            pool,
            versions: current_versions(&defs),
            defs,
            by_name: true,
            pending: false,
            rebuild: false,
            notes: Arc::clone(&self.issues),
        })
    }

    /// main 换根之后刷新内存里的定义。定义树没变时，注册表、解释器和 worker 都照用。
    fn reload_main(&mut self) -> Result<(), EngineError> {
        let record = self.volume.view(MAIN_ROOT)?.record().clone();
        let unchanged = self.main.is(record.defs);
        if unchanged && !self.unsettled {
            return Ok(());
        }
        if !unchanged {
            let registry = self.registry_in(&record)?;
            self.plugins = registry
                .definitions()
                .plugins()
                .iter()
                .map(|plugin| {
                    let fingerprint = revision::fingerprint(plugin.records());
                    (plugin.id().to_owned(), fingerprint)
                })
                .collect();
            self.versions = current_versions(registry.definitions());
            // `registry_in` 刚把它放在最近一套里：转正，不另建。
            if let Some(loaded) = self.trial.take() {
                self.main = loaded;
            }
        }
        self.remember_head_versions()?;
        self.unsettled = false;
        self.volume
            .set_driver(Some(Arc::new(EngineDriver::new(self))))?;
        Ok(())
    }

    /// 旧修订上的块仍要能找到现在的 Schema。当前定义的修订已经在 `versions` 里；
    /// 头上见过、但定义树里已经换掉的修订，在这个 Schema 只有一个大版本时记到同一个插件。
    fn remember_head_versions(&mut self) -> Result<(), EngineError> {
        let view = self.volume.view(MAIN_ROOT)?;
        for entity in view.entities()? {
            for hash in view.heads(&entity)? {
                let Some(block) = view.block(&hash)? else {
                    continue;
                };
                if is_runtime_block(&block.header.schema_id)
                    || block.header.schema_version.is_zero()
                {
                    continue;
                }
                remember_revision(
                    &mut self.versions,
                    self.main.registry.definitions(),
                    &block.header.schema_id,
                    block.header.schema_version,
                );
            }
        }
        Ok(())
    }

    fn schema_for_block(
        &self,
        schema_id: &SchemaId,
        version: BlockHash,
    ) -> Result<Option<VersionedName>, EngineError> {
        schema_for_block(
            &self.versions,
            self.main.registry.definitions(),
            schema_id,
            version,
        )
    }
}

/// 当前定义里每个 Schema 修订归哪个插件。
fn current_versions(defs: &Definitions) -> BTreeMap<BlockHash, String> {
    let mut versions = BTreeMap::new();
    for plugin in defs.plugins() {
        for record in plugin.records() {
            if record.schema_name().is_some() {
                versions.insert(
                    BlockHash::from_bytes(record.revision()),
                    plugin.id().to_owned(),
                );
            }
        }
    }
    versions
}

/// 只对外暴露已注册的索引。中间流和计数树在任何根上都不能通过名字读取。
fn namespace_in(registry: &Registry, name: &str) -> Option<ProjNamespace> {
    system_namespace(name).or_else(|| {
        registry
            .definitions()
            .public_projection(name)
            .map(|stage| stage.namespace.clone())
    })
}

/// `sys/plugin` 与 `sys/definition` 是运行时自己的块，不是业务实体。
pub(crate) fn is_runtime_block(schema: &SchemaId) -> bool {
    matches!(schema.as_str(), "sys/plugin" | "sys/definition")
}

/// 这份源码声明的定义，和已装的该插件的定义是同一批修订。
/// 装一个插件只动它自己的定义，所以一轮收件箱里 `stored` 读一次就够。
fn already_current(stored: &BTreeMap<DefKey, DefinitionRecord>, plugin: &Plugin) -> bool {
    let installed = stored
        .values()
        .filter(|record| record.owner() == plugin.id())
        .map(|record| (record.key(), record.revision()));
    let declared = plugin
        .records()
        .iter()
        .map(|record| (record.key(), record.revision()));
    installed.collect::<BTreeMap<_, _>>() == declared.collect()
}

/// 只取命名空间是否存在这一位，不存行。随数据帧一起写入，随候选根重建摘掉。
/// 这样重开和撤销都能区分「尚未补算」和「已按名字补算但仍没有定义块」。
fn pending_revisions() -> ProjNamespace {
    ProjNamespace {
        proj_id: format!("{}pending_revisions", projection::INTERNAL),
        def_hash: *blake3::hash(b"synap:pending_revisions@1").as_bytes(),
    }
}

/// 旧修订没有定义块时，只有唯一大版本能确定其归属。
pub(crate) fn remember_revision(
    versions: &mut BTreeMap<BlockHash, String>,
    defs: &Definitions,
    id: &SchemaId,
    version: BlockHash,
) {
    if version.is_zero() || versions.contains_key(&version) {
        return;
    }
    if let Some(schema) = defs.sole_schema(id) {
        if let Some(owner) = defs.schema_plugin_id(&schema) {
            versions.insert(version, owner.to_owned());
        }
    }
}

/// 同号定义的结构被改坏时，拒绝这份源码，库里的旧定义继续用。
fn incompatible(stored: &BTreeMap<DefKey, DefinitionRecord>, candidate: &Plugin) -> Option<String> {
    for record in candidate.records() {
        let Some(previous) = stored.get(record.key()) else {
            continue;
        };
        if previous.revision() == record.revision() {
            continue;
        }
        if let Err(message) = previous.ensure_compatible(record) {
            return Some(message);
        }
    }
    None
}

/// 投影驱动：把 `World` 里变化的实体算成各命名空间的行变更。
///
/// 实体头来自同一提交的 `changed` / `all`。需要全量输入时优先复用上游树；
/// 缺失的实体源才读 `all`。空结果也要落一个空命名空间，免得下一轮一直重算。
pub(crate) struct EngineDriver {
    pool: Arc<Pool>,
    defs: Arc<Definitions>,
    versions: BTreeMap<BlockHash, String>,
    /// `versions` 不认识的修订按名字归属：这个 Schema 只有一个大版本时用它。
    /// main 的驱动不猜：只来了数据、定义还没到的修订先不进投影，见 [`Engine::unsettled`]。
    by_name: bool,
    pending: bool,
    rebuild: bool,
    notes: Arc<Mutex<Vec<Issue>>>,
}

impl EngineDriver {
    pub(crate) fn new(engine: &Engine) -> Self {
        Self {
            pool: Arc::clone(&engine.main.pool),
            defs: engine.main.registry.definitions_arc(),
            versions: engine.versions.clone(),
            by_name: false,
            pending: engine.unsettled,
            rebuild: false,
            notes: Arc::clone(&engine.issues),
        }
    }
}

/// 一条实体在某条投影里的全部行，按索引键有序。
type EntityRows = BTreeMap<IndexKey, Vec<u8>>;
/// 读不出输入和输入正常、结果为空必须区分，前者需要从旧索引恢复贡献。
type SideRows = Result<EntityRows, String>;
type JobOut = (SideRows, SideRows);

impl ProjectionDriver for EngineDriver {
    fn requires_rebuild(&self) -> bool {
        self.rebuild
    }

    fn namespaces(&self) -> BTreeSet<ProjNamespace> {
        let mut set: BTreeSet<_> = self
            .defs
            .projections
            .iter()
            .flat_map(Stage::namespaces)
            .cloned()
            .collect();
        set.extend([sys_timeline_namespace(), sys_backlinks_namespace()]);
        // 直连驱动可能早于这一轮同步注册。只有重建能清除旧根上的标记。
        set.insert(pending_revisions());
        set
    }

    fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
        let mut writes = Vec::new();
        if self.pending && !world.has(&pending_revisions()) {
            writes.push(NamespaceWrite {
                namespace: pending_revisions(),
                ops: Vec::new(),
            });
        }
        // 全量实体只在有命名空间要整棵建时读，而且只读一次。
        let mut all = None;

        // Built-in projections share the same snapshot and incremental update path.
        type RowGenerator = fn(EntityId, &[Block]) -> BTreeMap<IndexKey, Vec<u8>>;
        let projections: [(_, RowGenerator); 2] = [
            (sys_timeline_namespace(), |id, blocks| {
                sys_timeline_row(id, blocks).into_iter().collect()
            }),
            (sys_backlinks_namespace(), sys_backlinks_rows),
        ];
        for (sys_ns, rows) in projections {
            let mut ops = Vec::new();
            if !world.has(&sys_ns) {
                let all: &Vec<_> = match &mut all {
                    Some(all) => all,
                    slot => slot.insert(world.all()?),
                };
                for state in all {
                    for (key, value) in rows(state.entity, &state.blocks) {
                        ops.push(ProjChange::Put { key, value });
                    }
                }
            } else {
                for unit in world.changed() {
                    let before = rows(unit.entity, &unit.before);
                    let after = rows(unit.entity, &unit.after);
                    diff_many(before, after, &mut ops);
                }
            }
            if !world.has(&sys_ns) || !ops.is_empty() {
                writes.push(NamespaceWrite {
                    namespace: sys_ns,
                    ops,
                });
            }
        }

        projection::plan(
            &self.defs.projections,
            world,
            &self.pool,
            &self.notes,
            &mut writes,
            |stage, build| {
                if build {
                    let states = match &mut all {
                        Some(states) => states,
                        slot => slot.insert(world.all()?),
                    };
                    self.build_source(stage, states)
                } else {
                    self.source_delta(stage, world)
                }
            },
        )?;
        Ok(writes)
    }
}

impl EngineDriver {
    /// 头块解成投影输入。墓碑和不带 Schema 修订的运行时块按缺席算；其余实体读不出
    /// Schema 或 payload 就是 [`HeadState::Unknown`]——不能当成“旧行是空集”。
    fn head_state(&self, entity: EntityId, blocks: &[Block]) -> HeadState {
        let Some(block) = blocks.iter().max_by_key(|block| block.header.hlc) else {
            return HeadState::Absent;
        };
        // 墓碑删掉了实体；`sys/plugin`/`sys/definition` 这类运行时块没有 Schema 修订。
        // 其余块（包括 `synap.workspace/*`、`synap.settings/*`）都是可投影的数据。
        if block.header.is_tombstone
            || is_runtime_block(&block.header.schema_id)
            || block.header.schema_version.is_zero()
        {
            return HeadState::Absent;
        }
        match self.state_for(entity, blocks) {
            Ok(Some((schema, payload))) => HeadState::Known(schema, payload),
            Ok(None) => HeadState::Unknown(format!(
                "schema `{}` revision is unknown",
                block.header.schema_id
            )),
            Err(error) => HeadState::Unknown(error.to_string()),
        }
    }

    /// 一组头块解成当前状态。分叉时取 Hlc 最新的一个并记下来；删掉的返回 `None`。
    fn state_for(
        &self,
        entity: EntityId,
        blocks: &[Block],
    ) -> Result<Option<(VersionedName, CanonicalValue)>, EngineError> {
        let block = match blocks {
            [] => return Ok(None),
            [block] => block,
            _ => {
                // merge 还没落地：先显示 Hlc 最新的一个，并记下分叉。
                note(
                    &self.notes,
                    format!("entity {entity}"),
                    format!(
                        "has {} heads; showing the latest until merge lands",
                        blocks.len()
                    ),
                );
                blocks
                    .iter()
                    .max_by_key(|block| block.header.hlc)
                    .expect("not empty")
            }
        };
        if block.header.is_tombstone {
            return Ok(None);
        }
        let id = &block.header.schema_id;
        let mut schema =
            schema_for_block(&self.versions, &self.defs, id, block.header.schema_version)?;
        if schema.is_none() && self.by_name {
            schema = self.defs.sole_schema(id);
        }
        let Some(schema) = schema else {
            return Ok(None);
        };
        Ok(Some((schema, CanonicalValue::decode(&block.payload)?)))
    }

    fn build_source(
        &self,
        stage: &Stage,
        states: &[synap_store::EntityState],
    ) -> Result<Delta, StoreError> {
        let slot = stage.slot;
        let mut jobs = Vec::with_capacity(states.len());
        for state in states {
            let entity = state.entity;
            let head = self.head_state(entity, &state.blocks);
            if matches!(head, HeadState::Absent) {
                continue;
            }
            jobs.push(move |registry: &Registry| (entity, head.rows(registry, slot, entity)));
        }
        let mut output = Delta::default();
        for result in self.pool.run_many(jobs) {
            let (entity, rows) = result.map_err(|error| StoreError::Worker(error.to_string()))?;
            match rows {
                Ok(rows) => output.added.extend(rows),
                Err(message) if stage.is_aggregate() => {
                    return Err(StoreError::Worker(format!(
                        "{}: cannot aggregate entity {entity}: {message}",
                        stage.meta.name
                    )));
                }
                Err(message) => note(
                    &self.notes,
                    format!("entity {entity}"),
                    format!("left out of projection `{}`: {message}", stage.meta.name),
                ),
            }
        }
        Ok(output)
    }

    fn source_delta(&self, stage: &Stage, world: &World<'_>) -> Result<Delta, StoreError> {
        let slot = stage.slot;
        let mut jobs = Vec::with_capacity(world.changed().len());
        for unit in world.changed() {
            let entity = unit.entity;
            let before = self.head_state(entity, &unit.before);
            let after = self.head_state(entity, &unit.after);
            if matches!((&before, &after), (HeadState::Absent, HeadState::Absent)) {
                continue;
            }
            jobs.push(move |registry: &Registry| -> (EntityId, JobOut) {
                (
                    entity,
                    (
                        before.rows(registry, slot, entity),
                        after.rows(registry, slot, entity),
                    ),
                )
            });
        }
        let mut output = Delta::default();
        let mut indexed: Option<BTreeMap<EntityId, EntityRows>> = None;
        for result in self.pool.run_many(jobs) {
            let (entity, sides) = result.map_err(|error| StoreError::Worker(error.to_string()))?;
            match sides {
                (Ok(before), Ok(after)) => output.extend(before, after),
                // 聚合行已没有来源实体的标识，不能把算不出的增减量当作零。
                (Err(message), _) | (_, Err(message)) if stage.is_aggregate() => {
                    return Err(StoreError::Worker(format!(
                        "{}: cannot aggregate entity {entity}: {message}",
                        stage.meta.name
                    )));
                }
                (before, after) => {
                    let mut why = Vec::new();
                    let mut side = |result: SideRows, label: &str| match result {
                        Ok(rows) => Some(rows),
                        Err(message) => {
                            why.push(format!("{label} value: {message}"));
                            None
                        }
                    };
                    let old = side(before, "old");
                    let fresh = side(after, "new").unwrap_or_default();
                    // 旧覆盖值也是下游撤销的输入。只有旧输入无法解释时才读物化树。
                    let old = if let Some(old) = old {
                        old
                    } else if stage.can_recover_by_entity() {
                        let grouped = match &mut indexed {
                            Some(existing) => existing,
                            slot => {
                                let mut grouped: BTreeMap<EntityId, EntityRows> = BTreeMap::new();
                                for row in world.rows(&stage.namespace)? {
                                    grouped
                                        .entry(row.key.entity)
                                        .or_default()
                                        .insert(row.key, row.value);
                                }
                                slot.insert(grouped)
                            }
                        };
                        grouped.remove(&entity).unwrap_or_default()
                    } else {
                        // 纯函数失败的输入在上一次提交中也没有贡献。
                        EntityRows::new()
                    };
                    let dropped = match old.len() {
                        0 => String::new(),
                        n => format!(" (dropped {n} index rows)"),
                    };
                    output.extend(old, fresh);
                    note(
                        &self.notes,
                        format!("entity {entity}"),
                        format!(
                            "left out of projection `{}`: {}{dropped}",
                            stage.meta.name,
                            why.join("; ")
                        ),
                    );
                }
            }
        }
        Ok(output)
    }
}

fn diff_many(
    mut before: BTreeMap<IndexKey, Vec<u8>>,
    after: BTreeMap<IndexKey, Vec<u8>>,
    ops: &mut Vec<ProjChange>,
) {
    for (key, value) in after {
        if before.remove(&key).as_ref() != Some(&value) {
            ops.push(ProjChange::Put { key, value });
        }
    }
    ops.extend(before.into_keys().map(|key| ProjChange::Delete { key }));
}

fn is_user_entity_block(block: &Block) -> bool {
    let schema = block.header.schema_id.as_str();
    !block.header.is_tombstone
        && !is_runtime_block(&block.header.schema_id)
        && !schema.starts_with("synap.terminal/")
        && !schema.starts_with("synap.settings/")
        && !schema.starts_with("synap.workspace/page")
}

pub(crate) struct IndexedEntity {
    pub fields: BTreeMap<String, CanonicalValue>,
    pub cover: BTreeMap<String, CanonicalValue>,
}

impl IndexedEntity {
    pub fn read(entity: EntityId, blocks: &[Block]) -> Option<Self> {
        let block = blocks.iter().max_by_key(|b| b.header.hlc)?;
        if !is_user_entity_block(block) {
            return None;
        }
        let parts = match CanonicalValue::decode(&block.payload).ok()? {
            CanonicalValue::Map(parts) => parts,
            scalar => BTreeMap::from([(String::new(), scalar)]),
        };
        let mut fields = BTreeMap::new();
        // Runtime partitions have disjoint field names, validated at schema registration.
        for (key, value) in parts {
            match value {
                CanonicalValue::Map(mut inner)
                    if key == crate::SELF_PARTITION
                        || inner.contains_key(revision::PARTITION_REV) =>
                {
                    inner.remove(revision::PARTITION_REV);
                    fields.extend(inner);
                }
                value => {
                    fields.insert(key, value);
                }
            }
        }
        let mut cover = BTreeMap::from([
            ("id".into(), CanonicalValue::Ref(entity)),
            (
                "schema".into(),
                CanonicalValue::String(block.header.schema_id.to_string()),
            ),
            (
                "at_ms".into(),
                CanonicalValue::Int(block.header.hlc.physical_ms as i64),
            ),
        ]);
        if let Some(title @ CanonicalValue::String(_)) = fields.get("title") {
            cover.insert("title".into(), title.clone());
        }
        Some(Self { fields, cover })
    }
}

pub(crate) fn entity_references(
    entity: EntityId,
    doc: &IndexedEntity,
) -> BTreeSet<(EntityId, String)> {
    fn refs(value: &CanonicalValue, field: &str, hits: &mut BTreeSet<(EntityId, String)>) {
        match value {
            CanonicalValue::Ref(target) => {
                hits.insert((*target, field.to_owned()));
            }
            CanonicalValue::List(items) => {
                for item in items {
                    refs(item, field, hits);
                }
            }
            CanonicalValue::Map(map) => {
                for (k, v) in map {
                    refs(v, &format!("{field}.{k}"), hits);
                }
            }
            _ => {}
        }
    }
    let mut hits = BTreeSet::new();
    for (field, value) in &doc.fields {
        refs(value, field, &mut hits);
    }
    hits.retain(|(target, _)| *target != entity);
    hits
}

pub(crate) fn sys_backlinks_rows(
    entity: EntityId,
    blocks: &[Block],
) -> BTreeMap<IndexKey, Vec<u8>> {
    let Some(doc) = IndexedEntity::read(entity, blocks) else {
        return BTreeMap::new();
    };
    entity_references(entity, &doc)
        .into_iter()
        .map(|(target, field)| {
            let key = IndexKey::new(
                vec![
                    KeyComponent::asc(KeyScalar::Text(target.to_string())),
                    KeyComponent::asc(KeyScalar::Text(field.clone())),
                ],
                entity,
            );
            let mut cover = doc.cover.clone();
            cover.insert("target".into(), CanonicalValue::Ref(target));
            cover.insert("field".into(), CanonicalValue::String(field));
            (key, CanonicalValue::Map(cover).encode())
        })
        .collect()
}

/// 为 `sys/timeline` 生成单条覆盖索引行：
/// 按最新头块的 `hlc.physical_ms` 取负作为升序键（新到旧），覆盖值携带 id/schema/at_ms
/// 以及从负载里安全摘取的常见展示字段（title/excerpt/tags/done/kind/subject）。
pub(crate) fn sys_timeline_row(entity: EntityId, blocks: &[Block]) -> Option<Row> {
    let block = blocks.iter().max_by_key(|b| b.header.hlc)?;
    if !is_user_entity_block(block) {
        return None;
    }
    let at_ms = block.header.hlc.physical_ms as i64;
    let logical = block.header.hlc.logical as i64;
    let key = IndexKey::new(
        vec![
            KeyComponent::asc(KeyScalar::Int(-at_ms)),
            KeyComponent::asc(KeyScalar::Int(-logical)),
        ],
        entity,
    );

    let mut map = BTreeMap::new();
    map.insert("id".to_owned(), CanonicalValue::Ref(entity));
    map.insert(
        "schema".to_owned(),
        CanonicalValue::String(block.header.schema_id.to_string()),
    );
    map.insert("at_ms".to_owned(), CanonicalValue::Int(at_ms));

    if let Ok(CanonicalValue::Map(partitions)) = CanonicalValue::decode(&block.payload) {
        let mut fields: BTreeMap<&str, &CanonicalValue> = BTreeMap::new();
        for (part_key, part_val) in &partitions {
            if let CanonicalValue::Map(inner) = part_val {
                for (k, v) in inner {
                    fields.entry(k.as_str()).or_insert(v);
                }
            } else {
                fields.entry(part_key.as_str()).or_insert(part_val);
            }
        }
        if let Some(CanonicalValue::String(title)) = fields.get("title") {
            if !title.trim().is_empty() {
                map.insert("title".to_owned(), CanonicalValue::String(title.clone()));
            }
        }
        let body = fields
            .get("body")
            .or_else(|| fields.get("text"))
            .and_then(|v| match v {
                CanonicalValue::String(s) if !s.trim().is_empty() => Some(s.as_str()),
                _ => None,
            });
        if let Some(body) = body {
            map.insert(
                "excerpt".to_owned(),
                CanonicalValue::String(clip_utf8(body, 160)),
            );
        }
        if let Some(tags @ CanonicalValue::List(_)) = fields.get("tags") {
            map.insert("tags".to_owned(), (*tags).clone());
        }
        if let Some(done @ CanonicalValue::Bool(_)) = fields.get("done") {
            map.insert("done".to_owned(), (*done).clone());
        }
        for extra in ["kind", "subject", "status"] {
            if let Some(CanonicalValue::String(v)) = fields.get(extra) {
                if !v.trim().is_empty() {
                    map.insert(extra.to_owned(), CanonicalValue::String(v.clone()));
                }
            }
        }
    }

    Some((key, CanonicalValue::Map(map).encode()))
}

fn clip_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// 记一条问题。锁拿不到就丢掉：读侧的提示不能把提交卡死。
pub(crate) fn note(notes: &Mutex<Vec<Issue>>, subject: String, message: String) {
    if let Ok(mut issues) = notes.lock() {
        let issue = Issue { subject, message };
        if issues.contains(&issue) {
            return;
        }
        if issues.len() >= MAX_ISSUES {
            issues.remove(0);
        }
        issues.push(issue);
    }
}

/// 按修订找到 Schema。只读内存里的注册表，不碰存储。
pub(crate) fn schema_for_block(
    versions: &BTreeMap<BlockHash, String>,
    defs: &Definitions,
    schema_id: &SchemaId,
    version: BlockHash,
) -> Result<Option<VersionedName>, EngineError> {
    if version.is_zero() {
        return Ok(None);
    }
    let Some(plugin_id) = versions.get(&version).cloned() else {
        return Ok(None);
    };
    let mut found: Option<VersionedName> = None;
    for (plugin, def) in defs.schemas() {
        if plugin.id() != plugin_id || def.id.name != *schema_id {
            continue;
        }
        if found.is_some() {
            return Err(EngineError::AmbiguousSchema(schema_id.to_string()));
        }
        found = Some(def.id.clone());
    }
    Ok(found)
}

/// 一个实体在某个头上的投影输入。
///
/// [`HeadState::Absent`] 是“这条投影里没有它”（墓碑、运行时块、根本没有头）；
/// [`HeadState::Unknown`] 是“读不出来”，两者绝不能混成同一个空集。
enum HeadState {
    Absent,
    Known(VersionedName, CanonicalValue),
    Unknown(String),
}

impl HeadState {
    fn rows(self, registry: &Registry, slot: usize, entity: EntityId) -> SideRows {
        match self {
            Self::Absent => Ok(EntityRows::new()),
            Self::Unknown(reason) => Err(reason),
            Self::Known(schema, payload) => {
                let meta = &registry.definitions().projections[slot].meta;
                registry
                    .projection_rows(meta, entity, &schema, &payload)
                    .map_err(|error| error.to_string())
            }
        }
    }
}
