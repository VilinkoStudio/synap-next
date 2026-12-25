//! 草稿日志里的实体操作：[`EntityOp`] 与已经落盘的 JSON 之间的换算。
//!
//! 单步和批内各有一套字段名，都是既有格式，只能照着读写。参数存规范字节的十六进制。
//! 重放从这里拿回类型化的操作，之后不再看 JSON。

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::{json, Value};
use synap_core::{CanonicalValue, EntityId, TraitId};
use synap_store::{DraftDep, DraftStep};

use super::entity::{EntityChange, EntityOp};
use super::{hex_bytes, unhex, EngineError};
use crate::types::{parse_trait, VersionedName};

/// 日志里的批内操作。`tool` 区分种类。
#[derive(Deserialize)]
#[serde(tag = "tool", rename_all = "lowercase")]
enum LoggedOp {
    Construct {
        schema: String,
        entity: String,
        args_hex: String,
    },
    Attach(LoggedAttach),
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

/// 单步挂载与批内挂载共用一份记录，锁定实际选中的提供者和新 ID。
#[derive(Deserialize)]
struct LoggedAttach {
    subject: String,
    entity: String,
    trait_id: String,
    schema: String,
    args_hex: String,
}

/// 一步碰过的实体，按操作顺序，不去重。
#[derive(Default)]
struct Footprint {
    created: Vec<String>,
    reads: Vec<String>,
    writes: Vec<String>,
}

impl Footprint {
    fn add(&mut self, op: &EntityOp<'_>, read: Option<EntityId>) {
        let entity = op.entity().to_string();
        if op.creates() {
            self.created.push(entity.clone());
        }
        self.reads.extend(read.map(|read| read.to_string()));
        self.writes.push(entity);
    }

    fn into_step(self, tool: &str, args: Value, deps: Vec<DraftDep>) -> DraftStep {
        DraftStep {
            tool: tool.to_owned(),
            args,
            ok: true,
            error: None,
            created: self.created,
            reads: self.reads,
            writes: self.writes,
            queries: Vec::new(),
            root_after: None,
            deps,
        }
    }
}

/// 成功的一步。
pub(super) fn applied_step(
    op: &EntityOp<'_>,
    change: &EntityChange<'_>,
    deps: Vec<DraftDep>,
) -> DraftStep {
    let mut touched = Footprint::default();
    touched.add(op, change.read);
    let (tool, args) = step_args(op, change.provider);
    touched.into_step(tool, args, deps)
}

/// 失败的一步：没有执行结果，只记请求里已经确定的东西。
pub(super) fn failed_step(
    op: &EntityOp<'_>,
    error: &EngineError,
    deps: Vec<DraftDep>,
) -> DraftStep {
    let mut touched = Footprint::default();
    let mut kept = Vec::new();
    match op {
        EntityOp::Construct { .. } => touched.add(op, None),
        // 没选定提供者，新实体也没有出现过。
        EntityOp::Attach { .. } => {}
        EntityOp::Call { entity, .. } => touched.add(op, Some(*entity)),
        // 只有失败的删除一直带着定义依赖。重放不看失败的一步，照旧保留。
        EntityOp::Delete { entity } => {
            touched.add(op, Some(*entity));
            kept = deps;
        }
    }
    let (tool, args) = step_args(op, None);
    DraftStep {
        ok: false,
        error: Some(error.to_string()),
        ..touched.into_step(tool, args, kept)
    }
}

/// 一批操作合成的一步。
#[derive(Default)]
pub(super) struct BatchLog {
    ops: Vec<Value>,
    touched: Footprint,
}

impl BatchLog {
    pub(super) fn push(&mut self, op: &EntityOp<'_>, change: &EntityChange<'_>) {
        self.touched.add(op, change.read);
        self.ops.push(batch_item(op, change.provider));
    }

