//! 把类型系统接到 store 上：插件块、实体写入、一轮投影。
//!
//! 这一层不实现 merge/upgrade/冲突；单实体出现多个 Head 时，读取侧先按 Hlc 取最新的一个
//! 并记一条 [`Issue`]，写入侧报错。
//!
//! 错误按范围隔离：坏插件只停用它自己，坏实体只让它在投影里缺席，
//! 都记成 [`Issue`]；库本身永远能打开。
//! store 的 `ProjectionDriver` 仍然不登记——Engine 在每次写入后自己算一轮，
//! 这样 Lua 状态不需要跨线程，也不会有 `ingest -> driver -> Lua` 的回环。

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use synap_core::{
    Block, BlockHash, BlockHeader, CanonicalValue, EntityId, Hlc, IndexKey, KeyComponent,
    KeyScalar, ProjNamespace, SchemaId, TraitId,
};
use synap_store::{
    CommitBatch, DraftStep, DraftStepCommit, NamespaceWrite, ProjChange, ProjectionDriver,
    StoreError, Volume, World, MAIN_ROOT,
};

use crate::error::PluginError;
use crate::plugin::{Plugin, HOST_API};
use crate::pool::{Pool, PoolError};
use crate::registry::{Definitions, ProjectionMeta, Registry};
use crate::revision::{self, DefKey, DefinitionRecord};
use crate::types::VersionedName;

type Row = (IndexKey, Vec<u8>);

/// 系统内置用户实体时间流投影名：按实体最新写入 HLC 倒序，
/// 作为全新空库的默认初始页面兜底（不依赖任何插件或 `std/Temporal@1`）。
pub const SYS_TIMELINE: &str = "sys/timeline";

/// Reverse references from user entities.
pub const SYS_BACKLINKS: &str = "sys/backlinks";
/// Inverted index over user text.
pub const SYS_FTS: &str = "sys/fts";

pub fn sys_backlinks_namespace() -> ProjNamespace {
    ProjNamespace {
        proj_id: SYS_BACKLINKS.into(),
        def_hash: *blake3::hash(b"synap:sys/backlinks@1").as_bytes(),
    }
}

pub fn sys_fts_namespace() -> ProjNamespace {
    ProjNamespace {
        proj_id: SYS_FTS.into(),
        def_hash: *blake3::hash(b"synap:sys/fts@1").as_bytes(),
    }
}

fn system_namespace(name: &str) -> Option<ProjNamespace> {
    match name {
        SYS_TIMELINE => Some(sys_timeline_namespace()),
        SYS_BACKLINKS => Some(sys_backlinks_namespace()),
        SYS_FTS => Some(sys_fts_namespace()),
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
    /// 草稿重放遇到日志里没有的工具，或参数对不上。
    #[error("draft: {0}")]
    Draft(String),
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

/// 一个库的运行时：插件、写入、投影。
pub struct Engine {
    volume: Volume,
    registry: Registry,
    /// 当前加载的每个插件的定义指纹。不写进数据块。
    plugins: BTreeMap<String, BlockHash>,
    /// 见过的 Schema 修订 → 插件 id。旧修订上的数据用当前代码读。
    versions: BTreeMap<BlockHash, String>,
    startup_plugins: BTreeSet<String>,
    clock: Clock,
    pool: Arc<Pool>,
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

/// 把参数里的 `{"$batch": name}` 换成该步骤新建实体的 id 字符串。
/// 拿到 id 后怎么用由构造/写方法决定，通常是 `synap.ref(id)` 转成引用；
/// 其它形状原样保留，交给 `from_json` 按 `$ref` 等标签校验。
fn resolve_batch_refs(
    value: &serde_json::Value,
    bound: &BTreeMap<String, EntityId>,
) -> Result<serde_json::Value, String> {
    match value {
        serde_json::Value::Object(map) => {
            if map.len() == 1 {
                if let Some(name) = map.get("$batch").and_then(|name| name.as_str()) {
                    let Some(id) = bound.get(name) else {
                        return Err(format!("unknown batch name `{name}`"));
                    };
                    return Ok(serde_json::Value::String(id.to_string()));
                }
            }
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, item) in map {
                out.insert(key.clone(), resolve_batch_refs(item, bound)?);
            }
            Ok(serde_json::Value::Object(out))
        }
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| resolve_batch_refs(item, bound))
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array),
        _ => Ok(value.clone()),
    }
}

fn hex_val(byte: u8) -> Result<u8, EngineError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(EngineError::Draft("bad hex".into())),
    }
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

/// `draft.batch` 单次接受的操作上限。批量是把循环搬进运行时，
/// 不是放大单次写入；超限就拆成多批。
pub const BATCH_OP_LIMIT: usize = 256;

/// A draft batch instruction. Entity strings on the wire may name earlier bindings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "BatchInput", tag = "op", rename_all = "lowercase")]
pub enum BatchOp {
    /// Construct a new entity and optionally bind its ID.
    Construct {
        schema: String,
        args: serde_json::Value,
        bind: Option<String>,
    },
    /// Invoke a trait method on an existing or bound entity.
    Call {
        entity: String,
        #[serde(rename = "trait")]
        trait_id: String,
        method: String,
        args: serde_json::Value,
    },
    /// Append a tombstone to an existing entity.
    Delete {
        #[serde(serialize_with = "serialize_entity")]
        entity: EntityId,
    },
    /// Delete an entity constructed earlier in this batch.
    #[serde(rename = "delete")]
    DeleteBound { entity: String },
    /// Keep semantic validation errors indexed and undoable in the draft log.
    #[serde(skip)]
    Invalid(String),
}

fn serialize_entity<S: serde::Serializer>(
    entity: &EntityId,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(entity)
}

#[derive(Deserialize)]
struct BatchInput {
    op: String,
    schema: Option<String>,
    entity: Option<String>,
    #[serde(rename = "trait")]
    trait_id: Option<String>,
    method: Option<String>,
    #[serde(default)]
    args: serde_json::Value,
    bind: Option<String>,
}

impl From<BatchInput> for BatchOp {
    fn from(input: BatchInput) -> Self {
        let BatchInput {
            op,
            schema,
            entity,
            trait_id,
            method,
            args,
            bind,
        } = input;
        if bind.is_some() && op != "construct" {
            return Self::Invalid("only construct can bind a name".into());
        }
        match op.as_str() {
            "construct" => match schema {
                Some(schema) => Self::Construct { schema, args, bind },
                None => Self::Invalid("construct needs `schema`".into()),
            },
            "call" => match (entity, trait_id, method) {
                (Some(entity), Some(trait_id), Some(method)) => Self::Call {
                    entity,
                    trait_id,
                    method,
                    args,
                },
                _ => Self::Invalid("call needs `entity`, `trait` and `method`".into()),
            },
            "delete" => match entity {
                Some(target) => match target.parse() {
                    Ok(entity) => Self::Delete { entity },
                    Err(_) => Self::DeleteBound { entity: target },
                },
                None => Self::Invalid("delete needs `entity`".into()),
            },
            _ => Self::Invalid(format!("unknown op `{op}`, want construct, call or delete")),
        }
    }
}

