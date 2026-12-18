//! 同一根上的倒排、片段与统计。模型和检索循环不属于运行时。
mod terms;

pub(crate) use terms::{frequencies, segments, tokenize};

use crate::engine::{entity_references, IndexedEntity};
use crate::projection::{decode_cover, sum_key};
use crate::{
    sys_backlinks_namespace, Definitions, Engine, EngineError, PluginError, SEARCH_PROJECTION,
    SYS_BACKLINKS,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use synap_core::{
    BlockHash, CanonicalValue as Cv, EntityId, IndexKey, KeyComponent, KeyScalar, ProjNamespace,
};
use synap_store::{KeyBound, KeyWindow, ScanDir, StoreError, View, MAIN_ROOT};

const SEGMENTS: &str = "synap.search/segments";
const DF: &str = "synap.search/df";
const STATISTICS: &str = "synap.search/statistics";
const PAGE: usize = 256;

/// A logical passage within this snapshot. Derived row suffixes are not entity IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PassageId {
    pub entity: EntityId,
    pub segment: i64,
}

/// Only the text released by the corpus projection. Offsets are UTF-8 bytes in `field`.
#[derive(Debug)]
pub struct Passage {
    pub id: PassageId,
    pub schema: String,
    pub title: String,
    pub field: String,
    pub start: usize,
    pub text: String,
}

impl Passage {
    /// Same locator for search hits and recall evidence, without a volatile root or score.
    pub fn as_json(&self) -> Value {
        json!({"id": self.id.entity.to_string(), "segment": self.id.segment,
            "schema": self.schema, "title": self.title, "field": self.field,
            "start": self.start, "end": self.start + self.text.len(), "excerpt": self.text})
    }
}

/// One owned read transaction and its immutable definitions. No Lua state or writer lock.
pub struct SearchSnapshot {
    view: View,
    defs: Arc<Definitions>,
    scopes: Vec<(ProjNamespace, Vec<KeyComponent>)>,
    members: std::cell::RefCell<BTreeMap<EntityId, bool>>,
    documents: i64,
    average: f64,
}

fn invalid() -> EngineError {
    PluginError::manifest("invalid search projection row or statistics").into()
}

fn window(term: &str, prefix: bool) -> KeyWindow {
    if prefix && !term.chars().all(terms::han) {
        KeyWindow::TextPrefix(term.to_owned())
    } else {
        KeyWindow::Prefix(vec![KeyComponent::asc(KeyScalar::Text(term.to_owned()))])
    }
}

fn document_frequency(bytes: &[u8]) -> Result<i64, EngineError> {
    let (count, sum) = decode_cover(bytes)?;
    if count != sum {
        return Err(invalid());
    }
    Ok(count)
}

impl Engine {
    /// Search the current main root. All query terms must occur on one entity.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Value>, EngineError> {
        self.search_at(MAIN_ROOT, query, limit)
    }

    /// Search on main, a draft or its internal replay root. Absent plugin means no results.
    pub fn search_at(
        &self,
        root: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Value>, EngineError> {
        self.check_known_root(root)?;
        let query = terms::query_terms(query);
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let snapshot = self.lexical_snapshot(root)?;
        snapshot.intersect(query, limit.clamp(1, 200))
    }

    /// Pin one main or draft view for a read-only, possibly multi-stage retrieval.
    pub fn search_snapshot(&self, root: &str) -> Result<SearchSnapshot, EngineError> {
        self.check_draft_root(root)?;
        self.lexical_snapshot(root)
    }

    fn lexical_snapshot(&self, root: &str) -> Result<SearchSnapshot, EngineError> {
        let view = self.volume().view(root)?;
        let defs = if root == MAIN_ROOT {
            self.registry().definitions_arc()
        } else {
            self.registry_in(view.record())?.definitions_arc()
        };
        let mut snapshot = SearchSnapshot {
            view,
            defs,
            scopes: Vec::new(),
            members: Default::default(),
            documents: 0,
            average: 0.0,
        };
        if snapshot.defs.public_projection(SEARCH_PROJECTION).is_none() {
            return Ok(snapshot);
        }
        if let Some(bytes) = snapshot.group(STATISTICS, KeyScalar::Int(0))? {
            let (count, total) = decode_cover(&bytes)?;
            if total < count {
                return Err(invalid());
            }
            snapshot.documents = count;
            snapshot.average = total as f64 / count as f64;
        }
        Ok(snapshot)
    }
}

