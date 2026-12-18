//! Resolve a question once, before any candidate text can reach a scorer.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde_json::json;
use synap_core::EntityId;
use synap_runtime::{EngineError, PassageId, SearchSnapshot};
use synap_tools::{RecallArgs, RecallGroup, RecallScope, ReviewedEvidence};

use super::{Evidence, INITIAL, SEEDS};

pub(super) struct Question {
    pub text: String,
    pub source: Option<EntityId>,
    pub exclude: BTreeSet<EntityId>,
    pub limit: usize,
    pub group_by: RecallGroup,
    pub reviewed: Option<ReviewedEvidence>,
    hints: Vec<String>,
    scope: Option<RecallScope>,
    decision_scope: Option<RecallScope>,
}

fn entity(text: &str) -> Result<EntityId, String> {
    text.parse()
        .map_err(|_| "expected an entity UUIDv7".to_owned())
}

impl Question {
    pub fn parse(args: RecallArgs) -> Result<Self, String> {
        let limit = args.limit.unwrap_or(8);
        if !(1..=20).contains(&limit) {
            return Err("limit must be between 1 and 20".into());
        }
        if args.exclude.len() > 64 {
            return Err("exclude accepts at most 64 entities".into());
        }
        let mut exclude = args
            .exclude
            .iter()
            .map(|s| entity(s))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if args.hints.len() > 8
            || args
                .hints
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 256)
        {
            return Err("hints accepts up to 8 nonempty strings of at most 256 bytes".into());
        }
        if !args.decision && (args.reviewed.is_some() || args.decision_scope.is_some()) {
            return Err("reviewed and decision_scope require decision=true".into());
        }
        if let Some(reviewed) = &args.reviewed {
            if !(1..=20).contains(&reviewed.passages.len()) || !args.hints.is_empty() {
                return Err("reviewed requires 1..20 passages and no hints".into());
            }
        }
        for scope in args.scope.iter().chain(&args.decision_scope) {
            if scope.projection.is_empty() || scope.projection.len() > 256 || scope.key.len() > 64 {
                return Err("invalid projection scope".into());
            }
        }
        let (text, source) = match (args.query, args.source) {
            (Some(text), None) if !text.trim().is_empty() && text.len() <= 4096 => {
                (text.trim().to_owned(), None)
            }
            (None, Some(id)) if args.hints.is_empty() && args.reviewed.is_none() => {
                let id = entity(&id)?;
                if !exclude.insert(id) {
                    return Err("source is excluded".into());
                }
                (String::new(), Some(id))
            }
            _ => return Err("provide either a nonempty query (at most 4096 bytes) or a source UUID without hints or reviewed passages".into()),
        };
        Ok(Self {
            text,
            source,
            exclude,
            limit,
            hints: args.hints,
            group_by: args.group_by,
            scope: args.scope,
            decision_scope: args.decision_scope,
            reviewed: args.reviewed,
        })
    }

    pub fn initial(&mut self, view: &mut SearchSnapshot) -> Result<Vec<Evidence>, String> {
        // Both restrictions narrow the snapshot itself. Every passage read (including
        // peer bridges and second-round context) is subject to the same intersection.
        for scope in self
            .scope
            .take()
            .into_iter()
            .chain(self.decision_scope.take())
        {
            view.restrict_to(&scope.projection, scope.key)
                .map_err(|e| e.to_string())?;
        }
        if let Some(fixed) = &self.reviewed {
            if view.root() != fixed.snapshot {
                return Err("reviewed snapshot changed; preview again".into());
            }
            let mut seen = BTreeSet::new();
            return fixed
                .passages
                .iter()
                .map(|item| {
                    let id = PassageId {
                        entity: entity(&item.id)?,
                        segment: item.segment,
                    };
                    if id.segment < 0 || !seen.insert(id) || self.exclude.contains(&id.entity) {
                        return Err("invalid, repeated or excluded reviewed passage".into());
                    }
                    let passage = view
                        .passage(id)
                        .map_err(|e| e.to_string())?
                        .ok_or("reviewed passage missing or outside scope")?;
                    Evidence::new(view, passage, 1.0, json!({"kind":"reviewed"}))
                        .map_err(|e| e.to_string())
                })
                .collect();
        }
        self.discover(view).map_err(|e| e.to_string())
    }

    fn discover(&self, view: &SearchSnapshot) -> Result<Vec<Evidence>, EngineError> {
        if let Some(entity) = self.source {
            let mut items = Vec::new();
            for segment in 0..SEEDS as i64 {
                let Some(passage) = view.passage(PassageId { entity, segment })? else {
                    break;
                };
                items.push(Evidence::new(view, passage, 1.0, json!({"kind":"source"}))?);
            }
            return Ok(items);
        }
        // Independent lexical lanes prevent a frequent word in one clue from consuming
        // all 24 slots. The model sees the original question, never a rewrite.
        let mut lanes = VecDeque::new();
        for (index, text) in std::iter::once(&self.text).chain(&self.hints).enumerate() {
            let hits = view.candidates(text, &self.exclude, INITIAL)?;
            if let Some((_, top)) = hits.first() {
                lanes.push_back((index, *top, hits.into_iter()));
            }
        }
        let mut admitted = BTreeMap::new();
        let mut items: Vec<Evidence> = Vec::new();
        while let Some((index, top, mut lane)) = lanes.pop_front() {
            let Some((passage, score)) = lane.next() else {
                continue;
            };
            lanes.push_back((index, top, lane));
            let mut path = json!({"kind":"bm25", "bm25":score});
            if index > 0 {
                path["hint"] = json!(index - 1);
            }
            let weight = score / top;
            if let Some(&slot) = admitted.get(&passage.id) {
                let item: &mut Evidence = &mut items[slot];
                item.support(weight, path);
            } else if items.len() < INITIAL {
                admitted.insert(passage.id, items.len());
                items.push(Evidence::new(view, passage, weight, path)?);
            }
        }
        // A stable sort keeps lane order for equally strong first hits.
        items.sort_by(|a, b| b.local.total_cmp(&a.local));
        Ok(items)
    }
}
