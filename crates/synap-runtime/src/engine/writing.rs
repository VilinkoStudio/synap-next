//! 工作稿：从写第一个字到正式保存之间的那份正文。
//!
//! 自动保存只改本机的一份当前内容，不产生块；正式保存才写一次库，并在同一个提交里
//! 让工作稿收尾。收尾后留一张不含正文的回执：晚到的自动保存不能让它复活，
//! 没收到回复的重试拿回同一个结果，而不是再建一条。
//!
//! 工作稿归 `owner` 所有，由宿主决定怎么分。`target` 是宿主自己的说明
//! （写在哪、接着谁写），这里原样保存，不解释。

use serde::{Deserialize, Serialize};
use synap_core::{BlockHash, CanonicalValue, EntityId, TraitId};
use synap_store::{CommitBatch, View, WritingEdit, MAIN_ROOT};

use super::entity::{bring_current, EntityOp, EntityState};
use super::{now_ms, Engine, EngineError};
use crate::registry::Registry;
use crate::types::VersionedName;

/// 回执留多久。只清回执，没保存的工作稿永远不会过期。
const RECEIPT_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// 一份还没收尾的工作稿。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Writing {
    pub id: String,
    /// 每存一次加一。写入方要带上自己看到的那一版。
    pub revision: u64,
    pub opened_ms: u64,
    pub updated_ms: u64,
    pub body: String,
    pub target: serde_json::Value,
}

/// 正式保存要写什么。正文由工作稿自己提供给编辑；新建时已经在构造参数里。
#[derive(Debug, Clone)]
pub enum WritingPublish {
    /// 新建一条，可以同时放进一个情景。
    Create {
        schema: VersionedName,
        args: CanonicalValue,
        context: Option<EntityId>,
    },
    /// 改已有记录的正文。`base` 是开始编辑时看到的头块。
    Edit { entity: EntityId, base: BlockHash },
}

/// 一次正式保存的结果。重试得到的是同一份；不含正文或宿主目标。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WritingReceipt {
    pub entity: String,
    /// 保存之后的头块，接着写时拿它当新的起点。
    pub head: String,
}

/// 正式保存或自动保存被拒绝的原因。每一种都不动已有的正文和工作稿。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WritingConflict {
    #[error("this writing was saved elsewhere as revision {revision}")]
    Moved { revision: u64 },
    /// 回执只在请求的版本正好是收尾版本时给出。
    #[error("this writing is already settled")]
    Settled { receipt: Option<WritingReceipt> },
    #[error("the body changed since this writing began")]
    Changed { head: String },
    #[error("the record was deleted")]
    Deleted,
    #[error("the record has {heads} concurrent versions")]
    Heads { heads: usize },
    #[error("the record does not accept a new body: {message}")]
    Refused { message: String },
    #[error("the context cannot take this record: {message}")]
    Context { message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    revision: u64,
    opened_ms: u64,
    updated_ms: u64,
    body: String,
    target: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settled: Option<Settled>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Settled {
    /// 哪一版收尾的：只有拿着同一版来重试才算同一次保存。
    revision: u64,
    /// 放弃的工作稿没有回执。
    receipt: Option<WritingReceipt>,
}

impl Stored {
    /// 收尾只保留收尾版本和回执，正文与宿主目标都不留。
    fn settle(mut self, receipt: Option<WritingReceipt>) -> Self {
        self.settled = Some(Settled {
            revision: self.revision,
            receipt,
        });
        self.body = String::new();
        self.target = serde_json::Value::Null;
        self.updated_ms = now_ms();
        self
    }

    fn tombstone(now: u64) -> Self {
        Self {
            revision: 0,
            opened_ms: now,
            updated_ms: now,
            body: String::new(),
            target: serde_json::Value::Null,
            settled: None,
        }
    }

    /// 已收尾的回执过期后当作不存在；没收尾的工作稿永不过期。
    fn is_stale(&self, now: u64) -> bool {
        self.settled.is_some() && now.saturating_sub(self.updated_ms) > RECEIPT_TTL_MS
    }

    fn edit(&self, key: Vec<u8>) -> Result<WritingEdit, EngineError> {
        let value = serde_json::to_vec(self).map_err(|err| EngineError::Io(err.to_string()))?;
        Ok(WritingEdit {
            key,
            value: Some(value),
        })
    }
}

fn remove_writing(key: Vec<u8>) -> WritingEdit {
    WritingEdit { key, value: None }
}

fn next_revision(expected: u64) -> Result<u64, EngineError> {
    expected
        .checked_add(1)
        .ok_or_else(|| EngineError::InvalidInput("writing revision is exhausted".to_owned()))
}

fn decode(bytes: &[u8]) -> Result<Stored, EngineError> {
    serde_json::from_slice(bytes)
        .map_err(|err| EngineError::Io(format!("stored writing is unreadable: {err}")))
}

fn checked(what: &str, text: &str) -> Result<(), EngineError> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    if text.is_empty() || text.len() > 64 || !text.bytes().all(plain) {
        return Err(EngineError::InvalidInput(format!(
            "writing {what} must be 1 to 64 letters, digits, `-` or `_`"
        )));
    }
    Ok(())
}

