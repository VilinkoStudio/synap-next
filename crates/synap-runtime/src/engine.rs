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
    /// Host-chosen entity ids whose deletion is refused.
    protected_pages: BTreeSet<EntityId>,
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

/// `draft.batch` 单次接受的操作上限。批量是把循环搬进运行时，
/// 不是放大单次写入；超限就拆成多批。
pub const BATCH_OP_LIMIT: usize = 256;

/// 一次批量实体读取最多接受的实体 id 数；与 surface 的契约同值。
pub const MAX_BATCH_ENTITIES: usize = 32;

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
    /// Create and optionally bind a new provider pointing at an existing or bound entity.
    Attach {
        entity: String,
        #[serde(rename = "trait")]
        trait_id: String,
        schema: Option<String>,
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
        if bind.is_some() && !matches!(op.as_str(), "construct" | "attach") {
            return Self::Invalid("only construct and attach can bind a name".into());
        }
        match op.as_str() {
            "construct" => match schema {
                Some(schema) => Self::Construct { schema, args, bind },
                None => Self::Invalid("construct needs `schema`".into()),
            },
            "attach" => match (entity, trait_id) {
                (Some(entity), Some(trait_id)) => Self::Attach {
                    entity,
                    trait_id,
                    schema,
                    args,
                    bind,
                },
                _ => Self::Invalid("attach needs `entity` and `trait`".into()),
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
            _ => Self::Invalid(format!(
                "unknown op `{op}`, want construct, attach, call or delete"
            )),
        }
    }
}

/// 回放用的已解析操作：实体 id 已固定，参数是规范字节。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "lowercase")]
enum ResolvedBatchOp {
    Attach(AttachmentStep),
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

/// 只接受明确提供该能力的构造入口。requires 看当前实例，不靠字段名猜。
fn attachment_provider<'a>(
    registry: &'a Registry,
    source: &Block,
    requested: &TraitId,
    selected: Option<&VersionedName>,
) -> Result<(&'a VersionedName, &'a crate::ConstructEntry), EngineError> {
    let subject = source.header.entity_id;
    if source.header.is_tombstone {
        return Err(EngineError::Deleted(subject));
    }
    if is_runtime_block(&source.header.schema_id) {
        return Err(EngineError::RuntimeDefinition(subject));
    }
    let mut decoded = None;
    let mut candidate = None;
    let mut alternatives = Vec::new();
    for (_, def) in registry.schemas() {
        let Some(entry) = &def.entry else { continue };
        if entry.provides.as_ref() != Some(requested) || selected.is_some_and(|id| id != &def.id) {
            continue;
        }
        if let Some(required) = &entry.requires {
            let Some(schema) = registry.sole_schema(&source.header.schema_id) else {
                continue;
            };
            if !registry.schema_traits(&schema).contains(required) {
                continue;
            }
            let payload = match &decoded {
                Some(payload) => payload,
                None => decoded.insert(CanonicalValue::decode(&source.payload)?),
            };
            if registry.extract(&schema, required, payload)?.is_none() {
                continue;
            }
        }
        if candidate.is_none() {
            candidate = Some((&def.id, entry));
        } else {
            alternatives.push(def.id.to_string());
        }
    }
    let Some((schema, entry)) = candidate else {
        let choice = selected.map(|s| format!(" using {s}")).unwrap_or_default();
        return Err(PluginError::manifest(format!(
            "no eligible attachment provider for {requested} on {subject}{choice}; check entry.provides and entry.requires"
        )).into());
    };
    if !alternatives.is_empty() {
        alternatives.push(schema.to_string());
        alternatives.sort();
        return Err(PluginError::manifest(format!(
            "multiple attachment providers for {requested}; specify schema: {}",
            alternatives.join(", ")
        ))
        .into());
    }
    Ok((schema, entry))
}

