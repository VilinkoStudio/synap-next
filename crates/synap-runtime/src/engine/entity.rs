//! 实体写入规则：创建、挂载、Trait 调用、删除，各只有一份。
//!
//! main 直写、草稿单步、批量和重放都先把自己的请求解释成 [`EntityOp`]，再交给
//! [`EntityExecutor`]。这里只回答：给定定义、当前头块、身份、参数和时钟，要写哪些块、
//! 读了谁、选定了哪个提供者。写在哪个根、何时提交、日志和失败怎么记，由入口决定。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use synap_core::{Block, BlockHash, BlockHeader, CanonicalValue, EntityId, Hlc, TraitId};
use synap_store::{DeviceId, RootHash, View};

use super::{is_runtime_block, Clock, Engine, EngineError};
use crate::error::PluginError;
use crate::registry::Registry;
use crate::types::VersionedName;

/// 一项已经解释完的实体操作：身份已定，名字、能力和参数都是类型化的值。
///
/// 首次执行由入口分配新 ID，提供者可以留空让规则去选；重放把日志里记下的原样带回来。
#[derive(Debug, Clone)]
pub(super) enum EntityOp<'a> {
    Construct {
        entity: EntityId,
        schema: Cow<'a, VersionedName>,
        args: Cow<'a, CanonicalValue>,
    },
    Attach {
        entity: EntityId,
        subject: EntityId,
        trait_id: Cow<'a, TraitId>,
        provider: Option<Cow<'a, VersionedName>>,
        args: Cow<'a, CanonicalValue>,
    },
    Call {
        entity: EntityId,
        trait_id: Cow<'a, TraitId>,
        method: Cow<'a, str>,
        args: Cow<'a, CanonicalValue>,
    },
    Delete {
        entity: EntityId,
    },
}

impl<'a> EntityOp<'a> {
    pub(super) fn construct(
        entity: EntityId,
        schema: &'a VersionedName,
        args: &'a CanonicalValue,
    ) -> Self {
        Self::Construct {
            entity,
            schema: Cow::Borrowed(schema),
            args: Cow::Borrowed(args),
        }
    }

    pub(super) fn call(
        entity: EntityId,
        trait_id: &'a TraitId,
        method: &'a str,
        args: &'a CanonicalValue,
    ) -> Self {
        Self::Call {
            entity,
            trait_id: Cow::Borrowed(trait_id),
            method: Cow::Borrowed(method),
            args: Cow::Borrowed(args),
        }
    }

    /// 这项操作写的实体。挂载写的是新建的那一个，不是来源。
    pub(super) fn entity(&self) -> EntityId {
        match self {
            Self::Construct { entity, .. }
            | Self::Attach { entity, .. }
            | Self::Call { entity, .. }
            | Self::Delete { entity } => *entity,
        }
    }

    pub(super) fn creates(&self) -> bool {
        matches!(self, Self::Construct { .. } | Self::Attach { .. })
    }
}

/// 一项操作的执行结果。要提交的块、实际依赖和确定的选择都从这里取，日志不再另猜。
#[derive(Debug)]
pub(super) struct EntityChange<'r> {
    /// 同一个实体的新块，父块在前：一次调用可能先带一条迁移块。
    pub(super) blocks: Vec<Block>,
    /// 实际取过头块的实体。
    pub(super) read: Option<EntityId>,
    /// 挂载实际选中的提供者。
    pub(super) provider: Option<&'r VersionedName>,
}

/// 某个实体当前的头块。
pub(super) struct Head<'a> {
    pub(super) hash: BlockHash,
    pub(super) block: Cow<'a, Block>,
}

/// 操作看到的当前状态：一个根，盖上本次执行已经写出、还没提交的块。
///
/// 单步只用到根。批量每算完一步就 [`absorb`](Self::absorb)，后面的操作读到的就是它。
/// 重放不叠这一层：它逐项提交，新 ID 若已在根上，下一步会照实看到两个头。
pub(super) struct EntityState {
    view: View,
    written: Vec<Block>,
    /// 写过的实体 → 它最新一块的哈希，和在 `written` 里的位置。
    latest: BTreeMap<EntityId, (BlockHash, usize)>,
}

impl EntityState {
    pub(super) fn new(view: View) -> Self {
        Self {
            view,
            written: Vec::new(),
            latest: BTreeMap::new(),
        }
    }

    /// 执行开始时的那个根。
    pub(super) fn view(&self) -> &View {
        &self.view
    }

    pub(super) fn head(&self, entity: EntityId) -> Result<Head<'_>, EngineError> {
        if let Some(&(hash, index)) = self.latest.get(&entity) {
            return Ok(Head {
                hash,
                block: Cow::Borrowed(&self.written[index]),
            });
        }
        let (hash, block) = live_head(&self.view, entity)?;
        Ok(Head {
            hash,
            block: Cow::Owned(block),
        })
    }

    /// 收下一项操作的块，归这份状态所有。只有最后一块会再被读到。
    pub(super) fn absorb(&mut self, blocks: Vec<Block>) -> Result<(), EngineError> {
        let Some(last) = blocks.last() else {
            return Ok(());
        };
        let (entity, hash) = (last.header.entity_id, last.hash()?);
        self.written.extend(blocks);
        self.latest.insert(entity, (hash, self.written.len() - 1));
        Ok(())
    }

    /// 交出全部新块，连同它们所依据的根。读事务到此为止，不跨过提交。
    pub(super) fn finish(self) -> (RootHash, Vec<Block>) {
        (self.view.root(), self.written)
    }
}