fn key_of(owner: &str, id: &str) -> Result<Vec<u8>, EngineError> {
    checked("owner", owner)?;
    checked("id", id)?;
    Ok([owner.as_bytes(), b"\0", id.as_bytes()].concat())
}

impl Engine {
    /// 这个归属下还没收尾的工作稿，最近写的在前。顺手清掉过期的回执。
    pub fn writings(&self, owner: &str) -> Result<Vec<Writing>, EngineError> {
        checked("owner", owner)?;
        let prefix = [owner.as_bytes(), b"\0"].concat();
        let now = now_ms();
        let mut open = Vec::new();
        let mut stale = Vec::new();
        for (key, value) in self.volume.writings(&prefix)? {
            let stored = decode(&value)?;
            if stored.settled.is_some() {
                if stored.is_stale(now) {
                    stale.push(remove_writing(key));
                }
                continue;
            }
            open.push(Writing {
                id: String::from_utf8_lossy(&key[prefix.len()..]).into_owned(),
                revision: stored.revision,
                opened_ms: stored.opened_ms,
                updated_ms: stored.updated_ms,
                body: stored.body,
                target: stored.target,
            });
        }
        if !stale.is_empty() {
            self.volume.edit_writings(&stale)?;
        }
        open.sort_by(|a, b| (b.updated_ms, &b.id).cmp(&(a.updated_ms, &a.id)));
        Ok(open)
    }

    /// 自动保存。`expected` 是写入方看到的版本，第一次是 0；返回存好的版本。
    ///
    /// 上一次其实存成了、只是没收到回复时，带着同样内容再来一次会得到同一个版本。
    /// 收尾后重发不会写回去：`expected` 正好是收尾那一版时才带回执，否则回执为空。
    pub fn put_writing(
        &mut self,
        owner: &str,
        id: &str,
        expected: u64,
        body: String,
        target: serde_json::Value,
    ) -> Result<u64, EngineError> {
        let key = key_of(owner, id)?;
        let now = now_ms();
        let mut edits = Vec::new();
        let opened_ms = match self.volume.writing(&key)? {
            Some(bytes) => {
                let stored = decode(&bytes)?;
                if let Some(settled) = &stored.settled {
                    if stored.is_stale(now) {
                        if expected != 0 {
                            self.volume.edit_writings(&[remove_writing(key.clone())])?;
                            return Err(WritingConflict::Settled { receipt: None }.into());
                        }
                        edits = self.stale_receipts(owner, now)?;
                        now
                    } else {
                        let receipt = if expected == settled.revision {
                            settled.receipt.clone()
                        } else {
                            None
                        };
                        return Err(WritingConflict::Settled { receipt }.into());
                    }
                } else {
                    let same = stored.body == body && stored.target == target;
                    let replayed = stored.revision == expected
                        || expected.checked_add(1) == Some(stored.revision);
                    if same && replayed {
                        return Ok(stored.revision);
                    }
                    if stored.revision != expected {
                        return Err(WritingConflict::Moved {
                            revision: stored.revision,
                        }
                        .into());
                    }
                    stored.opened_ms
                }
            }
            None if expected == 0 => {
                edits = self.stale_receipts(owner, now)?;
                now
            }
            // 它收尾已久、连回执都清掉了：不能当成新的一份重新存。
            None => return Err(WritingConflict::Settled { receipt: None }.into()),
        };
        let stored = Stored {
            revision: next_revision(expected)?,
            opened_ms,
            updated_ms: now,
            body,
            target,
            settled: None,
        };
        edits.push(stored.edit(key)?);
        self.volume.edit_writings(&edits)?;
        Ok(stored.revision)
    }

