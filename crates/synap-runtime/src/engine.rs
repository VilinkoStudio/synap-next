//! 把类型系统接到 store 上：插件块、实体写入、一轮投影。
//!
//! 这一层不实现 merge/upgrade/冲突；单实体出现多个 Head 时，读取侧先按 Hlc 取最新的一个
//! 并记一条 [`Issue`]，写入侧报错。
//!
//! 错误按范围隔离：坏插件只停用它自己，坏实体只让它在投影里缺席，
//! 都记成 [`Issue`]；库本身永远能打开。
//! store 的 `ProjectionDriver` 仍然不登记——Engine 在每次写入后自己算一轮，
//! 这样 Lua 状态不需要跨线程，也不会有 `ingest -> driver -> Lua` 的回环。

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use synap_core::{
    Block, BlockHash, BlockHeader, CanonicalValue, EntityId, Hlc, IndexKey, LocalSeq,
    ProjNamespace, SchemaId, TraitId,
};
use synap_store::{NamespaceWrite, ProjChange, StoreError, Volume};

use crate::error::PluginError;
use crate::plugin::{Plugin, HOST_API};
use crate::pool::{Pool, PoolError};
use crate::registry::{ProjectionMeta, Registry};
use crate::revision::{self, DefKey, DefinitionRecord};
use crate::types::VersionedName;

type Row = (IndexKey, Vec<u8>);

