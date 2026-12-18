//! Read-only discovery on a pinned Synap snapshot. Model calls never run on the engine thread.
mod decision;
mod expand;

pub use decision::Decision;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use synap_core::EntityId;
use synap_engine::EngineLibrary;
use synap_runtime::{EngineError, Passage, PassageId, SearchSnapshot};
use synap_tools::RecallArgs;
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

struct Question {
    text: String,
    source: Option<EntityId>,
    exclude: BTreeSet<EntityId>,
    limit: usize,
}

fn entity(text: &str) -> Result<EntityId, String> {
    text.parse()
        .map_err(|_| "expected an entity UUIDv7".to_owned())
}

impl Question {
    fn parse(args: &RecallArgs) -> Result<Self, String> {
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
        let (text, source) = match (&args.query, &args.source) {
            (Some(text), None) if !text.trim().is_empty() && text.len() <= 4096 => {
                (text.trim().to_owned(), None)
            }
            (None, Some(id)) => {
                let id = entity(id)?;
                // Exclude the whole source from expansion, including passages beyond the seeds.
                if !exclude.insert(id) {
                    return Err("source is excluded".into());
                }
                (String::new(), Some(id))
            }
            _ => {
                return Err(
                    "provide either a nonempty query (at most 4096 bytes) or a source UUID".into(),
                )
            }
        };
        Ok(Self {
            text,
            source,
            exclude,
            limit,
        })
    }

    fn initial(&self, view: &SearchSnapshot) -> Result<Vec<Evidence>, EngineError> {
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
        let hits = view.candidates(&self.text, &self.exclude, INITIAL)?;
        let top = hits.first().map_or(1.0, |hit| hit.1);
        hits.into_iter()
            .map(|(passage, score)| {
                Evidence::new(
                    view,
                    passage,
                    score / top,
                    json!({"kind":"bm25", "bm25":score}),
                )
            })
            .collect()
    }
}

struct Evidence {
    passage: Passage,
    heads: Vec<String>,
    path: Value,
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
            local,
            decision: None,
        })
    }

    fn score(&self) -> f64 {
        self.decision.unwrap_or(self.local)
    }

    fn into_json(self) -> Value {
        let mut value = self.passage.as_json();
        value["score"] = json!(self.score());
        value["heads"] = Value::Array(self.heads.into_iter().map(Value::String).collect());
        value["path"] = self.path;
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
    pub async fn run(&self, args: RecallArgs) -> Result<Value, String> {
        let question = Question::parse(&args)?;
        let model = self.decision_override.as_deref().filter(|_| args.decision);
        let use_saved = args.decision && model.is_none();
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
            let (view, service) = library
                .recall_snapshot(args.draft.as_deref(), use_saved)
                .map_err(|e| e.message)?;
            let saved = match transport {
                Some(pool) => {
                    let service =
                        service.ok_or("decision scoring is not configured on this node")?;
                    Some(Decision::from_service(service, &pool)?)
                }
                None => None,
            };
            let items = question.initial(&view).map_err(|e| e.to_string())?;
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
                let fresh = expand::expand(&view, &question, &items).map_err(|e| e.to_string())?;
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
            items.truncate(question.limit);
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
        result["results"] = Value::Array(items.into_iter().map(Evidence::into_json).collect());
        Ok(result)
    }
}