    /// 放弃 `expected` 那一版。版本不符是 [`WritingConflict::Moved`]，
    /// 不会删掉别处后来存下的字；已经收尾的丢弃是幂等的。
    ///
    /// 还没有记录时只允许 `expected == 0`，留下一份挡住晚到第一次自动保存的墓碑。
    pub fn discard_writing(
        &mut self,
        owner: &str,
        id: &str,
        expected: u64,
    ) -> Result<(), EngineError> {
        let key = key_of(owner, id)?;
        let now = now_ms();
        let stored = match self.volume.writing(&key)? {
            Some(bytes) => {
                let stored = decode(&bytes)?;
                if stored.settled.is_some() {
                    if !stored.is_stale(now) {
                        return Ok(());
                    }
                    if expected != 0 {
                        self.volume.edit_writings(&[remove_writing(key.clone())])?;
                        return Err(WritingConflict::Moved { revision: 0 }.into());
                    }
                    None
                } else {
                    if stored.revision != expected {
                        return Err(WritingConflict::Moved {
                            revision: stored.revision,
                        }
                        .into());
                    }
                    Some(stored)
                }
            }
            None => None,
        };
        let (mut edits, stored) = match stored {
            Some(stored) => (Vec::new(), stored),
            None if expected == 0 => (self.stale_receipts(owner, now)?, Stored::tombstone(now)),
            None => return Err(WritingConflict::Moved { revision: 0 }.into()),
        };
        edits.push(stored.settle(None).edit(key)?);
        self.volume.edit_writings(&edits)?;
        Ok(())
    }

    /// 正式保存工作稿的这一版：核对目标、写一次库、收尾，一个提交完成。
    ///
    /// 目标变了就拒绝，正文和工作稿都不动。正文和现在的一样时不产生新版本。
    /// 同一版重试返回同一份回执；收尾在别的版本上或已经放弃时回执为空。
    pub fn publish_writing(
        &mut self,
        owner: &str,
        id: &str,
        revision: u64,
        publish: WritingPublish,
    ) -> Result<WritingReceipt, EngineError> {
        let key = key_of(owner, id)?;
        let now = now_ms();
        let Some(bytes) = self.volume.writing(&key)? else {
            return Err(WritingConflict::Settled { receipt: None }.into());
        };
        let stored = decode(&bytes)?;
        if let Some(settled) = &stored.settled {
            if stored.is_stale(now) {
                self.volume.edit_writings(&[remove_writing(key.clone())])?;
                return Err(WritingConflict::Settled { receipt: None }.into());
            }
            return if settled.revision == revision {
                match &settled.receipt {
                    Some(receipt) => Ok(receipt.clone()),
                    None => Err(WritingConflict::Settled { receipt: None }.into()),
                }
            } else {
                Err(WritingConflict::Settled { receipt: None }.into())
            };
        }
        if stored.revision != revision {
            return Err(WritingConflict::Moved {
                revision: stored.revision,
            }
            .into());
        }

        let mut state = EntityState::new(self.volume.view(MAIN_ROOT)?);
        let entity = match &publish {
            WritingPublish::Create {
                schema,
                args,
                context,
            } => {
                let entity = EntityId::new();
                self.stage(&mut state, &EntityOp::construct(entity, schema, args))?;
                if let Some(context) = context {
                    let args = CanonicalValue::Map(
                        [("member".to_owned(), CanonicalValue::Ref(entity))].into(),
                    );
                    let member = TraitId::parse("std/Context", 1)?;
                    self.stage(
                        &mut state,
                        &EntityOp::call(*context, &member, "add_member", &args),
                    )
                    .map_err(|err| WritingConflict::Context {
                        message: err.to_string(),
                    })?;
                }
                entity
            }
            WritingPublish::Edit { entity, base } => {
                self.stage_body(&mut state, *entity, *base, &stored.body)?;
                *entity
            }
        };
        let receipt = WritingReceipt {
            entity: entity.to_string(),
            head: state.head(entity)?.hash.to_string(),
        };
        let settle = stored.settle(Some(receipt.clone())).edit(key)?;
        let (seen, blocks) = state.finish();
        self.volume.commit_settling_writing(
            Some(seen),
            CommitBatch::of_blocks(blocks),
            self.main_target().driver(),
            settle,
        )?;
        Ok(receipt)
    }