/// 回放用的已解析操作：实体 id 已固定，参数是规范字节。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "lowercase")]
enum ResolvedBatchOp {
    Construct {
        schema: String,
        entity: String,
        args_hex: String,
    },
    Call {
        entity: String,
        trait_id: String,
        method: String,
        args_hex: String,
    },
    Delete {
        entity: String,
    },
}

/// 读某实体的当前头块。Tombstone 与多 Head 的处理与写入路径一致。
fn head_block(
    volume: &Volume,
    root: &str,
    entity: EntityId,
) -> Result<(BlockHash, Block), EngineError> {
    let view = volume.view(root)?;
    let heads = view.heads(&entity)?;
    match heads.as_slice() {
        [] => Err(EngineError::EntityNotFound(entity)),
        [hash] => {
            let block = view
                .block(hash)?
                .ok_or(EngineError::EntityNotFound(entity))?;
            if block.header.is_tombstone {
                return Err(EngineError::Deleted(entity));
            }
            Ok((*hash, block))
        }
        _ => Err(EngineError::MultipleHeads {
            entity,
            heads: heads.len(),
        }),
    }
}

/// 按构造参数算出创世块。不落盘。
fn build_construct_block(
    registry: &Registry,
    entity: EntityId,
    schema: &VersionedName,
    args: &CanonicalValue,
    now: Hlc,
) -> Result<Block, EngineError> {
    let payload = registry.construct_at(schema, args, now)?;
    let version = registry
        .schema_revision(schema)
        .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
    Ok(Block {
        header: BlockHeader {
            entity_id: entity,
            parents: Vec::new(),
            schema_id: schema.name.clone(),
            schema_version: version,
            hlc: now,
            author: None,
            is_tombstone: false,
        },
        payload: payload.encode(),
    })
}