impl SearchSnapshot {
    /// Intersect the current evidence set with the member rows in one named projection.
    /// Resolve the definition and validate the prefix even if no word matches.
    pub fn restrict_to(&mut self, projection: &str, key: Vec<Value>) -> Result<(), EngineError> {
        let namespace = match projection {
            crate::SYS_TIMELINE => crate::engine::sys_timeline_namespace(),
            SYS_BACKLINKS => sys_backlinks_namespace(),
            _ => self.namespace(projection)?.clone(),
        };
        let mut prefix = crate::read::parse_prefix(Some(&Value::Array(key)))
            .map_err(|error| PluginError::manifest(error.message))?;
        crate::engine::normalize_prefix(projection, &mut prefix);
        self.scopes.push((namespace, prefix));
        self.members.get_mut().clear();
        Ok(())
    }

    // A fragment may match many words. Membership belongs to the entity on this root.
    fn permits(&self, entity: EntityId) -> Result<bool, EngineError> {
        if self.scopes.is_empty() {
            return Ok(true);
        }
        if let Some(&allowed) = self.members.borrow().get(&entity) {
            return Ok(allowed);
        }
        let mut allowed = true;
        for (namespace, prefix) in &self.scopes {
            if !crate::membership::contains(&self.view, namespace, prefix, entity)? {
                allowed = false;
                break;
            }
        }
        self.members.borrow_mut().insert(entity, allowed);
        Ok(allowed)
    }

    /// Stable root for provenance, not part of a replayable search result.
    pub fn root(&self) -> String {
        self.view.root().hex()
    }

    fn namespace(&self, name: &str) -> Result<&ProjNamespace, EngineError> {
        self.defs
            .public_projection(name)
            .map(|stage| &stage.namespace)
            .ok_or_else(|| EngineError::UnknownProjection(name.into()))
    }

    fn group(&self, projection: &str, part: KeyScalar) -> Result<Option<Vec<u8>>, EngineError> {
        let ns = self.namespace(projection)?;
        let key = sum_key(ns, vec![KeyComponent::asc(part)])?;
        Ok(self.view.projection_get(ns, &key)?)
    }

    fn segment(&self, id: PassageId) -> Result<Option<Cv>, EngineError> {
        let key = IndexKey::new(
            vec![
                KeyComponent::asc(KeyScalar::Ref(id.entity)),
                KeyComponent::asc(KeyScalar::Int(id.segment)),
            ],
            id.entity,
        );
        self.view
            .projection_get(self.namespace(SEGMENTS)?, &key)?
            .map(|bytes| Cv::decode(&bytes).map_err(Into::into))
            .transpose()
    }

    /// Fetch evidence only through the corpus, including when reached from a relation.
    pub fn passage(&self, id: PassageId) -> Result<Option<Passage>, EngineError> {
        if self.documents == 0 || !self.permits(id.entity)? {
            return Ok(None);
        }
        let Some(mut part) = self.segment(id)? else {
            return Ok(None);
        };
        let first;
        let header = if id.segment == 0 {
            &part
        } else {
            first = self
                .segment(PassageId { segment: 0, ..id })?
                .ok_or_else(invalid)?;
            &first
        };
        let Some(Cv::String(schema)) = header.get("schema") else {
            return Err(invalid());
        };
        let schema = schema.clone();
        let title = match (header.get("field"), header.get("title")) {
            (Some(Cv::String(field)), _) if field == "title" => {
                let Some(Cv::String(s)) = header.get("text") else {
                    return Err(invalid());
                };
                s.clone()
            }
            (_, Some(Cv::String(s))) => s.clone(),
            _ => String::new(),
        };
        let map = part.as_map_mut().ok_or_else(invalid)?;
        let (Some(Cv::String(field)), Some(Cv::Int(start)), Some(Cv::String(text))) =
            (map.remove("field"), map.remove("start"), map.remove("text"))
        else {
            return Err(invalid());
        };
        let start = usize::try_from(start).map_err(|_| invalid())?;
        Ok(Some(Passage {
            id,
            schema,
            title,
            field,
            start,
            text,
        }))
    }

