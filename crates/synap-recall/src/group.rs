//! Entity presentation for an already ranked evidence list.
//!
//! The caller orders `items` (highest score first). This module does not sort again and does not
//! change passage bytes, head lists, or path values; it only moves them into JSON.

use super::Evidence;
use serde_json::Value;
use std::collections::BTreeMap;
use synap_core::EntityId;

const CORPUS: &str = "corpus";

/// First place a non-empty corpus string was shown.
#[derive(Clone, Copy)]
struct Shown {
    entity: EntityId,
    group: usize,
    /// `None` is the group representative. `Some` indexes that group's `passages`.
    passage: Option<usize>,
}

struct Group {
    rep: Value,
    passages: Vec<Value>,
    passage_repeats: Vec<Vec<Value>>,
    repeats: Vec<Value>,
}

impl Group {
    fn into_json(self) -> Value {
        let mut rep = self.rep;
        let passages = self
            .passages
            .into_iter()
            .zip(self.passage_repeats)
            .map(|(mut passage, repeats)| {
                passage["repeats"] = Value::Array(repeats);
                passage
            })
            .collect();
        rep["passages"] = Value::Array(passages);
        rep["repeats"] = Value::Array(self.repeats);
        rep
    }
}

/// Move the best body to the first hit of its entity before truncating. Rotate only
/// that entity's slots, keeping every other source in place and all scores intact.
pub(super) fn passages(mut items: Vec<Evidence>, limit: usize) -> Vec<Value> {
    let mut bodies = BTreeMap::new();
    for (index, item) in items.iter().enumerate() {
        if item.passage.field == CORPUS {
            bodies.entry(item.passage.id.entity).or_insert(index);
        }
    }
    for index in (0..items.len()).rev() {
        if let Some(body) = bodies.get_mut(&items[index].passage.id.entity) {
            if index < *body {
                items.swap(index, *body);
                *body = index;
            }
        }
    }
    items
        .into_iter()
        .take(limit)
        .map(Evidence::into_json)
        .collect()
}