/// 构造与校验都在提交之前。调用方不能覆盖指向；构造器也不能把关系指向别处。
fn build_attachment_block<'a>(
    registry: &'a Registry,
    source: &Block,
    entity: EntityId,
    requested: &TraitId,
    selected: Option<&VersionedName>,
    args: CanonicalValue,
    now: Hlc,
) -> Result<(Block, &'a VersionedName), EngineError> {
    let (schema, entry) = attachment_provider(registry, source, requested, selected)?;
    let mut fields = match args {
        CanonicalValue::Map(fields) => fields,
        CanonicalValue::Null => BTreeMap::new(),
        _ => return Err(PluginError::manifest("attach args must be an object").into()),
    };
    let subject = source.header.entity_id;
    if fields
        .insert(entry.subject.clone(), CanonicalValue::Ref(subject))
        .is_some()
    {
        return Err(PluginError::manifest(format!(
            "attach binds {} from entity; omit it from args",
            entry.subject
        ))
        .into());
    }
    let payload = registry.construct_at(schema, &CanonicalValue::Map(fields), now)?;
    let relation = registry.extract(schema, &crate::registry::attached_to(), &payload)?;
    if relation.as_ref().and_then(|value| value.get("subject"))
        != Some(&CanonicalValue::Ref(subject))
    {
        return Err(PluginError::manifest(format!("{schema} did not attach to {subject}")).into());
    }
    if registry.extract(schema, requested, &payload)?.is_none() {
        return Err(PluginError::manifest(format!("{schema} did not provide {requested}")).into());
    }
    Ok((
        genesis_block(registry, entity, schema, payload, now)?,
        schema,
    ))
}

/// 原生挂载与批量挂载共用一份重放记录，锁定实际选中的提供者和新 ID。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AttachmentStep {
    subject: String,
    entity: String,
    trait_id: String,
    schema: String,
    args_hex: String,
}

impl AttachmentStep {
    fn new(
        subject: EntityId,
        entity: EntityId,
        trait_id: &TraitId,
        schema: &VersionedName,
        args_hex: String,
    ) -> Self {
        Self {
            subject: subject.to_string(),
            entity: entity.to_string(),
            trait_id: trait_id.to_string(),
            schema: schema.to_string(),
            args_hex,
        }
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
    genesis_block(registry, entity, schema, payload, now)
}

fn genesis_block(
    registry: &Registry,
    entity: EntityId,
    schema: &VersionedName,
    payload: CanonicalValue,
    now: Hlc,
) -> Result<Block, EngineError> {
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

/// 旧版本记录的显式升级：头块修订或任一组件分区不是当前这一条时，
/// 先按当前定义跑一次确定性的 `upgrade`。这是写路径唯一允许跨版本的地方。
///
/// `Ok(None)` 表示头块已经是最新定义，调用方直接用原 payload。
/// `Ok(Some(payload))` 是升级后的记录，调用方要先提交迁移块再用它写。
/// 升级失败、升级结果仍不可解码或分区仍落后时返回 [`EngineError::MigrationRequired`]：
/// 调用方不得写任何块，旧 head 与原因原样保留。
fn migrated_payload(
    registry: &Registry,
    schema: &VersionedName,
    head_version: BlockHash,
    payload: &CanonicalValue,
) -> Result<Option<CanonicalValue>, EngineError> {
    let target = registry
        .schema_revision(schema)
        .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
    if head_version == target && registry.partitions_current(schema, payload) {
        return Ok(None);
    }
    let upgraded =
        registry
            .upgrade(schema, payload)
            .map_err(|error| EngineError::MigrationRequired {
                schema: schema.to_string(),
                reason: error.to_string(),
            })?;
    if !registry.partitions_current(schema, &upgraded) {
        return Err(EngineError::MigrationRequired {
            schema: schema.to_string(),
            reason: "upgrade left a component partition on an older revision".to_owned(),
        });
    }
    if let Some(error) = Engine::unreadable(registry, schema, &upgraded) {
        return Err(EngineError::MigrationRequired {
            schema: schema.to_string(),
            reason: error,
        });
    }
    Ok(Some(upgraded))
}

/// 一条实体记录的迁移块。时间戳沿用父块（旧 head），不用本地时钟：
/// 相同父块和目标定义在任何本地时钟下都得到同一个块。
fn migration_block(
    registry: &Registry,
    head_hash: BlockHash,
    head: &Block,
    schema: &VersionedName,
    payload: &CanonicalValue,
) -> Result<Block, EngineError> {
    let version = registry
        .schema_revision(schema)
        .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
    Ok(Block {
        header: BlockHeader {
            entity_id: head.header.entity_id,
            parents: vec![head_hash],
            schema_id: head.header.schema_id.clone(),
            schema_version: version,
            hlc: head.header.hlc,
            author: None,
            is_tombstone: false,
        },
        payload: payload.encode(),
    })
}

/// 按当前头块算出一次 Trait 调用的块：版本不符时先补一条确定性迁移块，再写。
/// 不落盘。
#[allow(clippy::too_many_arguments)]
fn build_call_blocks(
    registry: &Registry,
    entity: EntityId,
    head_hash: BlockHash,
    head: &Block,
    trait_id: &TraitId,
    method: &str,
    args: &CanonicalValue,
    now: Hlc,
) -> Result<Vec<Block>, EngineError> {
    if head.header.is_tombstone {
        return Err(EngineError::Deleted(entity));
    }
    let schema = registry
        .sole_schema(&head.header.schema_id)
        .ok_or_else(|| EngineError::UnknownSchema(head.header.schema_id.to_string()))?;
    let old = CanonicalValue::decode(&head.payload)?;
    let (parent, payload, migration) =
        match migrated_payload(registry, &schema, head.header.schema_version, &old)? {
            Some(upgraded) => {
                let block = migration_block(registry, head_hash, head, &schema, &upgraded)?;
                let hash = block.hash().map_err(EngineError::Codec)?;
                (hash, upgraded, Some(block))
            }
            None => (head_hash, old, None),
        };
    let new = registry.call_at(&schema, trait_id, method, &payload, args, now)?;
    let version = registry
        .schema_revision(&schema)
        .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
    let mut blocks = Vec::with_capacity(2);
    blocks.extend(migration);
    blocks.push(Block {
        header: BlockHeader {
            entity_id: entity,
            parents: vec![parent],
            schema_id: head.header.schema_id.clone(),
            schema_version: version,
            hlc: now,
            author: None,
            is_tombstone: false,
        },
        payload: new.encode(),
    });
    Ok(blocks)
}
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

        let pool = Arc::new(Pool::new(registry.definitions_arc(), workers)?);
        let issues = Arc::new(Mutex::new(issues));
        let mut engine = Self {
            volume,
            registry,
            plugins,
            versions,
            clock,
            startup_plugins: BTreeSet::new(),
            protected_pages: BTreeSet::new(),
            pool: Arc::clone(&pool),
            issues: Arc::clone(&issues),
        };
        // 登记 main 的默认驱动：只给不经过 Engine 的直连提交（同步收帧等）兜底。
        engine
            .volume
            .set_driver(Some(Arc::new(EngineDriver::new(&engine))))?;
        // 回填：库里已有的数据（驱动注册之前落盘的）在这里一次性追上投影；
        // 已经追上的话就是一次空转，不写新根。
        let target = engine.main_target();
        target.commit(&engine.volume, None, CommitBatch::default())?;
        // 收件箱：每个源码开草稿、装、应用。失败记 issue，main 的 defs 不动。
        engine.accept_sources(sources);
        Ok(engine)
    }