    pub(super) fn into_step(self, deps: Vec<DraftDep>) -> DraftStep {
        self.touched
            .into_step("batch", json!({ "ops": self.ops }), deps)
    }
}

fn args_hex(args: &CanonicalValue) -> String {
    hex_bytes(&args.encode())
}

fn step_args(op: &EntityOp<'_>, provider: Option<&VersionedName>) -> (&'static str, Value) {
    match op {
        EntityOp::Construct {
            entity,
            schema,
            args,
        } => (
            "construct",
            json!({
                "schema": schema.to_string(),
                "args": args_hex(args),
                "entity": entity.to_string(),
            }),
        ),
        EntityOp::Attach {
            entity,
            subject,
            trait_id,
            args,
            ..
        } => (
            "attach",
            attach_args(*entity, *subject, trait_id, provider, args),
        ),
        EntityOp::Call {
            entity,
            trait_id,
            method,
            args,
        } => (
            "call",
            json!({
                "entity": entity.to_string(),
                "trait": trait_id.to_string(),
                "method": method,
                "args": args_hex(args),
            }),
        ),
        EntityOp::Delete { entity } => ("delete", json!({ "entity": entity.to_string() })),
    }
}

/// 没有选定提供者的挂载不能重放，只留来源和能力供人看。
fn attach_args(
    entity: EntityId,
    subject: EntityId,
    trait_id: &TraitId,
    provider: Option<&VersionedName>,
    args: &CanonicalValue,
) -> Value {
    let mut out = json!({
        "subject": subject.to_string(),
        "trait_id": trait_id.to_string(),
    });
    if let Some(provider) = provider {
        out["entity"] = json!(entity.to_string());
        out["schema"] = json!(provider.to_string());
        out["args_hex"] = json!(args_hex(args));
    }
    out
}

fn batch_item(op: &EntityOp<'_>, provider: Option<&VersionedName>) -> Value {
    match op {
        EntityOp::Construct {
            entity,
            schema,
            args,
        } => json!({
            "tool": "construct",
            "schema": schema.to_string(),
            "entity": entity.to_string(),
            "args_hex": args_hex(args),
        }),
        EntityOp::Attach {
            entity,
            subject,
            trait_id,
            args,
            ..
        } => {
            let mut out = attach_args(*entity, *subject, trait_id, provider, args);
            out["tool"] = json!("attach");
            out
        }
        EntityOp::Call {
            entity,
            trait_id,
            method,
            args,
        } => json!({
            "tool": "call",
            "entity": entity.to_string(),
            "trait_id": trait_id.to_string(),
            "method": method,
            "args_hex": args_hex(args),
        }),
        EntityOp::Delete { entity } => json!({ "tool": "delete", "entity": entity.to_string() }),
    }
}

/// 读回单独记的一步。只认实体操作的四个工具名。
pub(super) fn decode_step(tool: &str, args: &Value) -> Result<EntityOp<'static>, EngineError> {
    let text = |field: &str| args[field].as_str().unwrap_or("");
    let corrupt = |err: &dyn std::fmt::Display| EngineError::Draft(err.to_string());
    let entity = || text("entity").parse().map_err(|err| corrupt(&err));
    Ok(match tool {
        "construct" => EntityOp::Construct {
            schema: Cow::Owned(VersionedName::parse(text("schema")).map_err(|err| corrupt(&err))?),
            entity: entity()?,
            args: decode_args(text("args"))?,
        },
        "attach" => serde_json::from_value::<LoggedAttach>(args.clone())
            .map_err(|err| EngineError::Draft(format!("cannot replay attach: {err}")))?
            .decode()?,
        "call" => EntityOp::Call {
            entity: entity()?,
            trait_id: Cow::Owned(parse_trait(text("trait")).map_err(|err| corrupt(&err))?),
            method: Cow::Owned(text("method").to_owned()),
            args: decode_args(text("args"))?,
        },
        "delete" => EntityOp::Delete { entity: entity()? },
        other => return Err(EngineError::Draft(format!("cannot replay `{other}`"))),
    })
}

/// 读回一批。逐项解释：前面的操作先报自己的错。
pub(super) fn decode_batch(
    args: &Value,
) -> Result<impl Iterator<Item = Result<EntityOp<'static>, EngineError>>, EngineError> {
    let ops: Vec<LoggedOp> = serde_json::from_value(args["ops"].clone())
        .map_err(|err| EngineError::Draft(format!("cannot replay batch: {err}")))?;
    Ok(ops.into_iter().map(LoggedOp::decode))
}

fn decode_args(hex: &str) -> Result<Cow<'static, CanonicalValue>, EngineError> {
    Ok(Cow::Owned(CanonicalValue::decode(&unhex(hex)?)?))
}

impl LoggedOp {
    fn decode(self) -> Result<EntityOp<'static>, EngineError> {
        let id = |text: String| -> Result<EntityId, EngineError> {
            text.parse()
                .map_err(|err: synap_core::CoreError| EngineError::Draft(err.to_string()))
        };
        Ok(match self {
            Self::Construct {
                schema,
                entity,
                args_hex,
            } => EntityOp::Construct {
                args: decode_args(&args_hex)?,
                entity: id(entity)?,
                schema: Cow::Owned(VersionedName::parse(&schema)?),
            },
            Self::Attach(attach) => attach.decode()?,
            Self::Call {
                entity,
                trait_id,
                method,
                args_hex,
            } => EntityOp::Call {
                args: decode_args(&args_hex)?,
                entity: id(entity)?,
                trait_id: Cow::Owned(parse_trait(&trait_id)?),
                method: Cow::Owned(method),
            },
            Self::Delete { entity } => EntityOp::Delete {
                entity: id(entity)?,
            },
        })
    }
}

impl LoggedAttach {
    fn decode(self) -> Result<EntityOp<'static>, EngineError> {
        Ok(EntityOp::Attach {
            subject: self.subject.parse()?,
            entity: self.entity.parse()?,
            trait_id: Cow::Owned(parse_trait(&self.trait_id)?),
            provider: Some(Cow::Owned(VersionedName::parse(&self.schema)?)),
            args: decode_args(&self.args_hex)?,
        })
    }
}