/// Group ranked evidence by entity, capped at `limit` groups.
///
/// # Ordering
///
/// A group keeps the position of that entity's first item. That is the highest score when `items`
/// was produced by `rank`. The representative's own `score` is not the sort key: a lower-scored
/// corpus still stands in front of a higher-scored title or tag on the same entity.
///
/// # Representative
///
/// The first `field == "corpus"` item of the entity, including an empty corpus. If the entity has
/// no corpus hit, the first item (a tag or title) is the representative. Every other item of that
/// entity is listed once, in input order, under `passages`.
///
/// # Repeated corpus
///
/// A non-empty `corpus` excerpt that is byte-identical to one already shown for a different entity
/// is not opened as another group and is not copied again as an excerpt. It is appended to
/// `repeats` on the passage that first showed that text (the representative, or one entry of
/// `passages`). Same-entity segments are never collapsed, even when the bytes match. Title, tags,
/// and empty corpus never match another entity.
///
/// After that collapse, tags and titles left on the later entity are not a new group. They are
/// nested on that entity's first repeat as `passages`, in input order, so a duplicate tag cannot
/// spend a `limit` slot ahead of a distinct corpus. A remaining corpus passage, including an empty
/// one, still opens its own group. Title and tag bytes are never removed just because they match.
///
/// `limit` counts groups only. A later copy of a corpus that is already shown still attaches to
/// that passage when the later entity does not itself fit. Unique corpus that would open a group
/// at or past `limit` is omitted; metadata nested on an already shown repeat is not.
///
/// # JSON
///
/// Each element is the representative's `Evidence::into_json` object (`id`, `segment`, `schema`,
/// `title`, `field`, `start`, `end`, `excerpt`, `score`, `heads`, `path`, and `other_paths` when
/// that passage has more than one path) plus:
///
/// - `passages`: the entity's other evidence, in input order, each with the same object shape plus
///   `repeats`.
/// - `repeats` and `passages[i].repeats`: one object per repeated corpus passage, in input order.
///   Same fields as `into_json`, including that passage's own id, heads, path, and byte offsets,
///   except `excerpt` (it is the canonical passage's excerpt). `other_paths` is present only when
///   non-empty, as in `into_json`. The first repeat of an entity whose other hits are only tags
///   or titles also has `passages`: those hits as `into_json` plus an empty `repeats` array.
///
/// `passages` and both `repeats` arrays are always present and may be empty.
pub(super) fn grouped(items: Vec<Evidence>, limit: usize) -> Vec<Value> {
    if limit == 0 || items.is_empty() {
        return Vec::new();
    }

    let mut order = Vec::new();
    let mut buckets: BTreeMap<EntityId, Vec<Evidence>> = BTreeMap::new();
    for item in items {
        let id = item.passage.id.entity;
        if let Some(bucket) = buckets.get_mut(&id) {
            bucket.push(item);
        } else {
            order.push(id);
            buckets.insert(id, vec![item]);
        }
    }

    let mut shown: BTreeMap<String, Shown> = BTreeMap::new();
    let mut groups = Vec::new();
    for id in order {
        let Some(bucket) = buckets.remove(&id) else {
            continue;
        };
        let mut kept = Vec::new();
        let mut collapsed = Vec::new();
        for item in bucket {
            if let Some(text) = corpus_text(&item) {
                if let Some(prior) = shown.get(text).copied() {
                    if prior.entity != id {
                        collapsed.push((prior, item));
                        continue;
                    }
                }
            }
            kept.push(item);
        }
        // A copied body must not leave a tags-only group that crowds out another corpus.
        let metadata_only =
            !collapsed.is_empty() && kept.iter().all(|item| item.passage.field != CORPUS);
        if metadata_only {
            let mut supporting = kept;
            for (index, (prior, item)) in collapsed.into_iter().enumerate() {
                let passages = if index == 0 {
                    std::mem::take(&mut supporting)
                } else {
                    Vec::new()
                };
                attach(&mut groups, prior, item, passages);
            }
            continue;
        }
        for (prior, item) in collapsed {
            attach(&mut groups, prior, item, Vec::new());
        }
        if kept.is_empty() || groups.len() >= limit {
            continue;
        }
        let index = groups.len();
        let rep_at = kept
            .iter()
            .position(|item| item.passage.field == CORPUS)
            .unwrap_or(0);
        let representative = kept.remove(rep_at);
        remember(&mut shown, &representative, id, index, None);
        let mut passages = Vec::with_capacity(kept.len());
        let mut passage_repeats = Vec::with_capacity(kept.len());
        for item in kept {
            remember(&mut shown, &item, id, index, Some(passages.len()));
            passages.push(item.into_json());
            passage_repeats.push(Vec::new());
        }
        groups.push(Group {
            rep: representative.into_json(),
            passages,
            passage_repeats,
            repeats: Vec::new(),
        });
    }
    groups.into_iter().map(Group::into_json).collect()
}

fn corpus_text(item: &Evidence) -> Option<&str> {
    let passage = &item.passage;
    if passage.field == CORPUS && !passage.text.is_empty() {
        Some(passage.text.as_str())
    } else {
        None
    }
}

fn remember(
    shown: &mut BTreeMap<String, Shown>,
    item: &Evidence,
    entity: EntityId,
    group: usize,
    passage: Option<usize>,
) {
    let Some(text) = corpus_text(item) else {
        return;
    };
    if shown.contains_key(text) {
        return;
    }
    shown.insert(
        text.to_owned(),
        Shown {
            entity,
            group,
            passage,
        },
    );
}

fn attach(groups: &mut [Group], prior: Shown, item: Evidence, supporting: Vec<Evidence>) {
    let mut repeat = repeat_json(item);
    if !supporting.is_empty() {
        let passages = supporting
            .into_iter()
            .map(|item| {
                let mut value = item.into_json();
                value["repeats"] = Value::Array(Vec::new());
                value
            })
            .collect();
        repeat["passages"] = Value::Array(passages);
    }
    let group = &mut groups[prior.group];
    match prior.passage {
        None => group.repeats.push(repeat),
        Some(index) => group.passage_repeats[index].push(repeat),
    }
}

/// Locator for a repeated corpus. The excerpt bytes already sit on the canonical passage.
fn repeat_json(item: Evidence) -> Value {
    let mut value = item.into_json();
    if let Some(map) = value.as_object_mut() {
        map.remove("excerpt");
    }
    value
}