    fn scan(
        &self,
        projection: &str,
        window: &KeyWindow,
        mut visit: impl FnMut(IndexKey, &[u8]) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let ns = self.namespace(projection)?;
        let mut from = None;
        loop {
            let page =
                self.view
                    .projection_range(ns, window, ScanDir::Forward, from.as_ref(), PAGE)?;
            for row in page.rows {
                visit(row.key, &row.value)?;
            }
            let Some(key) = page.resume else {
                return Ok(());
            };
            from = Some(KeyBound::Exclusive(key));
        }
    }

    fn idf(&self, df: i64) -> Result<f64, EngineError> {
        if df > self.documents {
            return Err(invalid());
        }
        Ok(((self.documents as f64 + 1.0) / (df as f64 + 0.5)).ln())
    }

    // Prefix alternatives are one query slot. Keep only its strongest match per passage.
    fn postings(
        &self,
        window: &KeyWindow,
        eligible: impl Fn(PassageId) -> bool,
    ) -> Result<BTreeMap<PassageId, f64>, EngineError> {
        let mut weights = BTreeMap::new();
        self.scan(DF, window, |key, value| {
            let Some(KeyScalar::Text(word)) = key.parts.into_iter().next().map(|p| p.scalar) else {
                return Err(invalid());
            };
            weights.insert(word, self.idf(document_frequency(value)?)?);
            Ok(())
        })?;
        let mut scores = BTreeMap::new();
        if weights.is_empty() {
            return Ok(scores);
        }
        self.scan(SEARCH_PROJECTION, window, |key, value| {
            let [a, b, c] = key.parts.as_slice() else {
                return Err(invalid());
            };
            let (KeyScalar::Text(term), KeyScalar::Ref(entity), KeyScalar::Int(segment)) =
                (&a.scalar, &b.scalar, &c.scalar)
            else {
                return Err(invalid());
            };
            let id = PassageId {
                entity: *entity,
                segment: *segment,
            };
            if !eligible(id) || !self.permits(id.entity)? {
                return Ok(());
            }
            let Cv::List(row) = Cv::decode(value)? else {
                return Err(invalid());
            };
            let [Cv::Int(tf), Cv::Int(len), Cv::Int(boost)] = row.as_slice() else {
                return Err(invalid());
            };
            if *tf <= 0 || tf > len || *boost <= 0 {
                return Err(invalid());
            }
            let norm = 1.2 * (0.25 + 0.75 * *len as f64 / self.average);
            let weight = weights.get(term).ok_or_else(invalid)?;
            let score = weight * *boost as f64 * 2.2 * *tf as f64 / (*tf as f64 + norm);
            let entry = scores.entry(id).or_insert(0.0_f64);
            *entry = entry.max(score);
            Ok(())
        })?;
        Ok(scores)
    }

    fn intersect(&self, query: BTreeSet<String>, limit: usize) -> Result<Vec<Value>, EngineError> {
        if self.documents == 0 {
            return Ok(Vec::new());
        }
        // An entity can match a title and a late body passage. Do not reward repeated
        // copies of the same term across many segments. Keep the best excerpt separately.
        let mut rank = BTreeMap::<EntityId, f64>::new();
        let mut passages = BTreeMap::<PassageId, f64>::new();
        for (i, term) in query.into_iter().enumerate() {
            let hits = self.postings(&window(&term, true), |id| {
                i == 0 || rank.contains_key(&id.entity)
            })?;
            if hits.is_empty() {
                return Ok(Vec::new());
            }
            let mut best = BTreeMap::new();
            for (id, score) in hits {
                let max = best.entry(id.entity).or_insert(0.0_f64);
                *max = max.max(score);
                *passages.entry(id).or_default() += score;
            }
            for (entity, score) in &mut best {
                *score += rank.get(entity).copied().unwrap_or_default();
            }
            rank = best;
        }
        ranked(rank, limit)
            .into_iter()
            .map(|(entity, _)| {
                let range = PassageId { entity, segment: 0 }..=PassageId {
                    entity,
                    segment: i64::MAX,
                };
                let (id, _) = passages
                    .range(range)
                    .min_by(|a, b| b.1.total_cmp(a.1))
                    .ok_or_else(invalid)?;
                Ok(self.passage(*id)?.ok_or_else(invalid)?.as_json())
            })
            .collect()
    }

