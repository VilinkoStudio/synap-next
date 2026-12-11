//! Root-local, covering inverted index for user text.
use crate::{engine::IndexedEntity, sys_fts_namespace, Engine, EngineError};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use synap_core::{Block, CanonicalValue, EntityId, IndexKey, KeyComponent, KeyScalar};
use synap_store::{KeyBound, KeyWindow, ScanDir, MAIN_ROOT};

const MAX_TERMS: usize = 256;

fn han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff |
        0x20000..=0x2ee5f | 0x2f800..=0x2fa1f | 0x30000..=0x3347f)
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn tokenize(text: &str, query: bool, terms: &mut BTreeSet<String>) {
    for chunk in text.split(|c: char| !c.is_alphanumeric() && c != '-') {
        if uuid(chunk) {
            continue;
        }
        let mut chars = chunk.char_indices().peekable();
        while let Some((start, c)) = chars.next() {
            if !query && terms.len() >= MAX_TERMS {
                return;
            }
            if han(c) {
                let next = chars.peek().map(|&(_, n)| n).filter(|n| han(*n));
                if !query
                    || (next.is_none() && !chunk[..start].chars().next_back().is_some_and(han))
                {
                    terms.insert(c.to_string());
                }
                if let Some(n) = next.filter(|_| query || terms.len() < MAX_TERMS) {
                    terms.insert(format!("{c}{n}"));
                }
            } else if c.is_alphanumeric() {
                let mut count = 1;
                while chars
                    .next_if(|&(_, n)| n.is_alphanumeric() && !han(n))
                    .is_some()
                {
                    count += 1;
                }
                let end = chars.peek().map_or(chunk.len(), |&(i, _)| i);
                if count >= 2 {
                    terms.insert(chunk[start..end].to_ascii_lowercase());
                }
            }
        }
    }
}

fn collect(value: &CanonicalValue, terms: &mut BTreeSet<String>) {
    if terms.len() >= MAX_TERMS {
        return;
    }
    match value {
        CanonicalValue::String(s) => tokenize(s, false, terms),
        CanonicalValue::List(items) => {
            for value in items {
                collect(value, terms);
            }
        }
        CanonicalValue::Map(map) => {
            for (k, v) in map {
                if k != "$ref" {
                    collect(v, terms);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn fts_rows(entity: EntityId, blocks: &[Block]) -> BTreeMap<IndexKey, Vec<u8>> {
    let Some(mut doc) = IndexedEntity::read(entity, blocks) else {
        return BTreeMap::new();
    };
    let mut title_terms = BTreeSet::new();
    if let Some(title) = doc.fields.remove("title") {
        collect(&title, &mut title_terms);
    }
    let mut terms = title_terms.clone();
    for field in ["tags", "body", "text"] {
        if let Some(value) = doc.fields.remove(field) {
            if field != "tags" {
                if let CanonicalValue::String(s) = &value {
                    if !s.trim().is_empty() {
                        doc.cover.entry("excerpt".into()).or_insert_with(|| {
                            CanonicalValue::String(s.chars().take(160).collect())
                        });
                    }
                }
            }
            collect(&value, &mut terms);
        }
    }
    for (field, value) in &doc.fields {
        if field != "$ref" {
            collect(value, &mut terms);
        }
    }
    let covers = [false, true].map(|in_title| {
        let mut cover = doc.cover.clone();
        cover.insert("in_title".into(), CanonicalValue::Bool(in_title));
        CanonicalValue::Map(cover).encode()
    });
    terms
        .into_iter()
        .map(|term| {
            let cover = covers[usize::from(title_terms.contains(&term))].clone();
            (
                IndexKey::new(vec![KeyComponent::asc(KeyScalar::Text(term))], entity),
                cover,
            )
        })
        .collect()
}

impl Engine {
    /// Search the current main root.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Value>, EngineError> {
        self.search_at(MAIN_ROOT, query, limit)
    }

    /// Intersect term postings from one immutable root snapshot.
    pub fn search_at(
        &self,
        root: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Value>, EngineError> {
        self.check_draft_root(root)?;
        let mut terms = BTreeSet::new();
        tokenize(query, true, &mut terms);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let view = self.volume().view(root)?;
        let namespace = sys_fts_namespace();
        let mut matches: Option<BTreeMap<EntityId, (bool, Value)>> = None;
        for term in terms {
            let window = if term.chars().all(han) {
                KeyWindow::Prefix(vec![KeyComponent::asc(KeyScalar::Text(term))])
            } else {
                KeyWindow::TextPrefix(term)
            };
            let mut hits = BTreeMap::new();
            let mut from = None;
            loop {
                let page = view.projection_range(
                    &namespace,
                    &window,
                    ScanDir::Forward,
                    from.as_ref(),
                    256,
                )?;
                for row in page.rows {
                    let id = row.key.entity;
                    if matches.as_ref().is_some_and(|m| !m.contains_key(&id)) {
                        continue;
                    }
                    let mut cover = crate::to_json(&CanonicalValue::decode(&row.value)?);
                    let title = cover.as_object_mut().and_then(|m| m.remove("in_title"))
                        == Some(Value::Bool(true));
                    cover["id"] = Value::String(id.to_string());
                    let (rank, _) = hits.entry(id).or_insert((false, cover));
                    *rank |= title || matches.as_ref().is_some_and(|m| m[&id].0);
                }
                let Some(key) = page.resume else {
                    break;
                };
                from = Some(KeyBound::Exclusive(key));
            }
            if hits.is_empty() {
                return Ok(vec![]);
            }
            matches = Some(hits);
        }
        let mut results: Vec<_> = matches.unwrap_or_default().into_values().collect();
        results.sort_by_key(|(title, value)| Reverse((*title, value["at_ms"].as_i64())));
        Ok(results
            .into_iter()
            .take(limit.clamp(1, 200))
            .map(|(_, v)| v)
            .collect())
    }
}