/// 一个等待升到当前版本的实体。
struct MigrationJob {
    entity: EntityId,
    heads: Vec<BlockHash>,
    head: Block,
    schema: VersionedName,
    target: BlockHash,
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
    /// 投影名不存在。
    #[error("projection `{0}` is unknown")]
    UnknownProjection(String),
    /// 投影检查点超过了库的 tip。
    #[error("projection `{name}` is ahead of the vault")]
    ProjectionAhead {
        /// 投影名。
        name: String,
    },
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

fn now_ms() -> u64 {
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
    clock: Clock,
    pool: Pool,
    issues: Mutex<Vec<Issue>>,
    /// 上一次打开时自动迁移的结果；没有迁移就是 null。
    migration: serde_json::Value,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("plugins", &self.plugins)
            .finish_non_exhaustive()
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
        let mut versions: BTreeMap<BlockHash, String> = BTreeMap::new();
        // 每个定义身份的最新一条，按本机到达顺序。磁盘上的源码再盖过来。
        let mut stored: BTreeMap<DefKey, (LocalSeq, DefinitionRecord)> = BTreeMap::new();
        let mut installed: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        // 冲突时先到的留下。标准库在加入前被排到最前，其余保持这个顺序。
        let mut order: Vec<String> = Vec::new();

        // 1. 定义块是真相。旧的 sys/plugin 块不再当版本。顺带把时钟追到库里最新的块。
        {
            let snapshot = volume.snapshot()?;
            for arrival in snapshot.since(LocalSeq::ZERO)? {
                let (seq, hash) = arrival?;
                let Some(block) = snapshot.block(&hash)? else {
                    continue;
                };
                // 定义块不在时间轴上（旧库里的还带着哈希派生的时间戳），不能推时钟。
                let is_definition = block.header.schema_id.as_str() == "sys/definition";
                if !is_definition {
                    clock.observe(block.header.hlc);
                }
                if block.header.is_tombstone
                    || !is_definition
                    || !block.header.schema_version.is_zero()
                {
                    continue;
                }
                let record = match DefinitionRecord::decode(&block.payload) {
                    Ok(record) => record,
                    Err(error) => {
                        issues.push(Issue {
                            subject: format!("definition block {hash}"),
                            message: format!("cannot be loaded: {error}"),
                        });
                        continue;
                    }
                };
                if let Some(name) = record.schema_name() {
                    let _ = name;
                    versions.insert(
                        BlockHash::from_bytes(record.revision()),
                        record.owner().to_owned(),
                    );
                }
                let key = record.key().clone();
                if stored.get(&key).is_none_or(|(previous, _)| seq > *previous) {
                    stored.insert(key, (seq, record));
                }
            }
        }
        let mut by_owner: BTreeMap<String, Vec<DefinitionRecord>> = BTreeMap::new();
        for (_, record) in stored.values() {
            by_owner
                .entry(record.owner().to_owned())
                .or_default()
                .push(record.clone());
        }
        let mut owners: Vec<(LocalSeq, &String, &Vec<DefinitionRecord>)> = Vec::new();
        for (owner, records) in &by_owner {
            let seq = records
                .iter()
                .filter_map(|record| stored.get(record.key()).map(|(seq, _)| *seq))
                .min()
                .unwrap_or(LocalSeq::ZERO);
            owners.push((seq, owner, records));
        }
        owners.sort_by_key(|(seq, owner, _)| (*seq, owner.as_str()));
        for (_, owner, records) in owners {
            installed.insert(
                owner.clone(),
                revision::synthesize(owner, HOST_API, records).into_bytes(),
            );
            order.push(owner.clone());
        }

        // 2. 本次提供的源码是安装包。拆成定义后，同号不兼容就留下库里的旧定义。
        for source in sources {
            let candidate = match Plugin::load(source) {
                Ok(candidate) => candidate,
                Err(error) => {
                    issues.push(Issue {
                        subject: "plugin source".to_owned(),
                        message: format!("cannot be loaded: {error}"),
                    });
                    continue;
                }
            };
            if let Some(message) = incompatible(&stored, &candidate) {
                issues.push(Issue {
                    subject: format!("plugin {}", candidate.id()),
                    message,
                });
                continue;
            }
            let id = candidate.id().to_owned();
            if !order.iter().any(|seen| seen == &id) {
                order.push(id.clone());
            }
            installed.insert(id, source.to_vec());
        }

        // 3. 逐个加入插件：标准库先来，其余按出现顺序。冲突的那个被停用，库照常打开。
        order.sort_by_key(|id| id != crate::plugin::STD_PLUGIN);
        let mut accepted: Vec<Plugin> = Vec::new();
        let mut plugins: BTreeMap<String, BlockHash> = BTreeMap::new();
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
                    for record in plugin.records() {
                        volume.ingest(&revision::definition_block(record))?;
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
        let registry = Registry::from_plugins(accepted)?;

        let pool = Pool::new(registry.definitions_arc(), workers)?;
        let mut engine = Self {
            volume,
            registry,
            plugins,
            versions,
            clock,
            pool,
            issues: Mutex::new(issues),
            migration: serde_json::Value::Null,
        };
        engine.migrate()?;
        engine.catch_up()?;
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
        if let Ok(mut issues) = self.issues.lock() {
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

    /// 写入已经落盘之后追平投影。追平失败不让这次写入看起来失败，只记下来。
    fn settle(&self) {
        if let Err(error) = self.catch_up() {
            self.note(
                "projections".to_owned(),
                format!("catch-up failed: {error}"),
            );
        }
    }

    pub(crate) fn settle_public(&self) {
        self.settle();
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
        let meta = self
            .registry
            .projection_metas()
            .into_iter()
            .find(|meta| meta.name == name)?;
        self.plugins.get(&meta.plugin_id)?;
        Some(namespace_for(self.registry.definitions(), &meta))
    }

    /// 构造一条新实体并落盘，随后追平投影。
    pub fn create(
        &mut self,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<EntityId, EngineError> {
        // 构造器只能从 `ctx.now` 读时间；它和块头用同一个戳。
        let now = self.clock.next();
        let payload = self.registry.construct_at(schema, args, now)?;
        let version = self
            .registry
            .schema_revision(schema)
            .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
        let entity = EntityId::new();
        let block = Block {
            header: BlockHeader {
                entity_id: entity,
                parents: Vec::new(),
                schema_id: schema.name.clone(),
                schema_version: version,
                hlc: now,
                is_tombstone: false,
            },
            payload: payload.encode(),
        };
        self.volume.ingest(&block)?;
        self.settle();
        Ok(entity)
    }

    /// 调一个 Trait 写方法，追加一个块，随后追平投影。
    pub fn write(
        &mut self,
        entity: EntityId,
        trait_id: &TraitId,
        method: &str,
        args: &CanonicalValue,
    ) -> Result<(), EngineError> {
        let snapshot = self.volume.snapshot()?;
        let heads = snapshot.heads(&entity)?;
        let head = match heads.as_slice() {
            [] => return Err(EngineError::EntityNotFound(entity)),
            [head] => snapshot
                .block(head)?
                .ok_or(EngineError::EntityNotFound(entity))?,
            _ => {
                return Err(EngineError::MultipleHeads {
                    entity,
                    heads: heads.len(),
                });
            }
        };
        drop(snapshot);

        let schema = self
            .schema_for_block(&head.header.schema_id, head.header.schema_version)?
            .ok_or_else(|| EngineError::UnknownSchema(head.header.schema_id.to_string()))?;
        if head.header.is_tombstone {
            return Err(EngineError::EntityNotFound(entity));
        }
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
                parents: heads.clone(),
                schema_id: head.header.schema_id.clone(),
                schema_version: version,
                hlc: now,
                is_tombstone: false,
            },
            payload: new.encode(),
        };
        self.volume.ingest(&block)?;
        self.settle();
        Ok(())
    }

    /// 把所有投影追到当前 tip。已追平的直接跳过。
    ///
    /// 行计算交给 worker 池；主线程只做快照解码、diff 和提交。
    pub fn catch_up(&self) -> Result<(), EngineError> {
        let metas = self.registry.projection_metas();
        if metas.is_empty() {
            return Ok(());
        }
        let mut writes = Vec::new();
        {
            let snapshot = self.volume.snapshot()?;
            let tip = snapshot.tip()?;
            for meta in &metas {
                if !self.plugins.contains_key(&meta.plugin_id) {
                    continue;
                }
                let namespace = namespace_for(self.registry.definitions(), meta);
                let checkpoint = snapshot.projection_checkpoint(&namespace)?;
                if checkpoint > tip {
                    return Err(EngineError::ProjectionAhead {
                        name: meta.name.clone(),
                    });
                }
                if checkpoint == tip {
                    continue;
                }

                let mut jobs = Vec::new();
                let mut entities = Vec::new();
                {
                    let world = snapshot.world(checkpoint, tip)?;
                    for unit in world.changed() {
                        let unit = unit?;
                        // 读不出来的状态当作缺席。代码和数据都确定，所以同一个状态
                        // 每次都缺席，before/after 的 diff 仍然自洽。
                        let before = self.state_or_note(unit.entity, &unit.before);
                        let after = self.state_or_note(unit.entity, &unit.after);
                        if before.is_none() && after.is_none() {
                            continue;
                        }
                        let meta = meta.clone();
                        let entity = unit.entity;
                        jobs.push(move |registry: &Registry| -> Result<(Option<Row>, Option<Row>), String> {
                            let row = |state: &Option<(VersionedName, CanonicalValue)>| match state {
                                Some((schema, payload)) => registry
                                    .projection_row(&meta, entity, schema, payload)
                                    .map_err(|error| error.to_string()),
                                None => Ok(None),
                            };
                            // before 出错时它当初也没写进索引（同一份代码、同一份数据），按缺席处理；
                            // after 出错要报出来，由主线程记成这个实体的问题。
                            let before = row(&before).unwrap_or(None);
                            let after = row(&after)?;
                            Ok((before, after))
                        });
                        entities.push(entity);
                    }
                }

                let mut ops = Vec::new();
                for (result, entity) in self.pool.run_many(jobs).into_iter().zip(entities) {
                    match result.map_err(EngineError::Pool)? {
                        Ok((before, after)) => diff(before, after, &mut ops),
                        Err(message) => {
                            self.note(
                                format!("entity {entity}"),
                                format!("left out of projection `{}`: {message}", meta.name),
                            );
                        }
                    }
                }
                writes.push(NamespaceWrite {
                    namespace,
                    from: checkpoint,
                    to: tip,
                    ops,
                });
            }
        }
        if !writes.is_empty() {
            self.volume.commit_round(&writes)?;
        }
        Ok(())
    }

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
                self.note(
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
        let Some(schema) =
            self.schema_for_block(&block.header.schema_id, block.header.schema_version)?
        else {
            return Ok(None);
        };
        Ok(Some((schema, CanonicalValue::decode(&block.payload)?)))
    }

    fn state_or_note(
        &self,
        entity: EntityId,
        blocks: &[Block],
    ) -> Option<(VersionedName, CanonicalValue)> {
        match self.state_for(entity, blocks) {
            Ok(state) => state,
            Err(error) => {
                self.note(
                    format!("entity {entity}"),
                    format!("cannot be read: {error}"),
                );
                None
            }
        }
    }

    /// 上一次打开时自动迁移的报告。
    pub fn migration(&self) -> &serde_json::Value {
        &self.migration
    }

    /// 找出所有需要升到当前插件版本的实体。只读，不写块。
    fn migration_jobs(&self) -> Result<(Vec<MigrationJob>, Vec<serde_json::Value>), EngineError> {
        let snapshot = self.volume.snapshot()?;
        let mut jobs = Vec::new();
        let mut failed = Vec::new();
        for entity in snapshot.entities()? {
            let heads = snapshot.heads(&entity)?;
            if heads.is_empty() {
                continue;
            }
            let mut fail = |reason: String| {
                failed.push(json!({ "entity": entity.to_string(), "reason": reason }));
            };
            if heads.len() != 1 {
                fail(format!(
                    "{} heads; merging is not implemented yet",
                    heads.len()
                ));
                continue;
            }
            let Some(head) = snapshot.block(&heads[0])? else {
                continue;
            };
            if head.header.is_tombstone {
                continue;
            }
            // 插件块与内核自己的实体没有业务 Schema 版本，不参与迁移。
            if head.header.schema_version.is_zero()
                || head.header.schema_id.as_str() == "sys/plugin"
                || head.header.schema_id.as_str() == "sys/definition"
            {
                continue;
            }
            let schema =
                match self.schema_for_block(&head.header.schema_id, head.header.schema_version)? {
                    Some(schema) => schema,
                    None => match self.single_schema(&head.header.schema_id) {
                        Some(schema) => schema,
                        None => {
                            fail(format!(
                                "schema version {} is unknown",
                                head.header.schema_version
                            ));
                            continue;
                        }
                    },
                };
            if self.registry.schema_plugin_id(&schema).is_none() {
                fail(format!("schema `{schema}` has no plugin"));
                continue;
            }
            let Some(target) = self.registry.schema_revision(&schema) else {
                fail(format!("schema `{schema}` has no revision"));
                continue;
            };
            let header_current = head.header.schema_version == target;
            let parts_current = CanonicalValue::decode(&head.payload)
                .is_ok_and(|payload| self.registry.partitions_current(&schema, &payload));
            if header_current && parts_current {
                continue;
            }
            jobs.push(MigrationJob {
                entity,
                heads: heads.clone(),
                head,
                schema,
                target,
            });
        }
        Ok((jobs, failed))
    }

    /// 实体记录的类型标识唯一时，按名字找到当前版本的 Schema。版本块读不出来时的兜底。
    fn single_schema(&self, id: &SchemaId) -> Option<VersionedName> {
        let mut found: Option<VersionedName> = None;
        for (_, def) in self.registry.schemas() {
            if def.id.name != *id {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(def.id.clone());
        }
        found
    }

    /// 新插件装好之后，把所有停在旧版本上的实体一次升到当前版本。
    ///
    /// 迁移块只由父块与新版本决定：`hlc` 取父块的，不读本机时钟。失败或分叉的实体留在原地，
    /// 进报告，不影响其它实体。
    fn migrate(&mut self) -> Result<(), EngineError> {
        let (jobs, mut failed) = self.migration_jobs()?;
        if jobs.is_empty() && failed.is_empty() {
            self.migration = serde_json::Value::Null;
            return Ok(());
        }
        let mut migrated = 0u64;
        let mut per_schema: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for job in jobs {
            let entry = per_schema.entry(job.schema.to_string()).or_default();
            let old = match CanonicalValue::decode(&job.head.payload) {
                Ok(old) => old,
                Err(error) => {
                    entry.1 += 1;
                    failed.push(json!({
                        "entity": job.entity.to_string(),
                        "reason": format!("payload does not decode: {error}"),
                    }));
                    continue;
                }
            };
            let upgraded = match self.registry.upgrade(&job.schema, &old) {
                Ok(payload) => payload,
                Err(error) => {
                    entry.1 += 1;
                    self.note(
                        format!("entity {}", job.entity),
                        format!("migration failed: {error}"),
                    );
                    failed.push(json!({
                        "entity": job.entity.to_string(),
                        "reason": error.to_string(),
                    }));
                    continue;
                }
            };
            let block = Block {
                header: BlockHeader {
                    entity_id: job.entity,
                    parents: job.heads.clone(),
                    schema_id: job.head.header.schema_id.clone(),
                    schema_version: job.target,
                    hlc: job.head.header.hlc,
                    is_tombstone: false,
                },
                payload: upgraded.encode(),
            };
            match self.volume.ingest(&block) {
                Ok(_) => {
                    entry.0 += 1;
                    migrated += 1;
                }
                Err(error) => {
                    entry.1 += 1;
                    self.note(
                        format!("entity {}", job.entity),
                        format!("migration block rejected: {error}"),
                    );
                    failed.push(json!({
                        "entity": job.entity.to_string(),
                        "reason": error.to_string(),
                    }));
                }
            }
        }
        self.settle();
        let schemas = per_schema
            .into_iter()
            .map(|(schema, (ok, bad))| (schema, json!({ "migrated": ok, "failed": bad })))
            .collect::<serde_json::Map<_, _>>();
        self.migration = json!({
            "migrated": migrated,
            "failed": failed,
            "schemas": schemas,
        });
        Ok(())
    }

    /// 不写块的迁移预演：装插件之前先看会发生什么。
    pub fn plan_migration(&self) -> Result<serde_json::Value, EngineError> {
        let (jobs, mut failed) = self.migration_jobs()?;
        let mut planned = 0u64;
        let mut per_schema: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for job in jobs {
            let entry = per_schema.entry(job.schema.to_string()).or_default();
            let old = match CanonicalValue::decode(&job.head.payload) {
                Ok(old) => old,
                Err(error) => {
                    entry.1 += 1;
                    failed.push(json!({
                        "entity": job.entity.to_string(),
                        "reason": format!("payload does not decode: {error}"),
                    }));
                    continue;
                }
            };
            match self.registry.upgrade(&job.schema, &old) {
                Ok(_) => {
                    entry.0 += 1;
                    planned += 1;
                }
                Err(error) => {
                    entry.1 += 1;
                    failed.push(json!({
                        "entity": job.entity.to_string(),
                        "reason": error.to_string(),
                    }));
                }
            }
        }
        let schemas = per_schema
            .into_iter()
            .map(|(schema, (ok, bad))| (schema, json!({ "would_migrate": ok, "failed": bad })))
            .collect::<serde_json::Map<_, _>>();
        Ok(json!({
            "would_migrate": planned,
            "failed": failed,
            "schemas": schemas,
        }))
    }

    /// 每个插件版本的实体数：谁还是当前版本，谁只剩旧数据。
    pub fn version_facts(&self) -> Result<Vec<serde_json::Value>, EngineError> {
        let snapshot = self.volume.snapshot()?;
        let mut counts: BTreeMap<(String, BlockHash, bool), u64> = BTreeMap::new();
        for entity in snapshot.entities()? {
            for head in snapshot.heads(&entity)? {
                let Some(block) = snapshot.block(&head)? else {
                    continue;
                };
                if block.header.schema_version.is_zero() {
                    continue;
                }
                let Some(plugin) = self.versions.get(&block.header.schema_version) else {
                    continue;
                };
                let Some(schema) =
                    self.schema_for_block(&block.header.schema_id, block.header.schema_version)?
                else {
                    continue;
                };
                let current =
                    self.registry.schema_revision(&schema) == Some(block.header.schema_version);
                *counts
                    .entry((plugin.clone(), block.header.schema_version, current))
                    .or_default() += 1;
            }
        }
        Ok(counts
            .into_iter()
            .map(|((plugin, version, current), entities)| {
                json!({
                    "plugin": plugin,
                    "version": version.to_string(),
                    "entities": entities,
                    "current": current,
                    "deprecated": !current && entities > 0,
                })
            })
            .collect())
    }

    fn schema_for_block(
        &self,
        schema_id: &SchemaId,
        version: BlockHash,
    ) -> Result<Option<VersionedName>, EngineError> {
        if version.is_zero() {
            return Ok(None);
        }
        let Some(plugin_id) = self.versions.get(&version).cloned() else {
            return Ok(None);
        };
        let mut found: Option<VersionedName> = None;
        for (plugin, def) in self.registry.schemas() {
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
}

/// 投影命名空间只覆盖这条投影自己依赖的定义。
fn namespace_for(defs: &crate::registry::Definitions, meta: &ProjectionMeta) -> ProjNamespace {
    ProjNamespace {
        proj_id: meta.name.clone(),
        def_hash: defs.projection_hash(meta),
    }
}

/// `sys/plugin` 与 `sys/definition` 是运行时自己的块，不是业务实体。
pub(crate) fn is_runtime_block(schema: &SchemaId) -> bool {
    matches!(schema.as_str(), "sys/plugin" | "sys/definition")
}

/// 同号定义的结构被改坏时，拒绝这份源码，库里的旧定义继续用。
fn incompatible(
    stored: &BTreeMap<DefKey, (LocalSeq, DefinitionRecord)>,
    candidate: &Plugin,
) -> Option<String> {
    for record in candidate.records() {
        let Some((_, previous)) = stored.get(record.key()) else {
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