    /// OR over question terms, retaining distinct passages (including several of one article).
    pub fn candidates(
        &self,
        query: &str,
        exclude: &BTreeSet<EntityId>,
        limit: usize,
    ) -> Result<Vec<(Passage, f64)>, EngineError> {
        let terms = terms::query_terms(query);
        if terms.len() > 128 {
            return Err(PluginError::manifest("recall question exceeds 128 terms").into());
        }
        if self.documents == 0 {
            return Ok(Vec::new());
        }
        let mut scores = BTreeMap::new();
        for term in terms {
            for (id, score) in
                self.postings(&window(&term, true), |id| !exclude.contains(&id.entity))?
            {
                *scores.entry(id).or_default() += score;
            }
        }
        ranked(scores, limit)
            .into_iter()
            .map(|(id, score)| Ok((self.passage(id)?.ok_or_else(invalid)?, score)))
            .collect()
    }

    /// Discriminative non-query terms that can lead to another passage.
    pub fn activation_terms(
        &self,
        query: &str,
        text: &str,
    ) -> Result<Vec<(String, f64)>, EngineError> {
        let mut out = Vec::new();
        // 片段本身有界。先查每个候选词的 df，不能按字典序或词频截掉唯一的桥接词。
        for (term, weight) in terms::activation_terms(query, text) {
            let Some(bytes) = self.group(DF, KeyScalar::Text(term.clone()))? else {
                continue;
            };
            let df = document_frequency(&bytes)?;
            if df > 1 {
                out.push((term, weight * self.idf(df)?));
            }
        }
        Ok(out)
    }

    /// Exact expansion terms must not silently expand again through a word prefix.
    pub fn term_candidates(
        &self,
        term: &str,
        exclude: &BTreeSet<EntityId>,
        seen: &BTreeSet<PassageId>,
        limit: usize,
    ) -> Result<Vec<(PassageId, f64)>, EngineError> {
        let scores = self.postings(&window(term, false), |id| {
            !exclude.contains(&id.entity) && !seen.contains(&id)
        })?;
        Ok(ranked(scores, limit))
    }

    /// Read a reference column of an installed public relation. Optional plugins may be absent.
    pub fn related(
        &self,
        name: &str,
        entity: EntityId,
        field: &str,
        limit: usize,
    ) -> Result<Vec<EntityId>, EngineError> {
        let backlinks;
        let (ns, first) = if name == SYS_BACKLINKS {
            backlinks = sys_backlinks_namespace();
            (&backlinks, KeyScalar::Text(entity.to_string()))
        } else if let Some(stage) = self.defs.public_projection(name) {
            (&stage.namespace, KeyScalar::Ref(entity))
        } else {
            return Ok(Vec::new());
        };
        let prefix = KeyWindow::Prefix(vec![KeyComponent::asc(first)]);
        let page = self
            .view
            .projection_range(ns, &prefix, ScanDir::Forward, None, limit)?;
        let mut ids = Vec::new();
        for row in page.rows {
            if let Some(Cv::Ref(id)) = Cv::decode(&row.value)?.get(field) {
                ids.push(*id);
            }
        }
        Ok(ids)
    }

    /// Follow only typed references on the same visible head as the backlink projection.
    pub fn references(&self, entity: EntityId, limit: usize) -> Result<Vec<EntityId>, EngineError> {
        let heads = self.view.heads(&entity)?;
        let blocks = heads
            .iter()
            .map(|hash| self.view.block(hash)?.ok_or(StoreError::MissingBlock))
            .collect::<Result<Vec<_>, _>>()?;
        let Some(doc) = IndexedEntity::read(entity, &blocks) else {
            return Ok(Vec::new());
        };
        Ok(entity_references(entity, &doc)
            .into_iter()
            .map(|(id, _)| id)
            .take(limit)
            .collect())
    }

    /// All head hashes are preserved as provenance, including an unresolved fork.
    pub fn heads(&self, entity: EntityId) -> Result<Vec<BlockHash>, EngineError> {
        Ok(self.view.heads(&entity)?)
    }
}

fn ranked<K: Ord>(scores: BTreeMap<K, f64>, limit: usize) -> Vec<(K, f64)> {
    let mut rows: Vec<_> = scores.into_iter().collect();
    let order = |(a, x): &(K, f64), (b, y): &(K, f64)| y.total_cmp(x).then(a.cmp(b));
    if rows.len() > limit {
        rows.select_nth_unstable_by(limit, order);
        rows.truncate(limit);
    }
    rows.sort_unstable_by(order);
    rows
}
