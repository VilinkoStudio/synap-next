//! 工作稿命令：把 surface 的命令交给引擎，并把拒绝的原因翻译成稳定的错误。

use serde_json::json;
use synap_runtime::{Engine, EngineError, VersionedName, WritingConflict, WritingPublish};
use synap_surface::{ErrorCode, LibraryError, WritingCommand, WritingWrite};

use crate::library::{engine_error, object_args, parse_entity, parse_head_hash};

/// `true` 表示这条命令可能写了 `main`，调用方要通知监听者。
pub(crate) fn touches_main(command: &WritingCommand) -> bool {
    matches!(command, WritingCommand::Publish { .. })
}

pub(crate) fn run(
    engine: &mut Engine,
    command: WritingCommand,
) -> Result<serde_json::Value, LibraryError> {
    match command {
        WritingCommand::List { owner } => {
            let writings = engine.writings(&owner).map_err(engine_error)?;
            Ok(json!({ "writings": writings }))
        }
        WritingCommand::Put {
            owner,
            id,
            expected,
            body,
            target,
        } => engine
            .put_writing(&owner, &id, expected, body, target)
            .map(|revision| json!({ "revision": revision }))
            .map_err(engine_error),
        WritingCommand::Discard {
            owner,
            id,
            expected,
        } => engine
            .discard_writing(&owner, &id, expected)
            .map(|()| json!({}))
            .map_err(engine_error),
        WritingCommand::Publish {
            owner,
            id,
            revision,
            write,
        } => {
            let receipt = engine
                .publish_writing(&owner, &id, revision, parse(write)?)
                .map_err(engine_error)?;
            Ok(json!(receipt))
        }
    }
}

fn parse(write: WritingWrite) -> Result<WritingPublish, LibraryError> {
    Ok(match write {
        WritingWrite::Create {
            schema,
            args,
            context,
        } => WritingPublish::Create {
            schema: VersionedName::parse(&schema)
                .map_err(|err| engine_error(EngineError::Plugin(err)))?,
            args: object_args(args)?,
            context: context.as_deref().map(parse_entity).transpose()?,
        },
        WritingWrite::Edit { entity, base } => WritingPublish::Edit {
            entity: parse_entity(&entity)?,
            base: parse_head_hash(&base)
                .ok_or_else(|| LibraryError::invalid("base must be a 64-character block hash"))?,
        },
    })
}

/// 每种拒绝一个 `reason`，客户端据此决定给哪条出路。
pub(crate) fn conflict(conflict: &WritingConflict) -> LibraryError {
    let details = match conflict {
        WritingConflict::Moved { revision } => json!({ "reason": "moved", "revision": revision }),
        WritingConflict::Settled { receipt } => json!({ "reason": "settled", "receipt": receipt }),
        WritingConflict::Changed { head } => json!({ "reason": "changed", "head": head }),
        WritingConflict::Deleted => json!({ "reason": "deleted" }),
        WritingConflict::Heads { heads } => json!({ "reason": "heads", "heads": heads }),
        WritingConflict::Refused { .. } => json!({ "reason": "refused" }),
        WritingConflict::Context { .. } => json!({ "reason": "context" }),
    };
    LibraryError::coded(409, ErrorCode::WritingConflict, conflict.to_string()).with_details(details)
}
