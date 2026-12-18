//! Generate independent, bounded offers. Only indexed passages become evidence.
use super::{Evidence, Question, ADDED, SEEDS};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use synap_core::EntityId;
use synap_runtime::{EngineError, PassageId, SearchSnapshot, SYS_BACKLINKS};

const ACTIVATED: usize = 6;
const WINDOW: usize = 16;
const CONTEXTS: usize = 4;

struct Offer {
    id: PassageId,
    seed: PassageId,
    weight: f64,
    via: Via,
}

enum Via {
    Term(String),
    Link(&'static str),
    Peer(EntityId),
}

impl Offer {
    fn path(&self) -> serde_json::Value {
        let mut path = match &self.via {
            Via::Term(term) => json!({"kind":"term", "term":term}),
            Via::Link(kind) => json!({"kind":kind}),
            Via::Peer(context) => json!({"kind":"same_context", "context":context.to_string()}),
        };
        path["from"] = json!({"id":self.seed.entity.to_string(), "segment":self.seed.segment});
        path
    }
}

fn first(entity: EntityId) -> PassageId {
    PassageId { entity, segment: 0 }
}

type Lane = VecDeque<Offer>;

fn lexical(
    view: &SearchSnapshot,
    question: &Question,
    seeds: &[Evidence],
    seen: &BTreeSet<PassageId>,
) -> Result<Vec<Lane>, EngineError> {
    let mut weights = BTreeMap::new();
    for seed in seeds {
        for (term, tf_idf) in view.activation_terms(&question.text, &seed.passage.text)? {
            let weight = seed.score() * tf_idf;
            let activation = (weight, seed.passage.id, tf_idf);
            let best = weights.entry(term).or_insert(activation);
            if weight > best.0 {
                *best = activation;
            }
        }
    }
    let mut terms: Vec<_> = weights.into_iter().collect();
    terms.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
    let mut lanes: Vec<Lane> = Vec::new();
    // Normalizing only within a posting list makes every bridge equally good.
    // Compare productive terms locally, without leaking model scores into fallback.
    let mut strongest = 0.0_f64;
    for (term, (_, seed, strength)) in terms.into_iter().take(ACTIVATED) {
        let hits = view.term_candidates(&term, &question.exclude, seen, ADDED)?;
        let Some(&(_, top)) = hits.first() else {
            continue;
        };
        strongest = strongest.max(strength);
        lanes.push(
            hits.into_iter()
                .map(|(id, score)| Offer {
                    id,
                    seed,
                    weight: strength * (score / top),
                    via: Via::Term(term.clone()),
                })
                .collect(),
        );
    }
    for offer in lanes.iter_mut().flatten() {
        offer.weight = 0.75 * (offer.weight / strongest);
    }
    Ok(lanes)
}

fn structural(
    view: &SearchSnapshot,
    question: &Question,
    seeds: &[Evidence],
) -> Result<Vec<Lane>, EngineError> {
    let mut lanes = Vec::new();
    let mut visited = BTreeSet::new();
    for item in seeds {
        let seed = item.passage.id;
        let origin = seed.entity;
        let weight = 0.8 * item.local;
        let mut adjacent = Lane::new();
        for segment in [seed.segment - 1, seed.segment + 1] {
            if segment >= 0 {
                adjacent.push_back(Offer {
                    id: PassageId { segment, ..seed },
                    seed,
                    weight,
                    via: Via::Link("adjacent"),
                });
            }
        }
        lanes.push(adjacent);
        if !visited.insert(origin) {
            continue;
        }
        let mut links = |kind, ids: &[EntityId]| {
            lanes.push(
                ids.iter()
                    .map(|&id| Offer {
                        id: first(id),
                        seed,
                        weight,
                        via: Via::Link(kind),
                    })
                    .collect(),
            );
        };
        links(
            "attachment",
            &view.related("std/attachments", origin, "id", WINDOW)?,
        );
        links(
            "member",
            &view.related("synap.workspace/members", origin, "id", WINDOW)?,
        );
        let contexts = view.related(
            "synap.workspace/contexts_by_member",
            origin,
            "context",
            CONTEXTS,
        )?;
        links("context", &contexts);
        links(
            "backlink",
            &view.related(SYS_BACKLINKS, origin, "id", WINDOW)?,
        );
        links("reference", &view.references(origin, WINDOW)?);
        for context in contexts {
            // Never bridge through an opted-out, excluded or deleted context.
            if question.exclude.contains(&context) || view.passage(first(context))?.is_none() {
                continue;
            }
            let peers = view.related("synap.workspace/members", context, "id", WINDOW)?;
            lanes.push(
                peers
                    .into_iter()
                    .map(|id| Offer {
                        id: first(id),
                        seed,
                        weight: weight * 0.9,
                        via: Via::Peer(context),
                    })
                    .collect(),
            );
        }
    }
    Ok(lanes)
}

// Rotate after each offer. Continue merging reasons for admitted passages even
// after all slots are occupied, without reading additional passages past the cap.
fn next_offer(lanes: &mut VecDeque<Lane>) -> Option<Offer> {
    while let Some(mut lane) = lanes.pop_front() {
        if let Some(offer) = lane.pop_front() {
            if !lane.is_empty() {
                lanes.push_back(lane);
            }
            return Some(offer);
        }
    }
    None
}

pub(super) fn expand(
    view: &SearchSnapshot,
    question: &Question,
    items: &mut [Evidence],
) -> Result<Vec<Evidence>, EngineError> {
    let seeds = &items[..SEEDS.min(items.len())];
    let seen = items.iter().map(|item| item.passage.id).collect();
    let mut sources: [VecDeque<Lane>; 2] = [
        lexical(view, question, seeds, &seen)?.into(),
        structural(view, question, seeds)?.into(),
    ];
    let mut admitted: BTreeMap<_, _> = items
        .iter_mut()
        .map(|item| (item.passage.id, item))
        .collect();
    let mut extra: BTreeMap<PassageId, Evidence> = BTreeMap::new();
    while sources.iter().any(|s| !s.is_empty()) {
        for lanes in &mut sources {
            while let Some(offer) = next_offer(lanes) {
                if question.exclude.contains(&offer.id.entity) || offer.id == offer.seed {
                    continue;
                }
                if let Some(item) = admitted.get_mut(&offer.id) {
                    item.support(offer.weight, offer.path());
                } else if let Some(item) = extra.get_mut(&offer.id) {
                    item.support(offer.weight, offer.path());
                } else if extra.len() < ADDED {
                    if let Some(passage) = view.passage(offer.id)? {
                        let item = Evidence::new(view, passage, offer.weight, offer.path())?;
                        extra.insert(offer.id, item);
                        break;
                    }
                }
            }
        }
    }
    Ok(extra.into_values().collect())
}