/// 按当前头块算出一次 Trait 调用的新块。不落盘。
#[allow(clippy::too_many_arguments)]
fn build_call_block(
    registry: &Registry,
    entity: EntityId,
    head_hash: BlockHash,
    head: &Block,
    trait_id: &TraitId,
    method: &str,
    args: &CanonicalValue,
    now: Hlc,
) -> Result<Block, EngineError> {
    if head.header.is_tombstone {
        return Err(EngineError::Deleted(entity));
    }
    let schema = registry
        .sole_schema(&head.header.schema_id)
        .ok_or_else(|| EngineError::UnknownSchema(head.header.schema_id.to_string()))?;
    let old = CanonicalValue::decode(&head.payload)?;
    let new = registry.call_at(&schema, trait_id, method, &old, args, now)?;
    let version = registry
        .schema_revision(&schema)
        .unwrap_or(head.header.schema_version);
    Ok(Block {
        header: BlockHeader {
            entity_id: entity,
            parents: vec![head_hash],
            schema_id: head.header.schema_id.clone(),
            schema_version: version,
            hlc: now,
            author: None,
            is_tombstone: false,
        },
        payload: new.encode(),
    })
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
        let mut versions: BTreeMap<BlockHash, String> = BTreeMap::new();
        // 每个定义身份的当前记录。磁盘上的源码再盖过来。
        let mut stored: BTreeMap<DefKey, DefinitionRecord> = BTreeMap::new();
        let mut installed: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        // 冲突时先到的留下。标准库在加入前被排到最前，其余保持这个顺序。
        let mut order: Vec<String> = Vec::new();

        // 1. 生效的定义只看 main 根上的 `defs` 树。库里别的定义块（旧修订、同步来的）
        //    不生效，只用来认出旧数据写在哪个 Schema 修订上。顺带把时钟追到库里最新的块。
        {
            let view = volume.view(MAIN_ROOT)?;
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
                    Err(error) => issues.push(Issue {
                        subject: format!("definition block {hash}"),
                        message: format!("cannot be loaded: {error}"),
                    }),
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
        let mut by_owner: BTreeMap<String, Vec<DefinitionRecord>> = BTreeMap::new();
        for record in stored.values() {
            by_owner
                .entry(record.owner().to_owned())
                .or_default()
                .push(record.clone());
        }
        // `BTreeMap` 本来就按 owner 排好序，逐个合成源码即可。
        for (owner, records) in &by_owner {
            installed.insert(
                owner.clone(),
                revision::synthesize(owner, HOST_API, records).into_bytes(),
            );
            order.push(owner.clone());
        }

        // 2. 逐个加入已经生效的插件：标准库先来，其余按出现顺序。冲突的那个被停用，库照常打开。
        //    `sources` 是收件箱，不在这里写 main。
        order.sort_by_key(|id| id != crate::plugin::STD_PLUGIN);
        let mut accepted: Vec<Plugin> = Vec::new();
        let mut plugins: BTreeMap<String, BlockHash> = BTreeMap::new();
        // 这次要生效的、和 `defs` 里不一样的定义：块和 `defs` 的变化一起提交。
        let mut install = CommitBatch::default();
        for id in order {
            let source = &installed[&id];
            let plugin = match Plugin::load(source) {
                Ok(plugin) => plugin,
                Err(error) => {
                    issues.push(Issue {
                        subject: format!("plugin {id}"),
                        message: format!("disabled: {error}"),
                    });
                    continue;
                }
            };
            let mut trial: Vec<Plugin> = accepted
                .iter()
                .map(|plugin| Plugin::load(plugin.source()))
                .collect::<Result<_, _>>()?;
            trial.push(plugin);
            match crate::registry::Definitions::from_plugins(trial) {
                Ok(_) => {
                    let plugin = Plugin::load(source)?;
                    // 这个插件不再声明的定义撤下，否则不带源码重开时会被合成回来。
                    for previous in stored
                        .values()
                        .filter(|record| record.owner() == plugin.id())
                    {
                        if !plugin
                            .records()
                            .iter()
                            .any(|record| record.key() == previous.key())
                        {
                            install.defs.push((previous.key().encode(), None));
                        }
                    }
                    for record in plugin.records() {
                        let current = stored.get(record.key()).map(DefinitionRecord::revision);
                        if current != Some(record.revision()) {
                            let block = revision::definition_block(record);
                            install
                                .defs
                                .push((record.key().encode(), Some(block.hash()?)));
                            install.blocks.push(block);
                        }
                        if record.schema_name().is_some() {
                            versions.insert(
                                BlockHash::from_bytes(record.revision()),
                                plugin.id().to_owned(),
                            );
                        }
                    }
                    plugins.insert(id, revision::fingerprint(plugin.records()));
                    accepted.push(plugin);
                }
                Err(error) => issues.push(Issue {
                    subject: format!("plugin {id}"),
                    message: format!("disabled: {error}"),
                }),
            }
        }
        // 驱动还没登记，这次提交只动 `defs`、`heads`、`blockset`。
        if !install.defs.is_empty() {
            volume.commit(MAIN_ROOT, None, install)?;
        }
        let registry = Registry::from_plugins(accepted)?;

        let pool = Arc::new(Pool::new(registry.definitions_arc(), workers)?);
        let issues = Arc::new(Mutex::new(issues));
        let mut engine = Self {
            volume,
            registry,
            plugins,
            versions,
            clock,
            startup_plugins: BTreeSet::new(),
            pool: Arc::clone(&pool),
            issues: Arc::clone(&issues),
        };
        // 登记驱动：之后每次提交都在同一个事务里算好投影。
        engine
            .volume
            .set_driver(Some(Arc::new(EngineDriver::new(&engine))))?;
        // 回填：库里已有的数据（驱动注册之前落盘的）在这里一次性追上投影；
        // 已经追上的话就是一次空转，不写新根。
        engine
            .volume
            .commit(MAIN_ROOT, None, CommitBatch::default())?;
        // 收件箱：每个源码开草稿、装、应用。失败记 issue，main 的 defs 不动。
        engine.accept_sources(sources);
        Ok(engine)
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
        self.clock.after(parents)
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
        &self.registry
    }

    /// 某个插件当前定义的指纹。全部修订的哈希，不写进数据块。
    pub fn plugin_version(&self, plugin_id: &str) -> Option<BlockHash> {
        self.plugins.get(plugin_id).copied()
    }

    /// 投影 worker 数。
    pub fn worker_count(&self) -> usize {
        self.pool.size()
    }

    /// 投影的物理命名空间。名字不存在时是 `None`。
    pub fn projection_namespace(&self, name: &str) -> Option<ProjNamespace> {
        if let Some(namespace) = system_namespace(name) {
            return Some(namespace);
        }
        let meta = self
            .registry
            .projection_metas()
            .into_iter()
            .find(|meta| meta.name == name)?;
        self.plugins.get(&meta.plugin_id)?;
        Some(namespace_for(self.registry.definitions(), &meta))
    }

    /// 某个根上的投影物理命名空间：main 用缓存的注册表，草稿用该根的定义。
    pub fn projection_namespace_at(&self, root: &str, name: &str) -> Option<ProjNamespace> {
        if root == MAIN_ROOT {
            return self.projection_namespace(name);
        }
        let registry = self.registry_at(root).ok()?;
        namespace_in(&registry, name)
    }

    /// 构造一条新实体并落盘，随后追平投影。
    pub fn create(
        &mut self,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<EntityId, EngineError> {
        let entity = EntityId::new();
        let now = self.clock.next();
        self.insert_new(MAIN_ROOT, entity, schema, args, now)?;
        Ok(entity)
    }

    /// 在一份草稿里构造。新建的 id 记进日志，重放时沿用。
    ///
    /// 成功的一步和新根在同一个事务里落盘；失败的一步只记日志，根不动。
    pub fn create_in_draft(
        &mut self,
        draft: &str,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<EntityId, EngineError> {
        let _ = self.volume.draft_steps(draft)?;
        let entity = EntityId::new();
        let root = Volume::draft_root_name(draft);
        self.install_driver_for(&root)?;
        let registry = self.registry_at(&root)?;
        let step_args = json!({
            "schema": schema.to_string(),
            "args": hex_bytes(&args.encode()),
            "entity": entity.to_string(),
        });
        let step = DraftStepCommit {
            draft: draft.to_owned(),
            step: DraftStep {
                tool: "construct".into(),
                args: step_args.clone(),
                ok: true,
                error: None,
                created: vec![entity.to_string()],
                reads: Vec::new(),
                writes: vec![entity.to_string()],
                queries: Vec::new(),
                root_after: None,
            },
            now_ms: now_ms(),
        };
        let result = self.insert_with(&registry, &root, entity, schema, args, Some(step));
        self.install_driver_for(MAIN_ROOT)?;
        if result.is_err() {
            self.record_step(
                draft,
                "construct",
                step_args,
                &result,
                vec![entity.to_string()],
                Vec::new(),
                vec![entity.to_string()],
                Vec::new(),
            )?;
        }
        result.map(|()| entity)
    }

    /// 调一个 Trait 写方法，追加一个块，随后追平投影。
    pub fn write(
        &mut self,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        self.write_at(MAIN_ROOT, entity, trait_id, method, args)
    }

    /// 在草稿里调写方法。读集和写集都记这个实体。
    /// 成功的一步和新根在同一个事务里落盘；失败的一步只记日志，根不动。
    pub fn write_in_draft(
        &mut self,
        draft: &str,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        let _ = self.volume.draft_steps(draft)?;
        let root = Volume::draft_root_name(draft);
        self.install_driver_for(&root)?;
        let registry = self.registry_at(&root)?;
        let id = entity.to_string();
        let step_args = json!({
            "entity": id,
            "trait": trait_id.to_string(),
            "method": method,
            "args": hex_bytes(&args.encode()),
        });
        let step = DraftStepCommit {
            draft: draft.to_owned(),
            step: DraftStep {
                tool: "call".into(),
                args: step_args.clone(),
                ok: true,
                error: None,
                created: Vec::new(),
                reads: vec![id.clone()],
                writes: vec![id.clone()],
                queries: Vec::new(),
                root_after: None,
            },
            now_ms: now_ms(),
        };
        let result = self.write_with(&registry, &root, entity, trait_id, method, args, Some(step));
        self.install_driver_for(MAIN_ROOT)?;
        if result.is_err() {
            self.record_step(
                draft,
                "call",
                step_args,
                &result,
                Vec::new(),
                vec![id.clone()],
                vec![id],
                Vec::new(),
            )?;
        }
        result
    }

    /// Append a tombstone to a live entity on main.
    pub fn delete(&mut self, entity: EntityId) -> Result<(), EngineError> {
        self.delete_at(MAIN_ROOT, entity, None)
    }

    /// Append a tombstone and its undoable operation to the same draft transaction.
    pub fn delete_in_draft(&mut self, draft: &str, entity: EntityId) -> Result<(), EngineError> {
        let root = Volume::draft_root_name(draft);
        self.check_draft_root(&root)?;
        let id = entity.to_string();
        let step = DraftStep {
            tool: "delete".into(),
            args: json!({"entity": id}),
            ok: true,
            error: None,
            created: vec![],
            reads: vec![id.clone()],
            writes: vec![id],
            queries: vec![],
            root_after: None,
        };
        let commit = DraftStepCommit {
            draft: draft.into(),
            step: step.clone(),
            now_ms: now_ms(),
        };
        let result = self.delete_at(&root, entity, Some(commit));
        if let Err(error) = &result {
            self.volume.push_draft_step(
                draft,
                DraftStep {
                    ok: false,
                    error: Some(error.to_string()),
                    ..step
                },
                now_ms(),
            )?;
        }
        result
    }

    fn delete_at(
        &mut self,
        root: &str,
        entity: EntityId,
        step: Option<DraftStepCommit>,
    ) -> Result<(), EngineError> {
        let expected = self.volume.root(root)?;
        let (hash, head) = head_block(&self.volume, root, entity)?;
        let tombstone = self.tombstone(hash, &head)?;
        let batch = CommitBatch::of_blocks(vec![tombstone]);
        let driver = if root == MAIN_ROOT {
            EngineDriver::new(self)
        } else {
            self.driver_for_registry(root, &self.registry_at(root)?)?
        };
        match step {
            Some(step) => {
                self.volume
                    .commit_draft_step_with_driver(expected, batch, Some(&driver), step)?
            }
            None => self
                .volume
                .commit_with_driver(root, expected, batch, &driver)?,
        };
        Ok(())
    }

    pub(crate) fn tombstone(
        &mut self,
        parent: BlockHash,
        head: &Block,
    ) -> Result<Block, EngineError> {
        let entity = head.header.entity_id;
        if is_runtime_block(&head.header.schema_id) {
            return Err(EngineError::RuntimeDefinition(entity));
        }
        if head.header.is_tombstone {
            return Err(EngineError::Deleted(entity));
        }
        Ok(Block {
            header: BlockHeader {
                parents: vec![parent],
                hlc: self.clock.after(&[head.header.hlc]),
                author: Some(*self.volume.device_id().as_bytes()),
                is_tombstone: true,
                ..head.header.clone()
            },
            payload: Vec::new(),
        })
    }

    /// 原子批量写入一份草稿：按顺序执行，后一步可用前一步 `bind` 的实体；
    /// 整批成功记一步，任一步失败则根不动，只记一步失败日志。
    ///
    /// 成功返回各步的目标实体 id；失败返回失败操作的位置和原因。
    /// 重放（`apply` 时 main 动过）沿用已分配的实体 id，整批重跑。
    pub fn batch_in_draft(
        &mut self,
        draft: &str,
        ops: Vec<BatchOp>,
    ) -> Result<serde_json::Value, EngineError> {
        if ops.is_empty() {
            return Err(EngineError::Draft("batch needs at least one op".to_owned()));
        }
        if ops.len() > BATCH_OP_LIMIT {
            return Err(EngineError::Draft(format!(
                "batch has {} ops, limit is {BATCH_OP_LIMIT}",
                ops.len()
            )));
        }
        let _ = self.volume.draft_steps(draft)?;
        let root = Volume::draft_root_name(draft);
        self.install_driver_for(&root)?;
        let registry = self.registry_at(&root)?;
        let outcome = self.execute_batch(draft, &root, &registry, &ops);
        self.install_driver_for(MAIN_ROOT)?;
        match outcome {
            Ok(report) => Ok(report),
            Err((index, err)) if index < ops.len() => {
                let message = format!("batch op {index}: {err}");
                let logged: Result<(), EngineError> = Err(EngineError::Draft(message.clone()));
                let _ = self.record_step(
                    draft,
                    "batch",
                    json!({ "ops": ops.len(), "failed_op": index }),
                    &logged,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                );
                Err(EngineError::Draft(message))
            }
            Err((_, err)) => Err(err),
        }
    }

    /// 按顺序算出整批的块，一次提交。返回的索引是失败操作的位置；
    /// 等于操作数时表示所有操作都算出来了、提交本身失败。
    fn execute_batch(
        &mut self,
        draft: &str,
        root: &str,
        registry: &Registry,
        ops: &[BatchOp],
    ) -> Result<serde_json::Value, (usize, EngineError)> {
        let mut bound: BTreeMap<String, EntityId> = BTreeMap::new();
        let mut pending: BTreeMap<EntityId, (BlockHash, Block)> = BTreeMap::new();
        let mut blocks = Vec::with_capacity(ops.len());
        let mut resolved = Vec::with_capacity(ops.len());
        let mut created = Vec::new();
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let mut results = Vec::new();
        for (index, op) in ops.iter().enumerate() {
            let at = |msg: String| (index, EngineError::Draft(msg));
            let resolve = |target: &str| {
                bound
                    .get(target)
                    .copied()
                    .or_else(|| target.parse().ok())
                    .ok_or_else(|| {
                        at(format!(
                            "`{target}` is neither a bound name nor an entity id"
                        ))
                    })
            };
            let current_head = |entity: EntityId| {
                if let Some(head) = pending.get(&entity) {
                    Ok(head.clone())
                } else {
                    head_block(&self.volume, root, entity).map_err(|err| (index, err))
                }
            };
            let (entity, block, action) = match op {
                BatchOp::Construct { schema, args, bind } => {
                    if let Some(name) = bind {
                        if name.is_empty() {
                            return Err(at("empty bind name".into()));
                        }
                        if bound.contains_key(name) {
                            return Err(at(format!("duplicate bind name `{name}`")));
                        }
                    }
                    let schema = VersionedName::parse(schema).map_err(|err| at(err.to_string()))?;
                    let args =
                        crate::text::from_json(&resolve_batch_refs(args, &bound).map_err(at)?)
                            .map_err(at)?;
                    let entity = EntityId::new();
                    let block =
                        build_construct_block(registry, entity, &schema, &args, self.clock.next())
                            .map_err(|err| (index, err))?;
                    if let Some(name) = bind {
                        bound.insert(name.clone(), entity);
                    }
                    created.push(entity.to_string());
                    (
                        entity,
                        block,
                        ResolvedBatchOp::Construct {
                            schema: schema.to_string(),
                            entity: entity.to_string(),
                            args_hex: hex_bytes(&args.encode()),
                        },
                    )
                }
                BatchOp::Call {
                    entity,
                    trait_id,
                    method,
                    args,
                } => {
                    let entity = resolve(entity)?;
                    let trait_id = crate::types::parse_trait(trait_id)
                        .map_err(|err| (index, EngineError::Plugin(err)))?;
                    let args =
                        crate::text::from_json(&resolve_batch_refs(args, &bound).map_err(at)?)
                            .map_err(at)?;
                    let (hash, head) = current_head(entity)?;
                    let block = build_call_block(
                        registry,
                        entity,
                        hash,
                        &head,
                        &trait_id,
                        method,
                        &args,
                        self.clock.after(&[head.header.hlc]),
                    )
                    .map_err(|err| (index, err))?;
                    reads.push(entity.to_string());
                    (
                        entity,
                        block,
                        ResolvedBatchOp::Call {
                            entity: entity.to_string(),
                            trait_id: trait_id.to_string(),
                            method: method.clone(),
                            args_hex: hex_bytes(&args.encode()),
                        },
                    )
                }
                BatchOp::Delete { .. } | BatchOp::DeleteBound { .. } => {
                    let entity = match op {
                        BatchOp::Delete { entity } => *entity,
                        BatchOp::DeleteBound { entity } => resolve(entity)?,
                        _ => unreachable!(),
                    };
                    let (hash, head) = current_head(entity)?;
                    reads.push(entity.to_string());
                    (
                        entity,
                        self.tombstone(hash, &head).map_err(|err| (index, err))?,
                        ResolvedBatchOp::Delete {
                            entity: entity.to_string(),
                        },
                    )
                }
                BatchOp::Invalid(message) => return Err(at(message.clone())),
            };
            let hash = block
                .hash()
                .map_err(|err| (index, EngineError::Codec(err)))?;
            resolved.push(action);
            pending.insert(entity, (hash, block.clone()));
            blocks.push(block);
            writes.push(entity.to_string());
            results.push(json!({ "index": index, "entity": entity.to_string() }));
        }
        let step = DraftStepCommit {
            draft: draft.to_owned(),
            step: DraftStep {
                tool: "batch".to_owned(),
                args: json!({ "ops": resolved }),
                ok: true,
                error: None,
                created,
                reads,
                writes,
                queries: Vec::new(),
                root_after: None,
            },
            now_ms: now_ms(),
        };
        self.volume
            .commit_draft_step(None, CommitBatch::of_blocks(blocks), step)
            .map_err(|err| (ops.len(), EngineError::from(err)))?;
        Ok(json!({ "results": results }))
    }

    /// 重放一批已解析操作：实体 id 沿用日志里的，时间戳重新取。
    fn replay_batch(&mut self, root: &str, ops: &[ResolvedBatchOp]) -> Result<(), EngineError> {
        let registry = self.registry_at(root)?;
        let parse_id = |text: &str| {
            text.parse::<EntityId>()
                .map_err(|e| EngineError::Draft(e.to_string()))
        };
        for op in ops {
            match op {
                ResolvedBatchOp::Construct {
                    schema,
                    entity,
                    args_hex,
                } => {
                    let args = CanonicalValue::decode(&unhex(args_hex)?)?;
                    self.insert_with(
                        &registry,
                        root,
                        parse_id(entity)?,
                        &VersionedName::parse(schema)?,
                        &args,
                        None,
                    )?;
                }
                ResolvedBatchOp::Call {
                    entity,
                    trait_id,
                    method,
                    args_hex,
                } => {
                    let args = CanonicalValue::decode(&unhex(args_hex)?)?;
                    self.write_with(
                        &registry,
                        root,
                        parse_id(entity)?,
                        &crate::types::parse_trait(trait_id)?,
                        method,
                        &args,
                        None,
                    )?;
                }
                ResolvedBatchOp::Delete { entity } => {
                    self.delete_at(root, parse_id(entity)?, None)?
                }
            }
        }
        Ok(())
    }

    /// 开一份草稿。
    pub fn open_draft(&self) -> Result<String, EngineError> {
        Ok(self.volume.open_draft(now_ms())?)
    }

    /// 还开着的草稿。
    pub fn list_drafts(&self) -> Result<Vec<String>, EngineError> {
        Ok(self.volume.list_drafts(now_ms())?)
    }

    /// 丢掉一份草稿。
    pub fn discard_draft(&self, id: &str) -> Result<(), EngineError> {
        Ok(self.volume.discard_draft(id)?)
    }

    /// 退回 n 步。再读这份草稿，就是那一步之前的状态。
    pub fn undo_draft(&self, id: &str, n: u32) -> Result<(), EngineError> {
        Ok(self.volume.undo_draft(id, n, now_ms())?)
    }

    /// `get` 记进日志：重放时如果这个实体在 main 上变了，要提醒。
    pub fn note_read(&self, draft: &str, entity: &str) -> Result<(), EngineError> {
        let ok: Result<(), EngineError> = Ok(());
        self.record_step(
            draft,
            "get",
            json!({ "entity": entity }),
            &ok,
            Vec::new(),
            vec![entity.to_owned()],
            Vec::new(),
            Vec::new(),
        )
    }

    /// `query` 记进日志：重放时如果这个投影的行变了，要提醒。
    pub fn note_query(&self, draft: &str, projection: &str) -> Result<(), EngineError> {
        let ok: Result<(), EngineError> = Ok(());
        self.record_step(
            draft,
            "query",
            json!({ "projection": projection }),
            &ok,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![projection.to_owned()],
        )
    }

    /// 应用。main 没动就快进；动了且 `rebase` 为真就重放，干净才换根。
    /// 重放报错或只是提醒时，原草稿不动。
    ///
    /// 换根那一步核对 main：快进对 `base`，重放对开始重放时看到的根。核对在写事务里，
    /// 期间 main 被别人挪了就 `DraftStale`，草稿原样留着。
    pub fn apply_draft(&mut self, id: &str, rebase: bool) -> Result<DraftApply, EngineError> {
        if self.volume.draft_base_is_main(id)? {
            self.volume.fast_forward_draft(id)?;
            return self.reload_applied();
        }
        if !rebase {
            return Err(StoreError::DraftStale.into());
        }
        // 重放开始时的 main；换根时再核对，重放期间 main 动了就拒绝。
        let expected = self.volume.root(MAIN_ROOT)?;
        let temp = format!("replay/{id}");
        self.volume.fork_root(&temp)?;
        for step in self.volume.draft_steps(id)? {
            if let Err(err) = self.replay_step(&temp, &step) {
                let _ = self.volume.drop_root_name(&temp);
                return Err(err);
            }
        }
        let touched = self.touched_by_main(id)?;
        if !touched.is_empty() {
            self.volume.drop_root_name(&temp)?;
            return Ok(DraftApply::Warning { entities: touched });
        }
        // 换根失败（比如重放期间 main 动了）时 main 没动，临时根可以丢。
        if let Err(err) = self.volume.adopt_draft_root(id, &temp, expected) {
            let _ = self.volume.drop_root_name(&temp);
            return Err(err.into());
        }
        self.reload_applied()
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
            let genesis = Hlc { physical_ms: 0, logical: 0, node_id: 0 };
            self.insert_new(MAIN_ROOT, entity, schema, args, genesis)?;
        }
        Ok(())
    }

    fn insert_new(
        &mut self,
        root: &str,
        entity: EntityId,
        schema: &VersionedName,
        args: &CanonicalValue,
        now: Hlc,
    ) -> Result<(), EngineError> {
        let payload = self.registry.construct_at(schema, args, now)?;
        let version = self
            .registry
            .schema_revision(schema)
            .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
        let block = Block {
            header: BlockHeader {
                entity_id: entity,
                parents: Vec::new(),
                schema_id: schema.name.clone(),
                schema_version: version,
                hlc: now,
                author: None,
                is_tombstone: false,
            },
            payload: payload.encode(),
        };
        self.volume
            .commit(root, None, CommitBatch::of_blocks(vec![block]))?;
        Ok(())
    }

    fn write_at(
        &mut self,
        root: &str,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        let (head_hash, head) = head_block(&self.volume, root, entity)?;
        let schema = self
            .schema_for_block(&head.header.schema_id, head.header.schema_version)?
            .ok_or_else(|| EngineError::UnknownSchema(head.header.schema_id.to_string()))?;
        let old = CanonicalValue::decode(&head.payload)?;
        let now = self.clock.after(&[head.header.hlc]);
        let new = self
            .registry
            .call_at(&schema, trait_id, method, &old, args, now)?;
        let version = self
            .registry
            .schema_revision(&schema)
            .unwrap_or(head.header.schema_version);
        let block = Block {
            header: BlockHeader {
                entity_id: entity,
                parents: vec![head_hash],
                schema_id: head.header.schema_id,
                schema_version: version,
                hlc: now,
                author: None,
                is_tombstone: false,
            },
            payload: new.encode(),
        };
        self.volume
            .commit(root, None, CommitBatch::of_blocks(vec![block]))?;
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
            },
            now_ms(),
        )?;
        Ok(())
    }

    fn replay_step(&mut self, root: &str, step: &DraftStep) -> Result<(), EngineError> {
        if !step.ok || step.tool == "get" || step.tool == "query" {
            return Ok(());
        }
        self.install_driver_for(root)?;
        let result = self.replay_action(root, step);
        self.install_driver_for(MAIN_ROOT)?;
        result
    }

    fn replay_action(&mut self, root: &str, step: &DraftStep) -> Result<(), EngineError> {
        let args = &step.args;
        match step.tool.as_str() {
            "construct" => {
                let schema = VersionedName::parse(args["schema"].as_str().unwrap_or(""))
                    .map_err(|err| EngineError::Draft(err.to_string()))?;
                let entity = args["entity"]
                    .as_str()
                    .unwrap_or("")
                    .parse::<EntityId>()
                    .map_err(|err| EngineError::Draft(err.to_string()))?;
                let value = CanonicalValue::decode(&unhex(args["args"].as_str().unwrap_or(""))?)?;
                let registry = self.registry_at(root)?;
                self.insert_with(&registry, root, entity, &schema, &value, None)
            }
            "delete" => {
                let entity = args["entity"].as_str().unwrap_or("").parse::<EntityId>()
                    .map_err(|err| EngineError::Draft(err.to_string()))?;
                self.delete_at(root, entity, None)
            }
            "remove_view" => {
                let id = VersionedName::parse(args["view"].as_str().unwrap_or(""))?;
                self.remove_view_on(root, &id)
            }
            "plugin" => {
                let source = unhex(args["source"].as_str().unwrap_or(""))?;
                self.install_plugin_on(root, &source).map(|_| ())
            }
            "call" => {
                let entity = args["entity"]
                    .as_str()
                    .unwrap_or("")
                    .parse::<EntityId>()
                    .map_err(|err| EngineError::Draft(err.to_string()))?;
                let trait_id = crate::types::parse_trait(args["trait"].as_str().unwrap_or(""))
                    .map_err(|err| EngineError::Draft(err.to_string()))?;
                let method = args["method"].as_str().unwrap_or("");
                let value = CanonicalValue::decode(&unhex(args["args"].as_str().unwrap_or(""))?)?;
                let registry = self.registry_at(root)?;
                self.write_with(&registry, root, entity, &trait_id, method, &value, None)
            }
            // 明文导入的块原样重放：内容、父块、时间戳都在日志里，重放不重新生成。
            "import" => {
                let mut blocks = Vec::new();
                for item in args["blocks"].as_array().into_iter().flatten() {
                    let bytes = unhex(item.as_str().unwrap_or(""))?;
                    blocks.push(Block::from_canonical_bytes(&bytes)?);
                }
                self.volume
                    .commit(root, None, CommitBatch::of_blocks(blocks))?;
                Ok(())
            }
            "batch" => {
                let ops: Vec<ResolvedBatchOp> = serde_json::from_value(args["ops"].clone())
                    .map_err(|err| EngineError::Draft(format!("cannot replay batch: {err}")))?;
                self.replay_batch(root, &ops)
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
        for source in sources {
            let plugin = match Plugin::load(source) {
                Ok(plugin) => plugin,
                Err(error) => {
                    self.note(
                        "plugin source".to_owned(),
                        format!("cannot be loaded: {error}"),
                    );
                    continue;
                }
            };
            self.startup_plugins.insert(plugin.id().to_owned());
            if self.source_already_current(&plugin) {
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
                        self.volume.commit(MAIN_ROOT, None, CommitBatch::default())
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

    /// 这份源码声明的定义，和 main 上该插件的定义是同一批修订。
    fn source_already_current(&self, plugin: &Plugin) -> bool {
        let Ok(view) = self.volume.view(MAIN_ROOT) else {
            return false;
        };
        let Ok(defs) = view.defs() else {
            return false;
        };
        let mut stored = Vec::new();
        for (key, hash) in defs {
            let Ok(Some(block)) = view.block(&hash) else {
                continue;
            };
            let Ok(record) = DefinitionRecord::decode(&block.payload) else {
                continue;
            };
            if record.owner() != plugin.id() || record.key().encode() != key {
                continue;
            }
            let Some(next) = plugin
                .records()
                .iter()
                .find(|item| item.key() == record.key())
            else {
                return false;
            };
            if next.revision() != record.revision() {
                return false;
            }
            stored.push(record.key().clone());
        }
        plugin
            .records()
            .iter()
            .all(|record| stored.iter().any(|key| key == record.key()))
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

    fn insert_with(
        &mut self,
        registry: &Registry,
        root: &str,
        entity: EntityId,
        schema: &VersionedName,
        args: &CanonicalValue,
        step: Option<DraftStepCommit>,
    ) -> Result<(), EngineError> {
        let now = self.clock.next();
        let block = build_construct_block(registry, entity, schema, args, now)?;
        let batch = CommitBatch::of_blocks(vec![block]);
        match step {
            Some(step) => {
                self.volume.commit_draft_step(None, batch, step)?;
            }
            None => {
                self.volume.commit(root, None, batch)?;
            }
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "写入一次调用的参数就是这些，与 build_call_block 同形"
    )]
    fn write_with(
        &mut self,
        registry: &Registry,
        root: &str,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
        step: Option<DraftStepCommit>,
    ) -> Result<(), EngineError> {
        let (head_hash, head) = head_block(&self.volume, root, entity)?;
        let now = self.clock.after(&[head.header.hlc]);
        let block = build_call_block(
            registry, entity, head_hash, &head, trait_id, method, args, now,
        )?;
        let batch = CommitBatch::of_blocks(vec![block]);
        match step {
            Some(step) => {
                self.volume.commit_draft_step(None, batch, step)?;
            }
            None => {
                self.volume.commit(root, None, batch)?;
            }
        }
        Ok(())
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
        let registry = registry_from_records(stored.into_values())?;
        let batch = CommitBatch {
            blocks: Vec::new(),
            defs: vec![(key.encode(), None)],
        };
        let driver = self.driver_for_registry(root, &registry)?;
        if let Some(draft) = draft {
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
                },
            };
            self.volume
                .commit_draft_step_with_driver(None, batch, Some(&driver), step)?;
        } else {
            self.volume.commit_with_driver(root, None, batch, &driver)?;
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
            return Ok(self.volume.ingest_blocks(blocks, defs)?);
        }
        // 候选注册表和迁移块先算出来：任何一步失败都不落盘，main 上不会留下半套定义。
        let registry = registry_from_records(candidate.into_values())?;
        let (_, migration) = self.migration_blocks(MAIN_ROOT, &registry)?;
        let driver = self.driver_for_registry(MAIN_ROOT, &registry)?;
        let mut batch = CommitBatch { blocks, defs };
        batch.blocks.extend(migration);
        let report = self
            .volume
            .commit_with_driver(MAIN_ROOT, None, batch, &driver)?;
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
        let registry = registry_from_records(candidate.into_values())?;
        let (migration, blocks) = self.migration_blocks(root, &registry)?;
        batch.blocks.extend(blocks);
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
            },
            now_ms: now_ms(),
        });
        if !batch.blocks.is_empty() || !batch.defs.is_empty() || step.is_some() {
            let driver = self.driver_for_registry(root, &registry)?;
            match step {
                Some(step) => {
                    self.volume
                        .commit_draft_step_with_driver(None, batch, Some(&driver), step)?;
                }
                None => {
                    self.volume.commit_with_driver(root, None, batch, &driver)?;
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
            )?;
        }
        result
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
                if step.ok && step.tool == "batch" && step.args["ops"].as_array()
                    .is_some_and(|ops| ops.iter().any(|op| op["tool"] == "delete")) {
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
            let Some(target) = registry.schema_revision(&schema) else {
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
            if head.header.schema_version == target && registry.partitions_current(&schema, &old) {
                if let Some(error) = Self::unreadable(registry, &schema, &old) {
                    failed.push(json!({
                        "entity": entity.to_string(),
                        "error": error,
                        "record": crate::text::to_json(&old),
                    }));
                }
                continue;
            }
            match registry.upgrade(&schema, &old) {
                Ok(payload) => {
                    if let Some(error) = Self::unreadable(registry, &schema, &payload) {
                        failed.push(json!({
                            "entity": entity.to_string(),
                            "error": error,
                            "record": crate::text::to_json(&old),
                        }));
                        continue;
                    }
                    blocks.push(Block {
                        header: BlockHeader {
                            entity_id: entity,
                            parents: heads,
                            schema_id: head.header.schema_id.clone(),
                            schema_version: target,
                            hlc: head.header.hlc,
                            author: None,
                            is_tombstone: false,
                        },
                        payload: payload.encode(),
                    });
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

    pub(crate) fn registry_at(&self, root: &str) -> Result<Registry, EngineError> {
        self.registry_in(&self.volume.view(root)?.record().clone())
    }

    /// 按一份根记录上的定义建注册表。块表是全局的，视图只用来取定义块。
    fn registry_in(&self, record: &synap_store::RootRecord) -> Result<Registry, EngineError> {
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
        registry_from_records(records)
    }

    /// 提交到 `root` 时，投影驱动用这个根上的定义。main 用引擎自己的注册表。
    fn install_driver_for(&self, root: &str) -> Result<(), EngineError> {
        if root == MAIN_ROOT {
            self.volume
                .set_driver(Some(Arc::new(EngineDriver::new(self))))?;
            return Ok(());
        }
        let registry = self.registry_at(root)?;
        let driver = self.driver_for_registry(root, &registry)?;
        self.volume.set_driver(Some(Arc::new(driver)))?;
        Ok(())
    }

    /// 用 `registry` 的定义和 `root` 上的块建一个投影驱动，不登记到卷上。
    fn driver_for_registry(
        &self,
        root: &str,
        registry: &Registry,
    ) -> Result<EngineDriver, EngineError> {
        let mut plugins = BTreeMap::new();
        let mut versions = BTreeMap::new();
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
        let view = self.volume.view(root)?;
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
                if versions.contains_key(&block.header.schema_version) {
                    continue;
                }
                let mut owner = None;
                let mut ambiguous = false;
                for (plugin, def) in registry.definitions().schemas() {
                    if def.id.name != block.header.schema_id {
                        continue;
                    }
                    if owner.is_some() {
                        ambiguous = true;
                        break;
                    }
                    owner = Some(plugin.id().to_owned());
                }
                if ambiguous {
                    continue;
                }
                if let Some(owner) = owner {
                    versions.insert(block.header.schema_version, owner);
                }
            }
        }
        let pool = Arc::new(Pool::new(registry.definitions_arc(), self.worker_count())?);
        Ok(EngineDriver {
            pool,
            defs: registry.definitions_arc(),
            versions,
            plugins,
            notes: Arc::clone(&self.issues),
        })
    }

    fn reload_main(&mut self) -> Result<(), EngineError> {
        let registry = self.registry_at(MAIN_ROOT)?;
        let mut plugins = BTreeMap::new();
        let mut versions = BTreeMap::new();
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
        let workers = self.worker_count();
        self.pool = Arc::new(Pool::new(registry.definitions_arc(), workers)?);
        self.registry = registry;
        self.plugins = plugins;
        self.versions = versions;
        self.remember_head_versions()?;
        self.volume
            .set_driver(Some(Arc::new(EngineDriver::new(self))))?;
        Ok(())
    }

    /// 旧修订上的块仍要能找到现在的 Schema。当前定义的修订已经在 `versions` 里；
    /// 头上见过、但定义树里已经换掉的修订，在这个 Schema 只有一个大版本时记到同一个插件。
    fn remember_head_versions(&mut self) -> Result<(), EngineError> {
        let view = self.volume.view(MAIN_ROOT)?;
        let mut extra = Vec::new();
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
                if self.versions.contains_key(&block.header.schema_version) {
                    continue;
                }
                let mut owner = None;
                let mut ambiguous = false;
                for (plugin, def) in self.registry.definitions().schemas() {
                    if def.id.name != block.header.schema_id {
                        continue;
                    }
                    if owner.is_some() {
                        ambiguous = true;
                        break;
                    }
                    owner = Some(plugin.id().to_owned());
                }
                if ambiguous {
                    continue;
                }
                if let Some(owner) = owner {
                    extra.push((block.header.schema_version, owner));
                }
            }
        }
        for (version, owner) in extra {
            self.versions.insert(version, owner);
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
            self.registry.definitions(),
            schema_id,
            version,
        )
    }
}

/// 投影命名空间只覆盖这条投影自己依赖的定义。
fn namespace_for(defs: &crate::registry::Definitions, meta: &ProjectionMeta) -> ProjNamespace {
    ProjNamespace {
        proj_id: meta.name.clone(),
        def_hash: defs.projection_hash(meta),
    }
}

/// 某个注册表里投影的物理命名空间；插件停用（不在表里）时不出现。
fn namespace_in(registry: &Registry, name: &str) -> Option<ProjNamespace> {
    if let Some(namespace) = system_namespace(name) {
        return Some(namespace);
    }
    let meta = registry
        .projection_metas()
        .into_iter()
        .find(|meta| meta.name == name)?;
    Some(namespace_for(registry.definitions(), &meta))
}

/// 一批定义记录按归属重新合成插件，再建注册表。std 排在最前。
fn registry_from_records(
    records: impl IntoIterator<Item = DefinitionRecord>,
) -> Result<Registry, EngineError> {
    let mut by_owner: BTreeMap<String, Vec<DefinitionRecord>> = BTreeMap::new();
    for record in records {
        by_owner
            .entry(record.owner().to_owned())
            .or_default()
            .push(record);
    }
    let mut order: Vec<String> = by_owner.keys().cloned().collect();
    order.sort_by_key(|id| id != crate::plugin::STD_PLUGIN);
    let mut plugins = Vec::new();
    for id in order {
        let source = revision::synthesize(&id, HOST_API, &by_owner[&id]);
        plugins.push(Plugin::load(source.as_bytes())?);
    }
    Ok(Registry::from_plugins(plugins)?)
}

/// `sys/plugin` 与 `sys/definition` 是运行时自己的块，不是业务实体。
pub(crate) fn is_runtime_block(schema: &SchemaId) -> bool {
    matches!(schema.as_str(), "sys/plugin" | "sys/definition")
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

fn diff(
    before: Option<(IndexKey, Vec<u8>)>,
    after: Option<(IndexKey, Vec<u8>)>,
    ops: &mut Vec<ProjChange>,
) {
    match (before, after) {
        (None, None) => {}
        (Some((key, _)), None) => ops.push(ProjChange::Delete { key }),
        (None, Some((key, value))) => ops.push(ProjChange::Put { key, value }),
        (Some((old_key, old_value)), Some((new_key, new_value))) => {
            let same_key = old_key == new_key;
            if !same_key {
                ops.push(ProjChange::Delete { key: old_key });
            }
            if !same_key || old_value != new_value {
                ops.push(ProjChange::Put {
                    key: new_key,
                    value: new_value,
                });
            }
        }
    }
}

/// 投影驱动：把 `World` 里变化的实体算成各命名空间的行变更。
///
/// 输入全是提交时定稿的数据（`changed`/`all`），不碰存储；
/// Lua 只在 worker 池里跑，和原来 `catch_up` 同一套闭包。
/// 缺命名空间（新装插件、`drop_namespace` 之后）时按 `all` 做全量重建。
pub(crate) struct EngineDriver {
    pool: Arc<Pool>,
    defs: Arc<Definitions>,
    versions: BTreeMap<BlockHash, String>,
    plugins: BTreeMap<String, BlockHash>,
    notes: Arc<Mutex<Vec<Issue>>>,
}

impl EngineDriver {
    pub(crate) fn new(engine: &Engine) -> Self {
        Self {
            pool: Arc::clone(&engine.pool),
            defs: engine.registry.definitions_arc(),
            versions: engine.versions.clone(),
            plugins: engine.plugins.clone(),
            notes: Arc::clone(&engine.issues),
        }
    }
}

type JobOut = Result<(Option<Row>, Option<Row>), String>;

impl EngineDriver {
    /// 已加载插件的投影和各自的命名空间。
    fn live(&self) -> Vec<(ProjectionMeta, ProjNamespace)> {
        self.defs
            .projection_metas()
            .into_iter()
            .filter(|meta| self.plugins.contains_key(&meta.plugin_id))
            .map(|meta| {
                let namespace = namespace_for(&self.defs, &meta);
                (meta, namespace)
            })
            .collect()
    }
}

impl ProjectionDriver for EngineDriver {
    fn namespaces(&self) -> BTreeSet<ProjNamespace> {
        let mut set: BTreeSet<ProjNamespace> = self
            .live()
            .into_iter()
            .map(|(_, namespace)| namespace)
            .collect();
        set.extend([
            sys_timeline_namespace(),
            sys_backlinks_namespace(),
            sys_fts_namespace(),
        ]);
        set
    }

    fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
        let mut writes = Vec::new();
        // 全量实体只在有命名空间要整棵建时读，而且只读一次。
        let mut all = None;

        // Built-in projections share the same snapshot and incremental update path.
        type RowGenerator = fn(EntityId, &[Block]) -> BTreeMap<IndexKey, Vec<u8>>;
        let projections: [(_, RowGenerator); 3] = [
            (sys_timeline_namespace(), |id, blocks| {
                sys_timeline_row(id, blocks).into_iter().collect()
            }),
            (sys_backlinks_namespace(), sys_backlinks_rows),
            (sys_fts_namespace(), crate::search::fts_rows),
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

        // 2. 插件声明的 Lua 投影。
        for (meta, namespace) in &self.live() {
            let (meta, namespace) = (meta, namespace.clone());
            // 缺命名空间就按全部实体重建，否则只算变化的实体。
            struct Target {
                entity: EntityId,
                before: Option<(VersionedName, CanonicalValue)>,
                after: Option<(VersionedName, CanonicalValue)>,
            }
            let mut targets = Vec::new();
            if !world.has(&namespace) {
                let all: &Vec<_> = match &mut all {
                    Some(all) => all,
                    slot => slot.insert(world.all()?),
                };
                for state in all {
                    let Some(after) = state_or_note(
                        &self.versions,
                        &self.defs,
                        &self.notes,
                        state.entity,
                        &state.blocks,
                    ) else {
                        continue;
                    };
                    targets.push(Target {
                        entity: state.entity,
                        before: None,
                        after: Some(after),
                    });
                }
            } else {
                for unit in world.changed() {
                    let before = state_or_note(
                        &self.versions,
                        &self.defs,
                        &self.notes,
                        unit.entity,
                        &unit.before,
                    );
                    let after = state_or_note(
                        &self.versions,
                        &self.defs,
                        &self.notes,
                        unit.entity,
                        &unit.after,
                    );
                    if before.is_none() && after.is_none() {
                        continue;
                    }
                    targets.push(Target {
                        entity: unit.entity,
                        before,
                        after,
                    });
                }
            }
            let mut entities = Vec::with_capacity(targets.len());
            let mut jobs = Vec::with_capacity(targets.len());
            for target in targets {
                entities.push(target.entity);
                let meta = meta.clone();
                jobs.push(move |registry: &Registry| -> JobOut {
                    let row = |state: &Option<(VersionedName, CanonicalValue)>| match state {
                        Some((schema, payload)) => registry
                            .projection_row(&meta, target.entity, schema, payload)
                            .map_err(|error| error.to_string()),
                        None => Ok(None),
                    };
                    // before 出错时它当初也没写进索引（同一份代码、同一份数据），
                    // 按缺席处理；after 出错要报出来，记成这个实体的问题。
                    let before = row(&target.before).unwrap_or(None);
                    let after = row(&target.after)?;
                    Ok((before, after))
                });
            }
            let mut ops = Vec::new();
            for (result, entity) in self.pool.run_many(jobs).into_iter().zip(entities) {
                match result.map_err(|error| StoreError::Worker(error.to_string()))? {
                    Ok((before, after)) => diff(before, after, &mut ops),
                    Err(message) => {
                        note(
                            &self.notes,
                            format!("entity {entity}"),
                            format!("left out of projection `{}`: {message}", meta.name),
                        );
                    }
                }
            }
            if !ops.is_empty() {
                writes.push(NamespaceWrite { namespace, ops });
            }
        }
        Ok(writes)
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

fn sys_backlinks_rows(entity: EntityId, blocks: &[Block]) -> BTreeMap<IndexKey, Vec<u8>> {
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
    let Some(doc) = IndexedEntity::read(entity, blocks) else {
        return BTreeMap::new();
    };
    let mut hits = BTreeSet::new();
    for (field, value) in &doc.fields {
        refs(value, field, &mut hits);
    }
    hits.into_iter()
        .filter(|(target, _)| *target != entity)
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
fn sys_timeline_row(entity: EntityId, blocks: &[Block]) -> Option<Row> {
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
fn note(notes: &Mutex<Vec<Issue>>, subject: String, message: String) {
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

/// 一组头块解成当前状态。分叉时取 Hlc 最新的一个并记下来；删掉的返回 `None`。
fn state_for(
    versions: &BTreeMap<BlockHash, String>,
    defs: &Definitions,
    notes: &Mutex<Vec<Issue>>,
    entity: EntityId,
    blocks: &[Block],
) -> Result<Option<(VersionedName, CanonicalValue)>, EngineError> {
    let block = match blocks {
        [] => return Ok(None),
        [block] => block,
        _ => {
            // merge 还没落地：先显示 Hlc 最新的一个，并记下分叉。
            note(
                notes,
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
    let Some(schema) = schema_for_block(
        versions,
        defs,
        &block.header.schema_id,
        block.header.schema_version,
    )?
    else {
        return Ok(None);
    };
    Ok(Some((schema, CanonicalValue::decode(&block.payload)?)))
}

/// 解不出来的状态当作缺席，记下来但不阻断提交。
fn state_or_note(
    versions: &BTreeMap<BlockHash, String>,
    defs: &Definitions,
    notes: &Mutex<Vec<Issue>>,
    entity: EntityId,
    blocks: &[Block],
) -> Option<(VersionedName, CanonicalValue)> {
    match state_for(versions, defs, notes, entity, blocks) {
        Ok(state) => state,
        Err(error) => {
            note(
                notes,
                format!("entity {entity}"),
                format!("cannot be read: {error}"),
            );
            None
        }
    }
}
