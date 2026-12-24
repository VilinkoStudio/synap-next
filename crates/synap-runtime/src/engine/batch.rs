//! 草稿批量：把批内名字和外部字符串解释成实体操作，按顺序执行，整批一次提交。
//!
//! 每个操作的含义由 [`entity`](super::entity) 决定，这里只管批量自己的事：名字、失败位置、
//! 一批一步的日志。

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;
use synap_core::{CanonicalValue, EntityId};
use synap_store::{CommitBatch, DraftStepCommit, Volume};

use super::entity::{EntityOp, EntityState};
use super::oplog::BatchLog;
use super::{now_ms, Engine, EngineError};
use crate::registry::Registry;
use crate::types::{parse_trait, VersionedName};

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

/// 本批此前绑定的名字。只在这一批里有效，不入库。
#[derive(Default)]
struct BoundNames(BTreeMap<String, EntityId>);

impl BoundNames {
    /// 名字在执行之前就要合法：空名和重名都不碰实体。
    fn check(&self, name: &str) -> Result<(), EngineError> {
        if name.is_empty() {
            return Err(invalid("empty bind name"));
        }
        if self.0.contains_key(name) {
            return Err(invalid(format!("duplicate bind name `{name}`")));
        }
        Ok(())
    }

    fn entity(&self, target: &str) -> Result<EntityId, EngineError> {
        self.0
            .get(target)
            .copied()
            .or_else(|| target.parse().ok())
            .ok_or_else(|| {
                invalid(format!(
                    "`{target}` is neither a bound name nor an entity id"
                ))
            })
    }

    fn args(&self, args: &serde_json::Value) -> Result<CanonicalValue, EngineError> {
        let args = resolve_batch_refs(args, &self.0).map_err(invalid)?;
        crate::text::from_json(&args).map_err(invalid)
    }
}

/// 操作本身写错了，与库里有什么无关。
fn invalid(message: impl std::fmt::Display) -> EngineError {
    EngineError::Draft(message.to_string())
}

impl BatchOp {
    fn bind(&self) -> Option<&str> {
        match self {
            Self::Construct { bind, .. } | Self::Attach { bind, .. } => bind.as_deref(),
            _ => None,
        }
    }

    /// 解释成类型化的操作：名字换成 ID，新实体在这里分配身份。
    fn interpret(
        &self,
        names: &BoundNames,
        state: &EntityState,
    ) -> Result<EntityOp<'_>, EngineError> {
        Ok(match self {
            Self::Construct { schema, args, .. } => EntityOp::Construct {
                schema: Cow::Owned(VersionedName::parse(schema).map_err(invalid)?),
                args: Cow::Owned(names.args(args)?),
                entity: EntityId::new(),
            },
            Self::Attach {
                entity,
                trait_id,
                schema,
                args,
                ..
            } => {
                let subject = names.entity(entity)?;
                let request = || -> Result<_, EngineError> {
                    let trait_id = parse_trait(trait_id).map_err(invalid)?;
                    let provider = schema
                        .as_deref()
                        .map(VersionedName::parse)
                        .transpose()
                        .map_err(invalid)?;
                    Ok((trait_id, provider, names.args(args)?))
                };
                // 来源不可用先于其余写错的地方报出来；没写错时头块留给执行器读那一次。
                let (trait_id, provider, args) =
                    request().or_else(|err| state.head(subject).and(Err(err)))?;
                EntityOp::Attach {
                    entity: EntityId::new(),
                    subject,
                    trait_id: Cow::Owned(trait_id),
                    provider: provider.map(Cow::Owned),
                    args: Cow::Owned(args),
                }
            }
            Self::Call {
                entity,
                trait_id,
                method,
                args,
            } => EntityOp::Call {
                entity: names.entity(entity)?,
                trait_id: Cow::Owned(parse_trait(trait_id)?),
                method: Cow::Borrowed(method),
                args: Cow::Owned(names.args(args)?),
            },
            Self::Delete { entity } => EntityOp::Delete { entity: *entity },
            Self::DeleteBound { entity } => EntityOp::Delete {
                entity: names.entity(entity)?,
            },
            Self::Invalid(message) => return Err(invalid(message)),
        })
    }
}

impl Engine {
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
        let unplaced = |err: EngineError| (ops.len(), err);
        let view = self.volume.view(root).map_err(|err| unplaced(err.into()))?;
        let mut state = EntityState::new(view);
        let mut names = BoundNames::default();
        let mut log = BatchLog::default();
        let mut results = Vec::with_capacity(ops.len());
        for (index, request) in ops.iter().enumerate() {
            let at = |err| (index, err);
            let bind = request.bind();
            if let Some(name) = bind {
                names.check(name).map_err(at)?;
            }
            let op = request.interpret(&names, &state).map_err(at)?;
            let change = self.executor.run(registry, &state, &op).map_err(at)?;
            log.push(&op, &change);
            state.absorb(change.blocks).map_err(at)?;
            if let Some(name) = bind {
                names.0.insert(name.to_owned(), op.entity());
            }
            results.push(json!({ "index": index, "entity": op.entity().to_string() }));
        }
        let step = DraftStepCommit {
            draft: draft.to_owned(),
            step: log.into_step(self.draft_definition_dep(draft).map_err(unplaced)?),
            now_ms: now_ms(),
        };
        let (seen, blocks) = state.finish();
        self.commit_target(root, registry)
            .map_err(unplaced)?
            .commit_step(
                &self.volume,
                Some(seen),
                CommitBatch::of_blocks(blocks),
                step,
            )
            .map_err(|err| unplaced(err.into()))?;
        Ok(json!({ "results": results }))
    }
}