/// 根上唯一的、还活着的头块。
pub(super) fn live_head(view: &View, entity: EntityId) -> Result<(BlockHash, Block), EngineError> {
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

/// 执行实体操作的人：时钟、署名和删除保护跟着引擎走，不随入口变。
pub(super) struct EntityExecutor {
    clock: Clock,
    device: DeviceId,
    /// Host-chosen entity ids whose deletion is refused.
    protected: BTreeSet<EntityId>,
}

impl EntityExecutor {
    pub(super) fn new(clock: Clock, device: DeviceId) -> Self {
        Self {
            clock,
            device,
            protected: BTreeSet::new(),
        }
    }

    pub(super) fn protect(&mut self, entities: impl IntoIterator<Item = EntityId>) {
        self.protected.extend(entities);
    }

    pub(super) fn protected(&self) -> &BTreeSet<EntityId> {
        &self.protected
    }

    pub(super) fn after(&mut self, parents: &[Hlc]) -> Hlc {
        self.clock.after(parents)
    }

    /// 四种操作唯一的执行入口。只算不提交；出错时没有任何块。
    ///
    /// 新实体取新时钟，后继块的时间一定在它的父块之后。
    pub(super) fn run<'r>(
        &mut self,
        registry: &'r Registry,
        state: &EntityState,
        op: &EntityOp<'_>,
    ) -> Result<EntityChange<'r>, EngineError> {
        let (blocks, read, provider) = match op {
            EntityOp::Construct {
                entity,
                schema,
                args,
            } => {
                let now = self.clock.next();
                let block = construct(registry, *entity, schema, args, now)?;
                (vec![block], None, None)
            }
            EntityOp::Attach {
                entity,
                subject,
                trait_id,
                provider,
                args,
            } => {
                let source = state.head(*subject)?;
                let now = self.clock.next();
                let provider = provider.as_deref();
                let (block, chosen) = attach(
                    registry,
                    &source.block,
                    *entity,
                    trait_id,
                    provider,
                    args,
                    now,
                )?;
                (vec![block], Some(*subject), Some(chosen))
            }
            EntityOp::Call {
                entity,
                trait_id,
                method,
                args,
            } => {
                let head = state.head(*entity)?;
                let now = self.clock.after(&[head.block.header.hlc]);
                let blocks = call(registry, &head, trait_id, method, args, now)?;
                (blocks, Some(*entity), None)
            }
            EntityOp::Delete { entity } => {
                let head = state.head(*entity)?;
                let block = self.tombstone(head.hash, &head.block)?;
                (vec![block], Some(*entity), None)
            }
        };
        Ok(EntityChange {
            blocks,
            read,
            provider,
        })
    }

    /// 在一个根上单独执行一项操作，连同它所依据的根一起返回。
    pub(super) fn run_at<'r>(
        &mut self,
        registry: &'r Registry,
        view: View,
        op: &EntityOp<'_>,
    ) -> Result<(RootHash, EntityChange<'r>), EngineError> {
        let root = view.root();
        let change = self.run(registry, &EntityState::new(view), op)?;
        Ok((root, change))
    }

    /// 删除规则。明文导入写墓碑也走这里。
    pub(super) fn tombstone(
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
        if self.protected.contains(&entity) {
            return Err(EngineError::Protected(entity));
        }
        Ok(Block {
            header: BlockHeader {
                parents: vec![parent],
                hlc: self.clock.after(&[head.header.hlc]),
                author: Some(*self.device.as_bytes()),
                is_tombstone: true,
                ..head.header.clone()
            },
            payload: Vec::new(),
        })
    }
}

/// 构造规则：按构造参数算出创世块。
pub(super) fn construct(
    registry: &Registry,
    entity: EntityId,
    schema: &VersionedName,
    args: &CanonicalValue,
    now: Hlc,
) -> Result<Block, EngineError> {
    let payload = registry.construct_at(schema, args, now)?;
    genesis_block(registry, entity, schema, payload, now)
}

