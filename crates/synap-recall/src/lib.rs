//! Read-only discovery on a pinned Synap snapshot. Model calls never run on the engine thread.
mod decision;
mod expand;
mod group;
mod question;

use question::Question;

pub use decision::Decision;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use synap_engine::EngineLibrary;
use synap_runtime::{EngineError, Passage, PassageId, SearchSnapshot};
use synap_tools::{RecallArgs, RecallGroup};
use tokio::task::spawn_blocking;

const INITIAL: usize = 24;
const SEEDS: usize = 4;
const PROTECTED: usize = 3;
const ADDED: usize = 16;

/// A scorer sees released text only. Each batch is independent; return one probability per
/// candidate in input order. Transport adapters must verify their answer keys and redact errors.
#[async_trait::async_trait]
pub trait EvidenceScorer: Send + Sync {
    async fn score(
        &self,
        query: &str,
        context: &[&str],
        candidates: &[&str],
    ) -> Result<Vec<f64>, String>;
}

/// The node owns both the library and the opt-in scoring destination. No tool can set a URL.
#[derive(Clone)]
pub struct Recall {
    library: Arc<EngineLibrary>,
    decision_override: Option<Arc<dyn EvidenceScorer>>,
    transport: Arc<decision::Transport>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl std::fmt::Debug for Recall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recall")
            .field("decision_override", &self.decision_override.is_some())
            .finish_non_exhaustive()
    }
}

struct Evidence {
    passage: Passage,
    heads: Vec<String>,
    path: Value,
    extra_paths: Vec<Value>,
    local: f64,
    decision: Option<f64>,
}

impl Evidence {
    fn new(
        view: &SearchSnapshot,
        passage: Passage,
        local: f64,
        path: Value,
    ) -> Result<Self, EngineError> {
        let heads = view
            .heads(passage.id.entity)?
            .into_iter()
            .map(|h| h.to_string())
            .collect();
        Ok(Self {
            passage,
            heads,
            path,
            extra_paths: Vec::new(),
            local,
            decision: None,
        })
    }

    // Preserve distinct reasons without treating two views of one fact as two votes.
    fn support(&mut self, weight: f64, mut path: Value) {
        if self.path == path || self.extra_paths.contains(&path) {
            return;
        }
        if weight > self.local {
            self.local = weight;
            std::mem::swap(&mut self.path, &mut path);
        }
        self.extra_paths.push(path);
    }

    fn score(&self) -> f64 {
        self.decision.unwrap_or(self.local)
    }

    fn into_json(self) -> Value {
        let mut value = self.passage.as_json();
        value["score"] = json!(self.score());
        value["heads"] = Value::Array(self.heads.into_iter().map(Value::String).collect());
        value["path"] = self.path;
        if !self.extra_paths.is_empty() {
            value["other_paths"] = Value::Array(self.extra_paths);
        }
        value
    }
}

fn rank(items: &mut [Evidence]) {
    items.sort_unstable_by(|a, b| {
        b.score()
            .total_cmp(&a.score())
            .then_with(|| b.local.total_cmp(&a.local))
            .then_with(|| a.passage.id.cmp(&b.passage.id))
    });
}

struct Scoring<'a> {
    model: Option<&'a dyn EvidenceScorer>,
    judgments: usize,
    warning: Option<String>,
}

impl Scoring<'_> {
    /// One batch per round. Never apply part of an answer or retry a failed destination.
    async fn judge(&mut self, query: &str, context: &[&str], texts: &[&str]) -> Option<Vec<f64>> {
        let scorer = self.model?;
        self.judgments += texts.len();
        let error = match scorer.score(query, context, texts).await {
            Ok(scores)
                if scores.len() == texts.len()
                    && scores.iter().all(|score| (0.0..=1.0).contains(score)) =>
            {
                return Some(scores)
            }
            Ok(_) => "invalid evidence scores".to_owned(),
            Err(error) => error,
        };
        self.warning = Some(error);
        self.model = None;
        None
    }

    async fn rescore(
        &mut self,
        question: &Question,
        retained: &mut Vec<Evidence>,
        fresh: &mut [Evidence],
        protected: &mut BTreeSet<PassageId>,
    ) {
        let seeds = retained.iter().take(SEEDS);
        let context: Vec<_> = seeds.clone().map(|e| e.passage.text.as_str()).collect();
        // A caller-supplied source is evidence, never a candidate to be judged or returned.
        let prompt = if question.source.is_some() {
            "Which passages add facts, corrections or context to the supplied source?"
        } else {
            protected.extend(seeds.map(|e| e.passage.id));
            &question.text
        };
        let texts = retained
            .iter()
            .filter(|e| protected.contains(&e.passage.id))
            .chain(fresh.iter())
            .map(|e| e.passage.text.as_str())
            .collect::<Vec<_>>();
        if let Some(scores) = self.judge(prompt, &context, &texts).await {
            // Only scores measured with the same evidence are comparable.
            retained.retain(|e| protected.contains(&e.passage.id));
            for (item, score) in retained.iter_mut().chain(fresh).zip(scores) {
                item.decision = Some(score);
            }
        } else {
            for item in retained {
                item.decision = None;
            }
        }
    }
}