#[cfg(test)]
fn evidence(
    entity: EntityId,
    segment: i64,
    field: &str,
    start: usize,
    text: &str,
    local: f64,
) -> Evidence {
    use serde_json::json;
    use synap_runtime::{Passage, PassageId};
    Evidence {
        passage: Passage {
            id: PassageId { entity, segment },
            schema: "mem/note@1".to_owned(),
            title: "note".to_owned(),
            field: field.to_owned(),
            start,
            text: text.to_owned(),
        },
        heads: vec![entity.to_string()],
        path: json!({"kind": "bm25", "bm25": local}),
        extra_paths: Vec::new(),
        local,
        decision: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{evidence, grouped};
    use serde_json::json;
    use synap_core::EntityId;

    fn entity(n: u8) -> EntityId {
        format!("018f2d3c-7c3a-7000-8000-0000000000{n:02x}")
            .parse()
            .unwrap()
    }

    fn id_of(entity: EntityId) -> String {
        entity.to_string()
    }

    #[test]
    fn passage_limit_shows_the_body_without_displacing_another_source() {
        let a = entity(1);
        let b = entity(2);
        let ranked = || {
            vec![
                evidence(a, 2, "tags", 0, "spark", 0.99),
                evidence(b, 0, "title", 0, "standalone", 0.95),
                evidence(a, 0, "title", 0, "indexed", 0.82),
                evidence(a, 1, "corpus", 0, "answer", 0.3),
                evidence(a, 3, "corpus", 6, "other", 0.1),
            ]
        };
        let first = super::passages(ranked(), 1);
        assert_eq!(first[0]["excerpt"], "answer");
        assert_eq!(first[0]["score"], 0.3);
        let all = super::passages(ranked(), 5);
        let shown: Vec<_> = all
            .iter()
            .map(|hit| hit["excerpt"].as_str().unwrap())
            .collect();
        assert_eq!(shown, ["answer", "standalone", "spark", "indexed", "other"]);
    }

    #[test]
    fn corpus_represents_the_entity_without_dropping_other_passages() {
        let entity = entity(1);
        let mut title = evidence(entity, 0, "title", 0, "题", 1.0);
        title.decision = Some(0.125);
        title.heads = vec!["h0".into(), "h1".into()];
        title.path = json!({"kind": "term", "term": "题"});
        title.extra_paths = vec![json!({"kind": "adjacent"})];
        title.passage.title = "显示".into();
        title.passage.schema = "mem/card@1".into();

        let mut tags = evidence(entity, 1, "tags", 3, "豆子", 0.5);
        tags.heads = vec!["tag-head".into()];
        tags.path = json!({"kind": "tag"});

        let mut body = evidence(entity, 2, "corpus", 4, "正文", 0.25);
        body.heads = vec!["body-head".into()];
        body.path = json!({"kind": "bm25", "bm25": 0.25});
        body.passage.title = "显示".into();
        body.passage.schema = "mem/card@1".into();

        let groups = grouped(vec![title, tags, body], 8);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group["id"], id_of(entity));
        assert_eq!(group["segment"], 2);
        assert_eq!(group["schema"], "mem/card@1");
        assert_eq!(group["title"], "显示");
        assert_eq!(group["field"], "corpus");
        assert_eq!(group["start"], 4);
        assert_eq!(group["end"], 10);
        assert_eq!(group["excerpt"], "正文");
        assert_eq!(group["score"], 0.25);
        assert_eq!(group["heads"], json!(["body-head"]));
        assert_eq!(group["path"], json!({"kind": "bm25", "bm25": 0.25}));
        assert!(group.get("other_paths").is_none());
        assert_eq!(group["repeats"], json!([]));

        let passages = group["passages"].as_array().unwrap();
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0]["field"], "title");
        assert_eq!(passages[0]["segment"], 0);
        assert_eq!(passages[0]["excerpt"], "题");
        assert_eq!(passages[0]["start"], 0);
        assert_eq!(passages[0]["end"], 3);
        assert_eq!(passages[0]["score"], 0.125);
        assert_eq!(passages[0]["heads"], json!(["h0", "h1"]));
        assert_eq!(passages[0]["path"], json!({"kind": "term", "term": "题"}));
        assert_eq!(passages[0]["other_paths"], json!([{"kind": "adjacent"}]));
        assert_eq!(passages[0]["schema"], "mem/card@1");
        assert_eq!(passages[0]["repeats"], json!([]));
        assert_eq!(passages[1]["field"], "tags");
        assert_eq!(passages[1]["excerpt"], "豆子");
        assert_eq!(passages[1]["start"], 3);
        assert_eq!(passages[1]["end"], 9);
        assert_eq!(passages[1]["heads"], json!(["tag-head"]));
        assert_eq!(passages[1]["path"], json!({"kind": "tag"}));
        assert!(passages[1].get("other_paths").is_none());
        assert_eq!(passages[1]["repeats"], json!([]));
    }

    #[test]
    fn group_order_follows_input_not_id_or_representative_score() {
        let later_id = entity(1);
        let earlier_id = entity(2);
        let earlier = evidence(earlier_id, 0, "tags", 0, "same-title", 0.25);
        let mut later = evidence(later_id, 0, "corpus", 0, "body", 1.0);
        later.passage.title = "same-title".into();
        let groups = grouped(vec![earlier, later], 8);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["id"], id_of(earlier_id));
        assert_eq!(groups[0]["field"], "tags");
        assert_eq!(groups[0]["score"], 0.25);
        assert_eq!(groups[1]["id"], id_of(later_id));
        assert_eq!(groups[1]["score"], 1.0);
        assert_eq!(groups[0]["repeats"], json!([]));
        assert_eq!(groups[1]["repeats"], json!([]));
    }

    #[test]
    fn identical_nonempty_corpus_collapses_across_entities() {
        let first = entity(1);
        let third = entity(3);
        let second = entity(2);
        let mut canonical = evidence(first, 0, "corpus", 0, "same", 1.0);
        canonical.passage.title = "甲".into();
        canonical.heads = vec!["ha".into()];

        let mut copy_c = evidence(third, 2, "corpus", 8, "same", 0.5);
        copy_c.passage.title = "丙".into();
        copy_c.passage.schema = "mem/other@1".into();
        copy_c.heads = vec!["hc".into()];
        copy_c.path = json!({"kind": "term", "term": "same"});
        copy_c.decision = Some(0.125);

        let mut copy_b = evidence(second, 1, "corpus", 4, "same", 0.5);
        copy_b.passage.title = "乙".into();
        copy_b.heads = vec!["hb".into()];
        copy_b.path = json!({"kind": "adjacent"});
        copy_b.extra_paths = vec![json!({"kind": "backlink"}), json!({"kind": "member"})];
        copy_b.decision = Some(0.25);

        let mut distinct = evidence(second, 0, "title", 0, "仍然保留", 0.125);
        distinct.passage.title = "乙".into();
        distinct.heads = vec!["hb-title".into()];

        let groups = grouped(vec![canonical, copy_c, copy_b, distinct], 8);
        assert_eq!(
            groups.len(),
            1,
            "a title left after collapse is not its own group"
        );
        assert_eq!(groups[0]["id"], id_of(first));
        assert_eq!(groups[0]["excerpt"], "same");
        assert_eq!(groups[0]["title"], "甲");
        assert_eq!(groups[0]["heads"], json!(["ha"]));
        assert_eq!(groups[0]["passages"], json!([]));

        let repeats = groups[0]["repeats"].as_array().unwrap();
        assert_eq!(repeats.len(), 2);
        assert_eq!(repeats[0]["id"], id_of(third));
        assert_eq!(repeats[0]["segment"], 2);
        assert_eq!(repeats[0]["start"], 8);
        assert_eq!(repeats[0]["end"], 12);
        assert_eq!(repeats[0]["field"], "corpus");
        assert_eq!(repeats[0]["schema"], "mem/other@1");
        assert_eq!(repeats[0]["title"], "丙");
        assert_eq!(repeats[0]["score"], 0.125);
        assert_eq!(repeats[0]["heads"], json!(["hc"]));
        assert_eq!(repeats[0]["path"], json!({"kind": "term", "term": "same"}));
        assert!(repeats[0].get("excerpt").is_none());
        assert!(repeats[0].get("other_paths").is_none());

        assert_eq!(repeats[1]["id"], id_of(second));
        assert_eq!(repeats[1]["segment"], 1);
        assert_eq!(repeats[1]["start"], 4);
        assert_eq!(repeats[1]["end"], 8);
        assert_eq!(repeats[1]["title"], "乙");
        assert_eq!(repeats[1]["score"], 0.25);
        assert_eq!(repeats[1]["heads"], json!(["hb"]));
        assert_eq!(repeats[1]["path"], json!({"kind": "adjacent"}));
        assert_eq!(
            repeats[1]["other_paths"],
            json!([{"kind": "backlink"}, {"kind": "member"}])
        );
        assert!(repeats[1].get("excerpt").is_none());
        assert!(repeats[0].get("passages").is_none());
        let nested = repeats[1]["passages"].as_array().unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0]["id"], id_of(second));
        assert_eq!(nested[0]["field"], "title");
        assert_eq!(nested[0]["excerpt"], "仍然保留");
        assert_eq!(nested[0]["heads"], json!(["hb-title"]));
        assert_eq!(nested[0]["score"], 0.125);
        assert_eq!(nested[0]["repeats"], json!([]));
    }

    #[test]
    fn secondary_corpus_carries_repeats_of_that_excerpt() {
        let owner = entity(1);
        let other = entity(2);
        let alpha = evidence(owner, 0, "corpus", 0, "alpha", 1.0);
        let beta = evidence(owner, 1, "corpus", 1, "beta", 0.5);
        let mut copy = evidence(other, 3, "corpus", 9, "beta", 0.25);
        copy.heads = vec!["copy".into()];
        copy.path = json!({"kind": "peer"});

        let groups = grouped(vec![alpha, beta, copy], 8);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["excerpt"], "alpha");
        assert_eq!(groups[0]["repeats"], json!([]));
        let passages = groups[0]["passages"].as_array().unwrap();
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0]["excerpt"], "beta");
        assert_eq!(passages[0]["segment"], 1);
        assert_eq!(passages[0]["end"], 5);
        let repeats = passages[0]["repeats"].as_array().unwrap();
        assert_eq!(repeats.len(), 1);
        assert_eq!(repeats[0]["id"], id_of(other));
        assert_eq!(repeats[0]["segment"], 3);
        assert_eq!(repeats[0]["start"], 9);
        assert_eq!(repeats[0]["end"], 13);
        assert_eq!(repeats[0]["heads"], json!(["copy"]));
        assert_eq!(repeats[0]["path"], json!({"kind": "peer"}));
        assert!(repeats[0].get("excerpt").is_none());
    }

    #[test]
    fn duplicate_corpus_does_not_swallow_a_different_corpus() {
        let owner = entity(1);
        let other = entity(2);
        let alpha = evidence(owner, 0, "corpus", 0, "alpha", 1.0);
        let copied = evidence(other, 0, "corpus", 0, "alpha", 0.5);
        let fresh = evidence(other, 1, "corpus", 0, "gamma", 0.25);
        let groups = grouped(vec![alpha, copied, fresh], 8);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["excerpt"], "alpha");
        assert_eq!(groups[0]["repeats"].as_array().unwrap().len(), 1);
        assert_eq!(groups[0]["repeats"][0]["id"], id_of(other));
        assert_eq!(groups[1]["id"], id_of(other));
        assert_eq!(groups[1]["excerpt"], "gamma");
        assert_eq!(groups[1]["field"], "corpus");
        assert_eq!(groups[1]["passages"], json!([]));
        assert_eq!(groups[1]["repeats"], json!([]));
    }

    #[test]
    fn title_tags_and_empty_or_near_corpus_stay_distinct() {
        let a = entity(1);
        let b = entity(2);
        let pairs = [("title", "same"), ("tags", "same"), ("corpus", "")];
        for (field, text) in pairs {
            let left = evidence(a, 0, field, 0, text, 1.0);
            let mut right = evidence(b, 1, field, 2, text, 0.5);
            right.passage.title = "same".into();
            let groups = grouped(vec![left, right], 8);
            assert_eq!(groups.len(), 2, "{field} {text:?} must not collapse");
            assert_eq!(groups[0]["repeats"], json!([]));
            assert_eq!(groups[1]["repeats"], json!([]));
            assert_eq!(groups[0]["id"], id_of(a));
            assert_eq!(groups[1]["id"], id_of(b));
        }

        let mut titled = evidence(b, 0, "title", 0, "same", 0.5);
        titled.passage.title = "same".into();
        let mixed = grouped(vec![evidence(a, 0, "corpus", 0, "same", 1.0), titled], 8);
        assert_eq!(mixed.len(), 2);
        assert_eq!(mixed[0]["repeats"], json!([]));
        assert_eq!(mixed[1]["field"], "title");

        let spacing = grouped(
            vec![
                evidence(a, 0, "corpus", 0, " ", 1.0),
                evidence(b, 0, "corpus", 1, " ", 0.5),
            ],
            8,
        );
        assert_eq!(spacing.len(), 1);
        assert_eq!(spacing[0]["excerpt"], " ");
        assert_eq!(spacing[0]["repeats"][0]["start"], 1);
        assert!(spacing[0]["repeats"][0].get("excerpt").is_none());

        let newline = grouped(
            vec![
                evidence(a, 0, "corpus", 0, "a", 1.0),
                evidence(b, 0, "corpus", 0, "a\n", 0.5),
            ],
            8,
        );
        assert_eq!(newline.len(), 2);

        let composed = grouped(
            vec![
                evidence(a, 0, "corpus", 0, "é", 1.0),
                evidence(b, 0, "corpus", 0, "e\u{0301}", 0.5),
            ],
            8,
        );
        assert_eq!(composed.len(), 2);
        assert_eq!(composed[0]["excerpt"], "é");
        assert_eq!(composed[1]["excerpt"], "e\u{0301}");
    }

    #[test]
    fn same_entity_keeps_every_identical_segment() {
        let entity = entity(1);
        let first = evidence(entity, 0, "corpus", 0, "same", 1.0);
        let second = evidence(entity, 1, "corpus", 6, "same", 0.5);
        let groups = grouped(vec![first, second], 8);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["segment"], 0);
        assert_eq!(groups[0]["excerpt"], "same");
        assert_eq!(groups[0]["repeats"], json!([]));
        let passages = groups[0]["passages"].as_array().unwrap();
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0]["segment"], 1);
        assert_eq!(passages[0]["start"], 6);
        assert_eq!(passages[0]["end"], 10);
        assert_eq!(passages[0]["excerpt"], "same");
        assert_eq!(passages[0]["repeats"], json!([]));
    }

    #[test]
    fn empty_corpus_still_outranks_title() {
        let entity = entity(1);
        let title = evidence(entity, 0, "title", 0, "题", 1.0);
        let empty = evidence(entity, 1, "corpus", 0, "", 0.25);
        let groups = grouped(vec![title, empty], 4);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["field"], "corpus");
        assert_eq!(groups[0]["excerpt"], "");
        assert_eq!(groups[0]["end"], 0);
        assert_eq!(groups[0]["passages"][0]["field"], "title");
    }

    #[test]
    fn limit_counts_groups_and_keeps_repeats_of_groups_that_fit() {
        assert!(grouped(Vec::new(), 4).is_empty());
        let a = entity(1);
        let b = entity(2);
        let c = entity(3);
        let items = || {
            vec![
                evidence(a, 0, "corpus", 0, "alpha", 1.0),
                evidence(b, 0, "corpus", 0, "beta", 0.5),
                evidence(c, 0, "corpus", 2, "alpha", 0.25),
                evidence(c, 1, "title", 0, "later", 0.125),
            ]
        };
        let one = grouped(items(), 1);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0]["excerpt"], "alpha");
        assert_eq!(one[0]["repeats"].as_array().unwrap().len(), 1);
        assert_eq!(one[0]["repeats"][0]["id"], id_of(c));
        assert_eq!(one[0]["repeats"][0]["start"], 2);
        assert_eq!(one[0]["repeats"][0]["end"], 7);
        assert!(one[0]["repeats"][0].get("excerpt").is_none());
        assert_eq!(one[0]["repeats"][0]["passages"][0]["field"], "title");
        assert_eq!(one[0]["repeats"][0]["passages"][0]["excerpt"], "later");

        let two = grouped(items(), 2);
        assert_eq!(two.len(), 2);
        assert_eq!(two[0]["excerpt"], "alpha");
        assert_eq!(two[1]["id"], id_of(b));
        assert_eq!(two[1]["excerpt"], "beta");
        assert!(two.iter().all(|group| group["id"] != id_of(c)));

        assert!(grouped(vec![evidence(a, 0, "corpus", 0, "alpha", 1.0)], 0).is_empty());
    }

    #[test]
    fn higher_ranked_corpus_is_representative_among_several() {
        let entity = entity(1);
        let best = evidence(entity, 1, "corpus", 0, "first-body", 0.5);
        let worse = evidence(entity, 2, "corpus", 0, "second-body", 0.25);
        let title = evidence(entity, 0, "title", 0, "题", 1.0);
        let groups = grouped(vec![title, best, worse], 3);
        assert_eq!(groups[0]["excerpt"], "first-body");
        assert_eq!(groups[0]["segment"], 1);
        let passages = &groups[0]["passages"];
        assert_eq!(passages[0]["excerpt"], "题");
        assert_eq!(passages[1]["excerpt"], "second-body");
    }

    #[test]
    fn duplicate_tags_do_not_crowd_out_a_distinct_corpus() {
        let a = entity(1);
        let b = entity(2);
        let c = entity(3);
        // Already ranked. A and B share a body and a tag; C's body is different.
        // Each entity matches on both the tag and the body.
        let shared = vec![
            evidence(a, 0, "corpus", 0, "shared-body", 1.0),
            evidence(a, 1, "tags", 0, "shared-tag", 0.5),
            evidence(a, 2, "title", 0, "甲", 0.25),
            evidence(b, 0, "corpus", 4, "shared-body", 0.125),
            evidence(b, 1, "tags", 0, "shared-tag", 0.0625),
            evidence(b, 2, "title", 0, "乙", 0.03125),
            evidence(c, 0, "corpus", 0, "other-body", 0.015625),
            evidence(c, 1, "tags", 0, "shared-tag", 0.0078125),
        ];
        let groups = grouped(shared, 2);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["id"], id_of(a));
        assert_eq!(groups[0]["field"], "corpus");
        assert_eq!(groups[0]["excerpt"], "shared-body");
        assert_eq!(groups[0]["passages"][0]["excerpt"], "shared-tag");
        assert_eq!(groups[0]["passages"][0]["id"], id_of(a));
        assert_eq!(groups[0]["passages"][1]["field"], "title");
        assert_eq!(groups[0]["passages"][1]["excerpt"], "甲");
        let repeats = groups[0]["repeats"].as_array().unwrap();
        assert_eq!(repeats.len(), 1);
        assert_eq!(repeats[0]["id"], id_of(b));
        assert_eq!(repeats[0]["start"], 4);
        assert_eq!(repeats[0]["end"], 15);
        assert!(repeats[0].get("excerpt").is_none());
        assert_eq!(repeats[0]["passages"][0]["field"], "tags");
        assert_eq!(repeats[0]["passages"][0]["excerpt"], "shared-tag");
        assert_eq!(repeats[0]["passages"][0]["id"], id_of(b));
        assert_eq!(repeats[0]["passages"][1]["field"], "title");
        assert_eq!(repeats[0]["passages"][1]["excerpt"], "乙");
        assert_eq!(repeats[0]["passages"][1]["id"], id_of(b));
        assert_eq!(groups[1]["id"], id_of(c));
        assert_eq!(groups[1]["excerpt"], "other-body");
        assert_eq!(groups[1]["passages"][0]["excerpt"], "shared-tag");
        assert_eq!(groups[1]["passages"][0]["id"], id_of(c));

        // B's own other body still opens a group; the copied body does not replace it.
        let kept = grouped(
            vec![
                evidence(a, 0, "corpus", 0, "shared-body", 1.0),
                evidence(b, 0, "corpus", 0, "shared-body", 0.5),
                evidence(b, 1, "corpus", 0, "gamma", 0.25),
                evidence(b, 2, "tags", 0, "shared-tag", 0.125),
                evidence(c, 0, "corpus", 0, "other-body", 0.0625),
            ],
            2,
        );
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0]["id"], id_of(a));
        assert_eq!(kept[0]["excerpt"], "shared-body");
        assert_eq!(kept[0]["repeats"][0]["id"], id_of(b));
        assert!(kept[0]["repeats"][0].get("passages").is_none());
        assert_eq!(kept[1]["id"], id_of(b));
        assert_eq!(kept[1]["excerpt"], "gamma");
        assert_eq!(kept[1]["passages"][0]["excerpt"], "shared-tag");
        assert!(kept.iter().all(|group| group["excerpt"] != "other-body"));
    }
}
