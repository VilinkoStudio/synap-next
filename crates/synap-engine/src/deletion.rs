//! Workspace deletion follows owning edges only. References in prose, sources,
//! attachments and a context's own members are not deletion targets.

use std::collections::BTreeSet;

use serde_json::json;
use synap_core::{EntityId, KeyScalar};
use synap_runtime::{BatchOp, DraftApply, Engine, EngineError, BATCH_OP_LIMIT};
use synap_store::{Volume, MAIN_ROOT};

/// The library worker serializes lookup and publication. Read the target root,
/// including hidden pages and draft-only memberships, before changing anything.
pub(crate) fn delete(
    engine: &mut Engine,
    entity: EntityId,
    draft: Option<&str>,
) -> Result<(), EngineError> {
    let root = draft.map(Volume::draft_root_name);
    let root = root.as_deref().unwrap_or(MAIN_ROOT);
    let related = |projection: &str, field: &str| -> Result<BTreeSet<EntityId>, EngineError> {
        let key = [KeyScalar::Ref(entity)];
        let rows = match engine.rows_at(root, projection, Some(&key), BATCH_OP_LIMIT + 1) {
            Ok(rows) => rows,
            // A minimal library can be opened without the workspace plugin.
            Err(EngineError::UnknownProjection(_))
                if engine
                    .projection_namespace_at(root, "synap.workspace/all_pages")
                    .is_none() =>
            {
                return Ok(BTreeSet::new())
            }
            Err(error) => return Err(error),
        };
        // A clipped reverse lookup must never turn into a partial delete,
        // even if deduplication or a self-reference shrinks the plan.
        if rows.len() > BATCH_OP_LIMIT {
            return Err(EngineError::InvalidInput(format!(
                "too many links to delete in one batch (limit {BATCH_OP_LIMIT})"
            )));
        }
        rows.into_iter()
            .map(|row| {
                row[field]["$ref"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| {
                        EngineError::InvalidInput(format!("invalid reference in {projection}"))
                    })
            })
            .collect()
    };
    let pages = related("synap.workspace/entity_pages", "id")?;
    let contexts = related("synap.workspace/contexts_by_member", "context")?;
    if pages.is_empty() && contexts.is_empty() {
        return match draft {
            Some(id) => engine.delete_in_draft(id, entity),
            None => engine.delete(entity),
        };
    }
    let mut ops = Vec::with_capacity(1 + contexts.len() + pages.len());
    // Start with the requested delete so a conflict or protected target stops
    // the plan before it can invoke any member methods.
    ops.push(BatchOp::Delete { entity });
    for context in contexts {
        if context != entity && !pages.contains(&context) {
            ops.push(BatchOp::Call {
                entity: context.to_string(),
                trait_id: "std/Context@1".into(),
                method: "remove_member".into(),
                args: json!({"member": {"$ref": entity.to_string()}}),
            });
        }
    }
    for page in pages {
        if page != entity {
            ops.push(BatchOp::Delete { entity: page });
        }
    }
    if let Some(id) = draft {
        return engine.batch_in_draft(id, ops).map(|_| ());
    }
    let id = engine.open_draft()?;
    let result = engine
        .batch_in_draft(&id, ops)
        .and_then(|_| engine.apply_draft(&id, false));
    match result {
        Ok(DraftApply::Applied) => Ok(()),
        Err(err @ EngineError::AppliedReload { .. }) => Err(err),
        other => {
            engine.discard_draft(&id)?;
            other?;
            Err(EngineError::Draft("workspace deletion conflicted".into()))
        }
    }
}