    fn stage(&mut self, state: &mut EntityState, op: &EntityOp<'_>) -> Result<(), EngineError> {
        let change = self.executor.run(&self.main.registry, state, op)?;
        state.absorb(change.blocks)
    }

    /// 核对正文还是开始编辑时那一份，再写新的。
    ///
    /// 比的是正文，不是头块：别处改了标签、勾选或别的字段，不妨碍保存这篇正文。
    fn stage_body(
        &mut self,
        state: &mut EntityState,
        entity: EntityId,
        base: BlockHash,
        body: &str,
    ) -> Result<(), EngineError> {
        let head = state.head(entity).map_err(|err| match err {
            EngineError::EntityNotFound(_) | EngineError::Deleted(_) => {
                WritingConflict::Deleted.into()
            }
            EngineError::MultipleHeads { heads, .. } => WritingConflict::Heads { heads }.into(),
            other => other,
        })?;
        let registry = &self.main.registry;
        let current = body_of(registry, head.hash, &head.block)?;
        if head.hash != base {
            let before = self.base_body(state.view(), entity, base)?;
            if before.as_deref() != Some(current.as_str()) {
                return Err(WritingConflict::Changed {
                    head: head.hash.to_string(),
                }
                .into());
            }
        }
        if current == body {
            return Ok(());
        }
        drop(head);
        let args = CanonicalValue::Map(
            [("body".to_owned(), CanonicalValue::String(body.to_owned()))].into(),
        );
        let has_text = has_text()?;
        self.stage(state, &EntityOp::call(entity, &has_text, "set_body", &args))
            .map_err(refused)
    }

    /// 开始编辑时那一版的正文。那一版不在本机、或者不属于这条记录时没有。
    fn base_body(
        &self,
        view: &View,
        entity: EntityId,
        base: BlockHash,
    ) -> Result<Option<String>, EngineError> {
        match view.block(&base)? {
            Some(block) if block.header.entity_id == entity && !block.header.is_tombstone => {
                body_of(&self.main.registry, base, &block).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn stale_receipts(&self, owner: &str, now: u64) -> Result<Vec<WritingEdit>, EngineError> {
        let prefix = [owner.as_bytes(), b"\0"].concat();
        let mut stale = Vec::new();
        for (key, value) in self.volume.writings(&prefix)? {
            let stored = decode(&value)?;
            if stored.is_stale(now) {
                stale.push(remove_writing(key));
            }
        }
        Ok(stale)
    }
}

fn has_text() -> Result<TraitId, EngineError> {
    Ok(TraitId::parse("std/HasText", 1)?)
}

fn refused(err: EngineError) -> EngineError {
    match err {
        EngineError::Plugin(_)
        | EngineError::MigrationRequired { .. }
        | EngineError::UnknownSchema(_) => WritingConflict::Refused {
            message: err.to_string(),
        }
        .into(),
        other => other,
    }
}

fn body_of(
    registry: &Registry,
    hash: BlockHash,
    block: &synap_core::Block,
) -> Result<String, EngineError> {
    let current = bring_current(registry, hash, block).map_err(refused)?;
    let value = registry
        .extract(&current.schema, &has_text()?, &current.payload)
        .map_err(|err| refused(err.into()))?;
    match value.as_ref().and_then(|value| value.get("body")) {
        Some(CanonicalValue::String(body)) => Ok(body.clone()),
        _ => Err(WritingConflict::Refused {
            message: "it has no body".to_owned(),
        }
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_overflow_is_refused() {
        let error = next_revision(u64::MAX).unwrap_err();
        assert!(matches!(error, EngineError::InvalidInput(_)), "{error}");
    }
}