/// 挂载规则：新建一个指向来源的实体，来源不变。
///
/// 调用方不能覆盖指向；构造器也不能把关系指向别处，或者不兑现承诺的能力。
fn attach<'r>(
    registry: &'r Registry,
    source: &Block,
    entity: EntityId,
    requested: &TraitId,
    selected: Option<&VersionedName>,
    args: &CanonicalValue,
    now: Hlc,
) -> Result<(Block, &'r VersionedName), EngineError> {
    let (schema, entry) = attachment_provider(registry, source, requested, selected)?;
    let mut fields = match args {
        CanonicalValue::Map(fields) => fields.clone(),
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

/// 只接受明确提供该能力的构造入口。requires 看当前实例，不靠字段名猜。
fn attachment_provider<'r>(
    registry: &'r Registry,
    source: &Block,
    requested: &TraitId,
    selected: Option<&VersionedName>,
) -> Result<(&'r VersionedName, &'r crate::ConstructEntry), EngineError> {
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

/// Trait 调用规则：头块落后时先补一条确定性迁移块，再在它之上写。
fn call(
    registry: &Registry,
    head: &Head<'_>,
    trait_id: &TraitId,
    method: &str,
    args: &CanonicalValue,
    now: Hlc,
) -> Result<Vec<Block>, EngineError> {
    if head.block.header.is_tombstone {
        return Err(EngineError::Deleted(head.block.header.entity_id));
    }
    let Current {
        schema,
        hash,
        payload,
        migration,
    } = bring_current(registry, head.hash, &head.block)?;
    let new = registry.call_at(&schema, trait_id, method, &payload, args, now)?;
    let business = successor(registry, hash, &head.block, &schema, &new, now)?;
    let mut blocks = Vec::with_capacity(2);
    blocks.extend(migration);
    blocks.push(business);
    Ok(blocks)
}

/// 按当前定义读到的一条记录：可以直接在 `hash` 之上写。
pub(super) struct Current {
    pub(super) schema: VersionedName,
    /// 当前这一版的块：头块自己，或者刚算出来的迁移块。
    pub(super) hash: BlockHash,
    pub(super) payload: CanonicalValue,
    /// 头块落后时要先提交的迁移块。
    pub(super) migration: Option<Block>,
}

/// 把头块带到当前定义。写路径和显式重试（`migrate_entity`）用的是同一条迁移规则。
pub(super) fn bring_current(
    registry: &Registry,
    hash: BlockHash,
    head: &Block,
) -> Result<Current, EngineError> {
    let schema = registry
        .sole_schema(&head.header.schema_id)
        .ok_or_else(|| EngineError::UnknownSchema(head.header.schema_id.to_string()))?;
    let old = CanonicalValue::decode(&head.payload)?;
    Ok(
        match migrated_payload(registry, &schema, head.header.schema_version, &old)? {
            Some(payload) => {
                let block = migration_block(registry, hash, head, &schema, &payload)?;
                Current {
                    schema,
                    hash: block.hash()?,
                    payload,
                    migration: Some(block),
                }
            }
            None => Current {
                schema,
                hash,
                payload: old,
                migration: None,
            },
        },
    )
}

/// 旧版本记录的显式升级：头块修订或任一组件分区不是当前这一条时，
/// 先按当前定义跑一次确定性的 `upgrade`。这是写路径唯一允许跨版本的地方。
///
/// `Ok(None)` 表示头块已经是最新定义，调用方直接用原 payload。
/// `Ok(Some(payload))` 是升级后的记录，调用方要先提交迁移块再用它写。
/// 升级失败、升级结果仍不可解码或分区仍落后时返回 [`EngineError::MigrationRequired`]：
/// 调用方不得写任何块，旧 head 与原因原样保留。
pub(super) fn migrated_payload(
    registry: &Registry,
    schema: &VersionedName,
    head_version: BlockHash,
    payload: &CanonicalValue,
) -> Result<Option<CanonicalValue>, EngineError> {
    let target = revision_of(registry, schema)?;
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
pub(super) fn migration_block(
    registry: &Registry,
    head_hash: BlockHash,
    head: &Block,
    schema: &VersionedName,
    payload: &CanonicalValue,
) -> Result<Block, EngineError> {
    successor(registry, head_hash, head, schema, payload, head.header.hlc)
}

/// 接在 `parent` 之后、写着当前修订的一块。
fn successor(
    registry: &Registry,
    parent: BlockHash,
    head: &Block,
    schema: &VersionedName,
    payload: &CanonicalValue,
    hlc: Hlc,
) -> Result<Block, EngineError> {
    Ok(Block {
        header: BlockHeader {
            entity_id: head.header.entity_id,
            parents: vec![parent],
            schema_id: head.header.schema_id.clone(),
            schema_version: revision_of(registry, schema)?,
            hlc,
            author: None,
            is_tombstone: false,
        },
        payload: payload.encode(),
    })
}

fn genesis_block(
    registry: &Registry,
    entity: EntityId,
    schema: &VersionedName,
    payload: CanonicalValue,
    now: Hlc,
) -> Result<Block, EngineError> {
    Ok(Block {
        header: BlockHeader {
            entity_id: entity,
            parents: Vec::new(),
            schema_id: schema.name.clone(),
            schema_version: revision_of(registry, schema)?,
            hlc: now,
            author: None,
            is_tombstone: false,
        },
        payload: payload.encode(),
    })
}

fn revision_of(registry: &Registry, schema: &VersionedName) -> Result<BlockHash, EngineError> {
    registry
        .schema_revision(schema)
        .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))
}