    /// Protect host-chosen entity ids from deletion while leaving ordinary
    /// writes (rename, hide, restore) available. Intended for startup use.
    pub fn protect_pages(&mut self, pages: impl IntoIterator<Item = EntityId>) {
        self.protected_pages.extend(pages);
    }

    /// Entity ids whose deletion this engine currently refuses.
    pub fn protected_pages(&self) -> &BTreeSet<EntityId> {
        &self.protected_pages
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
        namespace_in(&self.registry, name)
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
        self.insert_new(entity, schema, args, now)?;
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
                deps: self.draft_definition_dep(draft)?,
            },
            now_ms: now_ms(),
        };
        let result = self.insert_with(&registry, &root, entity, schema, args, Some(step));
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
                Vec::new(),
            )?;
        }
        result.map(|()| entity)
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
        let Some(draft) = draft else {
            let expected = self.volume.root(MAIN_ROOT)?;
            let (_, source) = head_block(&self.volume, MAIN_ROOT, subject)?;
            let (block, _) = build_attachment_block(
                &self.registry,
                &source,
                entity,
                trait_id,
                schema,
                args,
                self.clock.next(),
            )?;
            self.main_target().commit(
                self.volume(),
                expected,
                CommitBatch::of_blocks(vec![block]),
            )?;
            return Ok(entity);
        };
        let root = Volume::draft_root_name(draft);
        self.check_draft_root(&root)?;
        let expected = self.volume.root(&root)?;
        let registry = self.registry_at(&root)?;
        let result = (|| {
            let (_, source) = head_block(&self.volume, &root, subject)?;
            let args_hex = hex_bytes(&args.encode());
            let (block, provider) = build_attachment_block(
                &registry,
                &source,
                entity,
                trait_id,
                schema,
                args,
                self.clock.next(),
            )?;
            let action = AttachmentStep::new(subject, entity, trait_id, provider, args_hex);
            let step = DraftStepCommit {
                draft: draft.to_owned(),
                step: DraftStep {
                    tool: "attach".into(),
                    args: json!(action),
                    ok: true,
                    error: None,
                    created: vec![entity.to_string()],
                    reads: vec![subject.to_string()],
                    writes: vec![entity.to_string()],
                    queries: Vec::new(),
                    root_after: None,
                    deps: self.draft_definition_dep(draft)?,
                },
                now_ms: now_ms(),
            };
            self.commit_target(&root, &registry)?.commit_step(
                self.volume(),
                expected,
                CommitBatch::of_blocks(vec![block]),
                step,
            )?;
            Ok(())
        })();
        if result.is_err() {
            self.record_step(
                draft,
                "attach",
                json!({"subject": subject.to_string(), "trait_id": trait_id.to_string()}),
                &result,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )?;
        }
        result.map(|()| entity)
    }

    fn replay_attachment(
        &mut self,
        root: &str,
        registry: &Registry,
        action: &AttachmentStep,
    ) -> Result<(), EngineError> {
        let subject = action.subject.parse::<EntityId>()?;
        let (_, source) = head_block(&self.volume, root, subject)?;
        let (block, _) = build_attachment_block(
            registry,
            &source,
            action.entity.parse::<EntityId>()?,
            &crate::types::parse_trait(&action.trait_id)?,
            Some(&VersionedName::parse(&action.schema)?),
            CanonicalValue::decode(&unhex(&action.args_hex)?)?,
            self.clock.next(),
        )?;
        self.commit_target(root, registry)?.commit(
            self.volume(),
            None,
            CommitBatch::of_blocks(vec![block]),
        )?;
        Ok(())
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
                deps: self.draft_definition_dep(draft)?,
            },
            now_ms: now_ms(),
        };
        let result = self.write_with(&registry, &root, entity, trait_id, method, args, Some(step));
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
                Vec::new(),
            )?;
        }
        result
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
        let schema = self
            .registry
            .sole_schema(&head.header.schema_id)
            .ok_or_else(|| EngineError::UnknownSchema(head.header.schema_id.to_string()))?;
        let old = CanonicalValue::decode(&head.payload)?;
        let Some(upgraded) =
            migrated_payload(&self.registry, &schema, head.header.schema_version, &old)?
        else {
            return Ok(None);
        };
        let block = migration_block(&self.registry, head_hash, &head, &schema, &upgraded)?;
        let hash = block.hash().map_err(EngineError::Codec)?;
        self.main_target()
            .commit(self.volume(), None, CommitBatch::of_blocks(vec![block]))?;
        Ok(Some(hash))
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
            deps: self.draft_definition_dep(draft)?,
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
        let draft_registry = if root == MAIN_ROOT {
            None
        } else {
            Some(self.registry_at(root)?)
        };
        let target = match &draft_registry {
            Some(registry) => self.commit_target(root, registry)?,
            None => self.main_target(),
        };
        match step {
            Some(step) => target.commit_step(self.volume(), expected, batch, step)?,
            None => target.commit(self.volume(), expected, batch)?,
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
        if self.protected_pages.contains(&entity) {
            return Err(EngineError::Protected(entity));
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
        let registry = self.registry_at(&root)?;
        let outcome = self.execute_batch(draft, &root, &registry, &ops);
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
            let bind = match op {
                BatchOp::Construct { bind, .. } | BatchOp::Attach { bind, .. } => bind.as_ref(),
                _ => None,
            };
            if let Some(name) = bind {
                if name.is_empty() {
                    return Err(at("empty bind name".into()));
                }
                if bound.contains_key(name) {
                    return Err(at(format!("duplicate bind name `{name}`")));
                }
            }
            let (entity, op_blocks, action) = match op {
                BatchOp::Construct { schema, args, .. } => {
                    let schema = VersionedName::parse(schema).map_err(|err| at(err.to_string()))?;
                    let args =
                        crate::text::from_json(&resolve_batch_refs(args, &bound).map_err(at)?)
                            .map_err(at)?;
                    let entity = EntityId::new();
                    let block =
                        build_construct_block(registry, entity, &schema, &args, self.clock.next())
                            .map_err(|err| (index, err))?;
                    (
                        entity,
                        vec![block],
                        ResolvedBatchOp::Construct {
                            schema: schema.to_string(),
                            entity: entity.to_string(),
                            args_hex: hex_bytes(&args.encode()),
                        },
                    )
                }
                BatchOp::Attach {
                    entity: target,
                    trait_id,
                    schema,
                    args,
                    ..
                } => {
                    let subject = resolve(target)?;
                    let (_, source) = current_head(subject)?;
                    let requested =
                        crate::types::parse_trait(trait_id).map_err(|err| at(err.to_string()))?;
                    let provider = schema
                        .as_deref()
                        .map(VersionedName::parse)
                        .transpose()
                        .map_err(|err| at(err.to_string()))?;
                    let args =
                        crate::text::from_json(&resolve_batch_refs(args, &bound).map_err(at)?)
                            .map_err(at)?;
                    let args_hex = hex_bytes(&args.encode());
                    let entity = EntityId::new();
                    let (block, chosen) = build_attachment_block(
                        registry,
                        &source,
                        entity,
                        &requested,
                        provider.as_ref(),
                        args,
                        self.clock.next(),
                    )
                    .map_err(|err| (index, err))?;
                    reads.push(subject.to_string());
                    let action = AttachmentStep::new(subject, entity, &requested, chosen, args_hex);
                    (entity, vec![block], ResolvedBatchOp::Attach(action))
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
                    let blocks = build_call_blocks(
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
                        blocks,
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
                        vec![self.tombstone(hash, &head).map_err(|err| (index, err))?],
                        ResolvedBatchOp::Delete {
                            entity: entity.to_string(),
                        },
                    )
                }
                BatchOp::Invalid(message) => return Err(at(message.clone())),
            };
            if let Some(name) = bind {
                bound.insert(name.clone(), entity);
            }
            if matches!(op, BatchOp::Construct { .. } | BatchOp::Attach { .. }) {
                created.push(entity.to_string());
            }
            // 一次调用可能带一条迁移块；批内后续操作要接在最后一块上。
            for block in op_blocks {
                let hash = block
                    .hash()
                    .map_err(|err| (index, EngineError::Codec(err)))?;
                pending.insert(entity, (hash, block.clone()));
                blocks.push(block);
            }
            resolved.push(action);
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
                deps: self
                    .draft_definition_dep(draft)
                    .map_err(|err| (ops.len(), err))?,
            },
            now_ms: now_ms(),
        };
        let target = self
            .commit_target(root, registry)
            .map_err(|err| (ops.len(), err))?;
        target
            .commit_step(self.volume(), None, CommitBatch::of_blocks(blocks), step)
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
                ResolvedBatchOp::Attach(action) => {
                    self.replay_attachment(root, &registry, action)?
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
        if self.protected_pages.is_empty() {
            return Ok(());
        }
        let draft = self.volume.view(draft_root)?;
        let main = self.volume.view(MAIN_ROOT)?;
        for &entity in &self.protected_pages {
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
            self.insert_new(entity, schema, args, genesis)?;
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
        let (parent, head) = head_block(&self.volume, MAIN_ROOT, entity)?;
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
            let payload = self.registry.construct_at(schema, args, head.header.hlc)?;
            migration_block(&self.registry, parent, &head, schema, &payload)?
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

    fn insert_new(
        &mut self,
        entity: EntityId,
        schema: &VersionedName,
        args: &CanonicalValue,
        now: Hlc,
    ) -> Result<(), EngineError> {
        let block = build_construct_block(&self.registry, entity, schema, args, now)?;
        self.main_target()
            .commit(self.volume(), None, CommitBatch::of_blocks(vec![block]))?;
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
        let now = self.clock.after(&[head.header.hlc]);
        let blocks = build_call_blocks(
            &self.registry,
            entity,
            head_hash,
            &head,
            trait_id,
            method,
            args,
            now,
        )?;
        self.main_target()
            .commit(self.volume(), None, CommitBatch::of_blocks(blocks))?;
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
        let registry = draft_registry.as_ref().unwrap_or_else(|| self.registry());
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
            "attach" => {
                let action = serde_json::from_value(args.clone())
                    .map_err(|err| EngineError::Draft(format!("cannot replay attach: {err}")))?;
                let registry = self.registry_at(root)?;
                self.replay_attachment(root, &registry, &action)
            }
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
                let entity = args["entity"]
                    .as_str()
                    .unwrap_or("")
                    .parse::<EntityId>()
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
                    let block = Block::from_canonical_bytes(&bytes)?;
                    if block.header.is_tombstone
                        && self.protected_pages.contains(&block.header.entity_id)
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
            if self.source_already_current(plugin) {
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
        let target = self.commit_target(root, registry)?;
        match step {
            Some(step) => {
                target.commit_step(self.volume(), None, batch, step)?;
            }
            None => {
                target.commit(self.volume(), None, batch)?;
            }
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "写入一次调用的参数就是这些，与 build_call_blocks 同形"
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
        let blocks = build_call_blocks(
            registry, entity, head_hash, &head, trait_id, method, args, now,
        )?;
        let batch = CommitBatch::of_blocks(blocks);
        let target = self.commit_target(root, registry)?;
        match step {
            Some(step) => {
                target.commit_step(self.volume(), None, batch, step)?;
            }
            None => {
                target.commit(self.volume(), None, batch)?;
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
            let report =
                self.main_target()
                    .commit(self.volume(), None, CommitBatch { blocks, defs })?;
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
            match migrated_payload(registry, &schema, head.header.schema_version, &old) {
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
                    blocks.push(migration_block(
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

    pub(crate) fn registry_at(&self, root: &str) -> Result<Registry, EngineError> {
        self.registry_in(self.volume.view(root)?.record())
    }

    /// 按一份根记录上的定义建注册表。块表是全局的，视图只用来取定义块。
    pub(crate) fn registry_in(
        &self,
        record: &synap_store::RootRecord,
    ) -> Result<Registry, EngineError> {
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
        Ok(registry)
    }

    /// main 上的提交目标：用引擎当前的注册表和池。
    pub(crate) fn main_target(&self) -> CommitTarget<'_> {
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
        Ok(CommitTarget {
            root,
            driver: self.driver_for_registry(root, registry)?,
        })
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

    /// 用 `registry` 的定义和 `root` 上的块建一个投影驱动，不登记到卷上。
    fn driver_for_registry(
        &self,
        root: &str,
        registry: &Registry,
    ) -> Result<EngineDriver, EngineError> {
        let mut versions = BTreeMap::new();
        for plugin in registry.definitions().plugins() {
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
    notes: Arc<Mutex<Vec<Issue>>>,
}

impl EngineDriver {
    pub(crate) fn new(engine: &Engine) -> Self {
        Self {
            pool: Arc::clone(&engine.pool),
            defs: engine.registry.definitions_arc(),
            versions: engine.versions.clone(),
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
    fn namespaces(&self) -> BTreeSet<ProjNamespace> {
        let mut set: BTreeSet<_> = self
            .defs
            .projections
            .iter()
            .flat_map(Stage::namespaces)
            .cloned()
            .collect();
        set.extend([sys_timeline_namespace(), sys_backlinks_namespace()]);
        set
    }

    fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
        let mut writes = Vec::new();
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
    fn build_source(
        &self,
        stage: &Stage,
        states: &[synap_store::EntityState],
    ) -> Result<Delta, StoreError> {
        let slot = stage.slot;
        let mut jobs = Vec::with_capacity(states.len());
        for state in states {
            let entity = state.entity;
            let head = head_state(
                &self.versions,
                &self.defs,
                &self.notes,
                entity,
                &state.blocks,
            );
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
            let state = |blocks: &[Block]| {
                head_state(&self.versions, &self.defs, &self.notes, entity, blocks)
            };
            let before = state(&unit.before);
            let after = state(&unit.after);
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

/// 头块解成投影输入。墓碑和不带 Schema 修订的运行时块按缺席算；其余实体读不出
/// Schema 或 payload 就是 [`HeadState::Unknown`]——不能当成“旧行是空集”。
fn head_state(
    versions: &BTreeMap<BlockHash, String>,
    defs: &Definitions,
    notes: &Mutex<Vec<Issue>>,
    entity: EntityId,
    blocks: &[Block],
) -> HeadState {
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
    match state_for(versions, defs, notes, entity, blocks) {
        Ok(Some((schema, payload))) => HeadState::Known(schema, payload),
        Ok(None) => HeadState::Unknown(format!(
            "schema `{}` revision is unknown",
            block.header.schema_id
        )),
        Err(error) => HeadState::Unknown(error.to_string()),
    }
}