impl Recall {
    /// An explicit scorer replaces the entire vault configuration, including credentials.
    /// Without one, only requests opting into scoring read the published service.
    pub fn new(
        library: Arc<EngineLibrary>,
        decision_override: Option<Arc<dyn EvidenceScorer>>,
    ) -> Self {
        Self {
            library,
            decision_override,
            transport: Arc::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }

    /// Read one snapshot. Invalid inputs and storage failures are errors; scorer failures are
    /// reported with the local ranking, never by reissuing a query against another root.
    pub async fn run(&self, mut args: RecallArgs) -> Result<Value, String> {
        let model = self.decision_override.as_deref().filter(|_| args.decision);
        let use_saved = args.decision && model.is_none();
        let draft = args.draft.take();
        let mut question = Question::parse(args)?;
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "recall is busy")?;
        let library = self.library.clone();
        let transport = use_saved.then(|| self.transport.clone());
        // Take the service from main in the same worker job that pins the evidence.
        // Even if a setting changes between the two judgments, neither round can switch hosts.
        let (view, saved, question, mut items, permit) = spawn_blocking(move || {
            let (mut view, service) = library
                .recall_snapshot(draft.as_deref(), use_saved)
                .map_err(|e| e.message)?;
            let saved = match transport {
                Some(pool) => {
                    let service =
                        service.ok_or("decision scoring is not configured on this node")?;
                    Some(Decision::from_service(service, &pool)?)
                }
                None => None,
            };
            let items = question.initial(&mut view)?;
            Ok::<_, String>((view, saved, question, items, permit))
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut scoring = Scoring {
            model: model.or_else(|| saved.as_ref().map(|s| s as &dyn EvidenceScorer)),
            judgments: 0,
            warning: None,
        };
        let root = view.root();
        let initial = items.len();
        let mut added = 0;
        let limit = question.limit;
        let grouping = question.group_by;
        if initial > 0 {
            let mut protected = BTreeSet::new();
            if scoring.model.is_some() && question.source.is_none() {
                protected.extend(items.iter().take(PROTECTED).map(|e| e.passage.id));
                let texts = items
                    .iter()
                    .map(|e| e.passage.text.as_str())
                    .collect::<Vec<_>>();
                if let Some(scores) = scoring.judge(&question.text, &[], &texts).await {
                    for (item, score) in items.iter_mut().zip(scores) {
                        item.decision = Some(score);
                    }
                    rank(&mut items);
                }
            }
            let (question, mut retained, mut fresh, _permit) = spawn_blocking(move || {
                let fresh = if question.reviewed.is_some() {
                    Vec::new()
                } else {
                    expand::expand(&view, &question, &mut items).map_err(|e| e.to_string())?
                };
                Ok::<_, String>((question, items, fresh, permit))
            })
            .await
            .map_err(|e| e.to_string())??;
            // No read transaction remains pinned during the final scoring request.
            added = fresh.len();
            if added != 0 && scoring.model.is_some() {
                scoring
                    .rescore(&question, &mut retained, &mut fresh, &mut protected)
                    .await;
            }
            if question.source.is_some() {
                retained.clear();
            }
            retained.append(&mut fresh);
            items = retained;
            rank(&mut items);
        }
        let mode = if scoring.warning.is_some() {
            "fallback"
        } else if scoring.judgments > 0 {
            "decision"
        } else {
            "local"
        };
        let mut result = json!({"snapshot":root,"scoring":mode,"warning":scoring.warning,"initial":initial,
            "expanded":added,"rounds":usize::from(added != 0),"judgments":scoring.judgments});
        let results = match grouping {
            RecallGroup::Entity => group::grouped(items, limit),
            RecallGroup::Passage => group::passages(items, limit),
        };
        result["results"] = Value::Array(results);
        Ok(result)
    }
}
