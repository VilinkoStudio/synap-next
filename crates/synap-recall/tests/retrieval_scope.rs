//! Regression coverage for scoped/reviewed retrieval, hints, grouping and multipath merges.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use synap_core::EntityId;
use synap_engine::{open_session, EngineLibrary, Session};
use synap_recall::{EvidenceScorer, Recall};
use synap_surface::{DraftCommand, Library, VaultFacts};
use synap_tools::RecallArgs;
use tempfile::TempDir;

const OUTSIDER_BODY: &str = "meridian outsidebatchmarker meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian meridian";

#[derive(Clone, Debug)]
struct SeenCall {
    query: String,
    context: Vec<String>,
    candidates: Vec<String>,
}

#[derive(Default)]
struct Capture {
    calls: Mutex<Vec<SeenCall>>,
}

impl Capture {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn calls(&self) -> Vec<SeenCall> {
        self.calls.lock().expect("capture lock poisoned").clone()
    }
}

#[async_trait::async_trait]
impl EvidenceScorer for Capture {
    async fn score(
        &self,
        query: &str,
        context: &[&str],
        candidates: &[&str],
    ) -> Result<Vec<f64>, String> {
        self.calls
            .lock()
            .expect("capture lock poisoned")
            .push(SeenCall {
                query: query.to_owned(),
                context: context.iter().map(|text| (*text).to_owned()).collect(),
                candidates: candidates.iter().map(|text| (*text).to_owned()).collect(),
            });
        Ok(vec![0.5; candidates.len()])
    }
}

fn args(value: Value) -> RecallArgs {
    serde_json::from_value(value).expect("valid recall args")
}

fn open_vault(name: &str) -> (TempDir, Session) {
    let temp = tempfile::tempdir().expect("tempdir");
    let session = open_session(&temp.path().join(name), name).expect("open session");
    (temp, session)
}

fn record(library: &EngineLibrary, body: &str) -> String {
    library
        .create_entity("std/record@1", json!({"body": body}))
        .expect("create record")
}

fn result_ids(result: &Value) -> Vec<String> {
    result["results"]
        .as_array()
        .expect("results array")
        .iter()
        .map(|item| item["id"].as_str().expect("result id").to_owned())
        .collect()
}

fn assert_ids_eq(result: &Value, expected: &[&str]) {
    let mut got = result_ids(result);
    got.sort();
    let mut want: Vec<String> = expected.iter().map(|id| (*id).to_owned()).collect();
    want.sort();
    assert_eq!(got, want, "unexpected result ids in {result}");
}

fn assert_absent(value: &Value, markers: &[&str]) {
    let encoded = value.to_string();
    for marker in markers {
        assert!(!encoded.contains(marker), "{marker} leaked into {encoded}");
    }
}

fn assert_calls_absent(calls: &[SeenCall], markers: &[&str]) {
    for call in calls {
        for marker in markers {
            assert!(
                !call.query.contains(marker),
                "{marker} leaked into scorer query {}",
                call.query
            );
            for text in call.context.iter().chain(call.candidates.iter()) {
                assert!(!text.contains(marker), "{marker} sent to scorer in {text}");
            }
        }
    }
}

#[derive(Default)]
struct Batch {
    ops: Vec<Value>,
    binds: BTreeMap<String, usize>,
}

impl Batch {
    fn new() -> Self {
        Self::default()
    }

    fn construct(&mut self, bind: &str, schema: &str, args: Value) {
        let index = self.ops.len();
        self.ops.push(json!({
            "op": "construct",
            "schema": schema,
            "args": args,
            "bind": bind,
        }));
        assert!(
            self.binds.insert(bind.to_owned(), index).is_none(),
            "repeated bind {bind}"
        );
    }

    fn construct_anonymous(&mut self, schema: &str, args: Value) {
        self.ops
            .push(json!({"op": "construct", "schema": schema, "args": args}));
    }

    fn call(&mut self, entity: &str, trait_name: &str, method: &str, args: Value) {
        self.ops.push(json!({
            "op": "call",
            "entity": entity,
            "trait": trait_name,
            "method": method,
            "args": args,
        }));
    }

    fn run(&self, library: &EngineLibrary) -> (String, Vec<String>) {
        let draft = library.draft(DraftCommand::Open).expect("open draft")["id"]
            .as_str()
            .expect("draft id")
            .to_owned();
        let report = library
            .draft(DraftCommand::Batch {
                id: draft.clone(),
                ops: Value::Array(self.ops.clone()),
            })
            .expect("batch into draft");
        let mut results = BTreeMap::new();
        for row in report["results"].as_array().expect("batch results") {
            let index = row["index"].as_u64().expect("batch result index") as usize;
            let entity = row["entity"]
                .as_str()
                .expect("batch result entity")
                .to_owned();
            results.insert(index, entity);
        }
        let ids = (0..self.ops.len())
            .map(|index| results[&index].clone())
            .collect();
        (draft, ids)
    }

    fn id<'a>(&self, ids: &'a [String], bind: &str) -> &'a str {
        let index = self
            .binds
            .get(bind)
            .unwrap_or_else(|| panic!("unknown bind {bind}"));
        ids[*index].as_str()
    }
}

fn batch_ref(name: &str) -> Value {
    json!({"$ref": {"$batch": name}})
}

#[tokio::test]
async fn scope_filters_strong_outsiders_source_and_expansions() {
    let (_temp, session) = open_vault("retrieval-scope");
    let library = session.library.clone();
    let mut batch = Batch::new();
    batch.construct("ctx", "std/context@1", json!({"title": "scopectx"}));
    batch.construct("in_term", "std/record@1", json!({"body": "quasar lantern"}));
    batch.construct(
        "in_ref",
        "std/record@1",
        json!({"body": "reference evidence anchor"}),
    );
    batch.construct(
        "out_term",
        "std/record@1",
        json!({"body": "quasar outside"}),
    );
    batch.construct(
        "out_ref",
        "std/record@1",
        json!({"body": "outside reference"}),
    );
    batch.construct(
        "out_source",
        "std/record@1",
        json!({"body": "sourcemarker outside"}),
    );
    batch.construct(
        "seed",
        "std/record@1",
        json!({
            "body": "meridian quasar alpha beta gamma delta",
            "attributes": {"see": [batch_ref("in_ref"), batch_ref("out_ref")]},
        }),
    );
    for _ in 0..30 {
        batch.construct_anonymous("std/record@1", json!({"body": OUTSIDER_BODY}));
    }
    batch.call(
        "ctx",
        "std/Context@1",
        "set_members",
        json!({
            "members": [batch_ref("seed"), batch_ref("in_term"), batch_ref("in_ref")],
        }),
    );
    let (draft, ids) = batch.run(&library);
    let ctx = batch.id(&ids, "ctx").to_owned();
    let seed = batch.id(&ids, "seed").to_owned();
    let in_term = batch.id(&ids, "in_term").to_owned();
    let in_ref = batch.id(&ids, "in_ref").to_owned();
    let out_source = batch.id(&ids, "out_source").to_owned();
    let outsiders = ids[7..37].to_vec();
    assert_eq!(outsiders.len(), 30);

    let scope = json!({
        "projection": "synap.workspace/members",
        "key": [{"$ref": ctx.as_str()}],
    });
    let recall = Recall::new(library.clone(), None);

    // Thirty stronger hits consume every initial slot without scope; only the member seed
    // survives once the membership prefix is applied.
    let unscoped = recall
        .run(args(json!({
            "query": "meridian",
            "draft": draft.as_str(),
            "limit": 20,
        })))
        .await
        .expect("unscoped recall");
    assert_eq!(unscoped["initial"], json!(24));
    assert!(
        !result_ids(&unscoped).iter().any(|id| id == &seed),
        "outsiders must outrank the seed without scope: {unscoped}"
    );

    let scoped = recall
        .run(args(json!({
            "query": "meridian",
            "draft": draft.as_str(),
            "scope": scope.clone(),
        })))
        .await
        .expect("scoped recall");
    assert_eq!(scoped["initial"], json!(1));
    assert_eq!(scoped["expanded"], json!(2));
    assert_eq!(scoped["rounds"], json!(1));
    assert_ids_eq(&scoped, &[&seed, &in_ref, &in_term]);
    assert_absent(&scoped, &["outside", "sourcemarker"]);
    let results = scoped["results"].as_array().expect("results");
    let primitive = results
        .iter()
        .find(|item| item["id"] == json!(in_ref.as_str()))
        .expect("referenced member");
    assert_eq!(primitive["path"]["kind"], json!("reference"));
    let term = results
        .iter()
        .find(|item| item["id"] == json!(in_term.as_str()))
        .expect("term-expanded member");
    assert_eq!(term["path"]["kind"], json!("term"));
    for outsider in &outsiders {
        assert!(
            !result_ids(&scoped).iter().any(|id| id == outsider),
            "outsider {outsider} leaked into {scoped}"
        );
    }

    let hidden_source = recall
        .run(args(json!({
            "source": out_source.as_str(),
            "draft": draft.as_str(),
            "scope": scope.clone(),
        })))
        .await
        .expect("out-of-scope source is filtered");
    assert_eq!(hidden_source["initial"], json!(0));
    assert!(result_ids(&hidden_source).is_empty());

    let source_expansion = recall
        .run(args(json!({
            "source": seed.as_str(),
            "draft": draft.as_str(),
            "scope": scope,
        })))
        .await
        .expect("scoped source recall");
    assert_eq!(source_expansion["initial"], json!(1));
    assert_eq!(source_expansion["expanded"], json!(2));
    assert_ids_eq(&source_expansion, &[&in_ref, &in_term]);
    assert_absent(&source_expansion, &["outside", "sourcemarker"]);
}

#[tokio::test]
async fn excluded_context_is_never_sent_or_returned() {
    let (_temp, session) = open_vault("retrieval-excluded");
    let library = session.library.clone();
    let mut batch = Batch::new();
    batch.construct(
        "ctx",
        "std/context@1",
        json!({
            "title": "excludedcontextmarker",
            "body": "meridian excludedcontextmarker",
        }),
    );
    batch.construct("seed", "std/record@1", json!({"body": "meridian"}));
    batch.construct("peer", "std/record@1", json!({"body": "otherfact"}));
    batch.call(
        "ctx",
        "std/Context@1",
        "set_members",
        json!({"members": [batch_ref("seed"), batch_ref("peer")]}),
    );
    let (draft, ids) = batch.run(&library);
    let ctx = batch.id(&ids, "ctx").to_owned();
    let seed = batch.id(&ids, "seed").to_owned();
    let peer = batch.id(&ids, "peer").to_owned();

    let capture = Capture::new();
    let recall = Recall::new(library.clone(), Some(capture.clone()));
    let result = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "draft": draft.as_str(),
            "exclude": [ctx.as_str()],
        })))
        .await
        .expect("recall with excluded context");
    let calls = capture.calls();
    assert_eq!(
        calls.len(),
        1,
        "excluded context must not open a round: {calls:?}"
    );
    assert_eq!(calls[0].query, "meridian");
    assert!(calls[0].context.is_empty());
    assert_eq!(calls[0].candidates, vec!["meridian".to_owned()]);
    assert_eq!(result_ids(&result), vec![seed.clone()]);
    assert_eq!(result["initial"], json!(1));
    assert_eq!(result["expanded"], json!(0));
    assert_eq!(result["rounds"], json!(0));

    let forbidden = [ctx.as_str(), peer.as_str(), "excludedcontextmarker"];
    assert_absent(&result, &forbidden);
    assert_calls_absent(&calls, &forbidden);
}

#[tokio::test]
async fn decision_scope_narrows_both_rounds_without_derived_context_leak() {
    let (_temp, session) = open_vault("retrieval-decision-scope");
    let library = session.library.clone();
    let mut batch = Batch::new();
    batch.construct(
        "wide_ctx",
        "std/context@1",
        json!({
            "title": "meridian widecontextmarker",
            "body": "widecontextbody",
        }),
    );
    batch.construct(
        "narrow_ctx",
        "std/context@1",
        json!({"title": "narrowcontext"}),
    );
    batch.construct(
        "seed",
        "std/record@1",
        json!({"body": "meridian quasar alpha beta gamma delta"}),
    );
    batch.construct(
        "narrow_peer",
        "std/record@1",
        json!({"body": "quasar lantern"}),
    );
    batch.construct(
        "wide_peer",
        "std/record@1",
        json!({"body": "meridian widepeermarker"}),
    );
    for _ in 0..30 {
        batch.construct_anonymous("std/record@1", json!({"body": OUTSIDER_BODY}));
    }
    batch.call(
        "wide_ctx",
        "std/Context@1",
        "set_members",
        json!({
            "members": [
                batch_ref("seed"),
                batch_ref("narrow_peer"),
                batch_ref("wide_peer"),
                batch_ref("wide_ctx"),
            ],
        }),
    );
    batch.call(
        "narrow_ctx",
        "std/Context@1",
        "set_members",
        json!({"members": [batch_ref("seed"), batch_ref("narrow_peer")]}),
    );
    let (draft, ids) = batch.run(&library);
    let wide_ctx = batch.id(&ids, "wide_ctx").to_owned();
    let narrow_ctx = batch.id(&ids, "narrow_ctx").to_owned();
    let seed = batch.id(&ids, "seed").to_owned();
    let narrow_peer = batch.id(&ids, "narrow_peer").to_owned();
    let wide_peer = batch.id(&ids, "wide_peer").to_owned();
    let outsiders = ids[5..35].to_vec();
    assert_eq!(outsiders.len(), 30);

    let scope = json!({
        "projection": "synap.workspace/members",
        "key": [{"$ref": wide_ctx.as_str()}],
    });
    let decision_scope = json!({
        "projection": "synap.workspace/members",
        "key": [{"$ref": narrow_ctx.as_str()}],
    });
    let capture = Capture::new();
    let recall = Recall::new(library.clone(), Some(capture.clone()));

    let broad = recall
        .run(args(json!({
            "query": "meridian",
            "draft": draft.as_str(),
            "scope": scope.clone(),
            "limit": 20,
        })))
        .await
        .expect("scope-only preview");
    let broad_ids = result_ids(&broad);
    assert!(broad_ids.iter().any(|id| id == &seed), "{broad}");
    assert!(broad_ids.iter().any(|id| id == &wide_peer), "{broad}");
    assert!(broad_ids.iter().any(|id| id == &wide_ctx), "{broad}");
    for outsider in &outsiders {
        assert!(!broad_ids.iter().any(|id| id == outsider), "{broad}");
    }
    assert!(
        capture.calls().is_empty(),
        "decision=false must not call the scorer"
    );

    let narrow = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "draft": draft.as_str(),
            "scope": scope,
            "decision_scope": decision_scope,
        })))
        .await
        .expect("decision-scope recall");
    let calls = capture.calls();
    assert_eq!(
        calls.len(),
        2,
        "expected initial pass and rescore: {calls:?}"
    );
    assert_eq!(calls[0].query, "meridian");
    assert!(calls[0].context.is_empty());
    assert_eq!(
        calls[0].candidates,
        vec!["meridian quasar alpha beta gamma delta".to_owned()]
    );
    assert_eq!(calls[1].query, "meridian");
    assert_eq!(
        calls[1].context,
        vec!["meridian quasar alpha beta gamma delta".to_owned()]
    );
    let mut second = calls[1].candidates.clone();
    second.sort();
    let mut expected_second = vec![
        "meridian quasar alpha beta gamma delta".to_owned(),
        "quasar lantern".to_owned(),
    ];
    expected_second.sort();
    assert_eq!(
        second, expected_second,
        "second round must stay in the scope intersection: {:?}",
        calls[1]
    );
    assert_eq!(narrow["initial"], json!(1));
    assert_eq!(narrow["expanded"], json!(1));
    assert_eq!(narrow["rounds"], json!(1));
    assert_eq!(narrow["judgments"], json!(3));
    assert_eq!(narrow["scoring"], json!("decision"));
    assert_ids_eq(&narrow, &[&seed, &narrow_peer]);

    let mut forbidden = vec![
        "widecontextmarker",
        "widepeermarker",
        "outsidebatchmarker",
        wide_peer.as_str(),
        wide_ctx.as_str(),
    ];
    for outsider in &outsiders {
        forbidden.push(outsider.as_str());
    }
    assert_absent(&narrow, &forbidden);
    assert_calls_absent(&calls, &forbidden);
}

#[tokio::test]
async fn invalid_projection_fails_before_scorer() {
    let (_temp, session) = open_vault("retrieval-invalid-scope");
    let library = session.library.clone();
    record(&library, "meridian");
    let capture = Capture::new();
    let recall = Recall::new(library.clone(), Some(capture.clone()));

    let error = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "scope": {"projection": "synap.missing/none", "key": []},
        })))
        .await
        .expect_err("unknown scope projection");
    assert!(
        error.contains("synap.missing/none"),
        "unexpected error: {error}"
    );
    assert!(capture.calls().is_empty());

    let error = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "scope": {"projection": "synap.workspace/members", "key": []},
            "decision_scope": {"projection": "synap.missing/none", "key": []},
        })))
        .await
        .expect_err("unknown decision scope projection");
    assert!(
        error.contains("synap.missing/none"),
        "unexpected error: {error}"
    );
    assert!(capture.calls().is_empty());
}

#[tokio::test]
async fn reviewed_scores_exactly_supplied_passages_without_expansion() {
    let (_temp, session) = open_vault("retrieval-reviewed");
    let library = session.library.clone();
    let neighbor = record(&library, "quasar neighbor");
    let seed = library
        .create_entity(
            "std/record@1",
            json!({
                "body": "meridian quasar",
                "attributes": {"see": [{"$ref": neighbor.as_str()}]},
            }),
        )
        .expect("seed");
    let target = record(&library, "quasar target");
    let other = record(&library, "meridian other");
    let snapshot = library.root().expect("read root").expect("main root");

    let preview = Recall::new(library.clone(), None)
        .run(args(json!({"query": "meridian", "limit": 20})))
        .await
        .expect("local preview");
    assert!(
        result_ids(&preview).iter().any(|id| id == &neighbor),
        "fixture must expose a reference expansion: {preview}"
    );
    assert!(
        result_ids(&preview).iter().any(|id| id == &target),
        "fixture must expose a term expansion: {preview}"
    );
    assert_eq!(preview["snapshot"], json!(snapshot.as_str()));

    let capture = Capture::new();
    let recall = Recall::new(library.clone(), Some(capture.clone()));
    let result = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "reviewed": {
                "snapshot": snapshot.as_str(),
                "passages": [
                    {"id": seed.as_str(), "segment": 0},
                    {"id": target.as_str(), "segment": 0},
                ],
            },
        })))
        .await
        .expect("reviewed recall");
    let calls = capture.calls();
    assert_eq!(calls.len(), 1, "reviewed scores in one call: {calls:?}");
    assert_eq!(calls[0].query, "meridian");
    assert!(
        calls[0].context.is_empty(),
        "reviewed must not attach context: {:?}",
        calls[0]
    );
    let mut candidates = calls[0].candidates.clone();
    candidates.sort();
    let mut expected = vec!["meridian quasar".to_owned(), "quasar target".to_owned()];
    expected.sort();
    assert_eq!(candidates, expected);

    let results = result["results"].as_array().expect("results");
    assert_eq!(results.len(), 2, "{result}");
    let mut got: Vec<(&str, i64)> = results
        .iter()
        .map(|item| {
            (
                item["id"].as_str().expect("result id"),
                item["segment"].as_i64().expect("result segment"),
            )
        })
        .collect();
    got.sort();
    let mut want = vec![(seed.as_str(), 0), (target.as_str(), 0)];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(result["snapshot"], json!(snapshot.as_str()));
    assert_eq!(result["initial"], json!(2));
    assert_eq!(result["expanded"], json!(0));
    assert_eq!(result["rounds"], json!(0));
    assert_eq!(result["judgments"], json!(2));
    assert_eq!(result["scoring"], json!("decision"));
    assert_absent(&result, &[other.as_str(), neighbor.as_str()]);
}

#[tokio::test]
async fn reviewed_rejects_stale_snapshot_exclusion_and_missing_locators_before_scorer() {
    let (_temp, session) = open_vault("retrieval-reviewed-reject");
    let library = session.library.clone();
    let seed = record(&library, "meridian quasar");
    let target = record(&library, "quasar target");
    let old_snapshot = library.root().expect("read root").expect("main root");
    record(&library, "unrelated edit");

    let capture = Capture::new();
    let recall = Recall::new(library.clone(), Some(capture.clone()));
    let error = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "reviewed": {
                "snapshot": old_snapshot.as_str(),
                "passages": [{"id": seed.as_str(), "segment": 0}],
            },
        })))
        .await
        .expect_err("stale reviewed snapshot");
    assert!(error.contains("snapshot"), "unexpected error: {error}");
    assert_eq!(
        capture.calls().len(),
        0,
        "stale snapshot must fail before scoring"
    );

    let snapshot = library.root().expect("read root").expect("main root");
    assert_ne!(snapshot, old_snapshot);
    let error = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "exclude": [target.as_str()],
            "reviewed": {
                "snapshot": snapshot.as_str(),
                "passages": [
                    {"id": seed.as_str(), "segment": 0},
                    {"id": target.as_str(), "segment": 0},
                ],
            },
        })))
        .await
        .expect_err("excluded reviewed passage");
    assert!(
        error.contains("excluded") || error.contains("invalid"),
        "unexpected error: {error}"
    );
    assert_eq!(
        capture.calls().len(),
        0,
        "exclusion must fail before scoring"
    );

    let missing = EntityId::new().to_string();
    let error = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "reviewed": {
                "snapshot": snapshot.as_str(),
                "passages": [{"id": missing.as_str(), "segment": 0}],
            },
        })))
        .await
        .expect_err("missing reviewed entity");
    assert!(
        error.contains("missing") || error.contains("outside scope"),
        "unexpected error: {error}"
    );
    assert_eq!(
        capture.calls().len(),
        0,
        "missing reviewed entity must fail before scoring"
    );

    let error = recall
        .run(args(json!({
            "query": "meridian",
            "decision": true,
            "reviewed": {
                "snapshot": snapshot.as_str(),
                "passages": [{"id": seed.as_str(), "segment": 7}],
            },
        })))
        .await
        .expect_err("missing reviewed segment");
    assert!(
        error.contains("missing") || error.contains("outside scope"),
        "unexpected error: {error}"
    );
    assert_eq!(
        capture.calls().len(),
        0,
        "missing reviewed segment must fail before scoring"
    );
}

#[tokio::test]
async fn hints_recall_missed_entity_while_query_stays_the_model_question() {
    let (_temp, session) = open_vault("retrieval-hints");
    let library = session.library.clone();
    let seed = record(&library, "meridian");
    let hinted = record(&library, "quasar");

    let local = Recall::new(library.clone(), None)
        .run(args(json!({"query": "meridian"})))
        .await
        .expect("local recall");
    assert_eq!(result_ids(&local), vec![seed.clone()]);

    let capture = Capture::new();
    let recall = Recall::new(library.clone(), Some(capture.clone()));
    let result = recall
        .run(args(json!({
            "query": "meridian",
            "hints": ["quasar"],
            "decision": true,
        })))
        .await
        .expect("hinted recall");
    let calls = capture.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].query, "meridian");
    assert!(
        !calls[0].query.contains("quasar"),
        "hint must not change the model question: {}",
        calls[0].query
    );
    assert!(calls[0].context.is_empty());
    let mut candidates = calls[0].candidates.clone();
    candidates.sort();
    let mut expected = vec!["meridian".to_owned(), "quasar".to_owned()];
    expected.sort();
    assert_eq!(candidates, expected);
    assert_ids_eq(&result, &[&seed, &hinted]);
    assert_eq!(result["initial"], json!(2));
    assert_eq!(result["rounds"], json!(0));
    assert_eq!(result["judgments"], json!(2));
}

#[tokio::test]
async fn group_by_entity_prefers_corpus_and_keeps_repeated_text_identities() {
    let (_temp, session) = open_vault("retrieval-group");
    let library = session.library.clone();
    let context = library
        .create_entity(
            "std/context@1",
            json!({
                "title": "groupword title",
                "body": "groupword corpusbody",
            }),
        )
        .expect("context");
    library
        .call_entity(
            &context,
            "std/Tagged@1",
            "set_tags",
            json!({"tags": ["groupword"]}),
        )
        .expect("tag context");
    let first = record(&library, "groupword repeated body");
    let second = record(&library, "groupword repeated body");

    let result = Recall::new(library.clone(), None)
        .run(args(json!({"query": "groupword", "group_by": "entity"})))
        .await
        .expect("grouped recall");
    let results = result["results"].as_array().expect("groups");
    assert_eq!(
        results.len(),
        2,
        "expected context group and one repeated-corpus group: {result}"
    );

    let context_group = results
        .iter()
        .find(|group| group["id"] == json!(context.as_str()))
        .expect("context group");
    assert_eq!(
        context_group["field"],
        json!("corpus"),
        "corpus must represent the entity: {context_group}"
    );
    assert_eq!(context_group["excerpt"], json!("groupword corpusbody"));
    let fields: Vec<&str> = context_group["passages"]
        .as_array()
        .expect("passages")
        .iter()
        .map(|passage| passage["field"].as_str().expect("field"))
        .collect();
    assert!(
        fields.contains(&"tags"),
        "tags passage preserved: {context_group}"
    );
    assert!(
        fields.contains(&"title"),
        "title passage preserved: {context_group}"
    );
    assert!(context_group["repeats"]
        .as_array()
        .expect("repeats")
        .is_empty());

    let record_group = results
        .iter()
        .find(|group| group["id"] == json!(first.as_str()) || group["id"] == json!(second.as_str()))
        .expect("record group");
    let group_id = record_group["id"].as_str().expect("group id").to_owned();
    let repeat = record_group["repeats"]
        .as_array()
        .expect("repeats")
        .first()
        .expect("repeated corpus locator");
    let repeat_id = repeat["id"].as_str().expect("repeat id").to_owned();
    assert_ne!(group_id, repeat_id);
    let mut ids = vec![group_id.as_str(), repeat_id.as_str()];
    ids.sort();
    let mut expected = vec![first.as_str(), second.as_str()];
    expected.sort();
    assert_eq!(ids, expected, "both record ids must stay distinct");
    assert_eq!(record_group["excerpt"], json!("groupword repeated body"));
    assert!(!record_group["heads"].as_array().expect("heads").is_empty());
    assert!(!repeat["heads"].as_array().expect("repeat heads").is_empty());
    assert_ne!(
        record_group["heads"], repeat["heads"],
        "repeats keep their own heads"
    );
}

#[tokio::test]
async fn local_multipath_prefers_direct_reference_and_keeps_term_path() {
    let (_temp, session) = open_vault("retrieval-multipath");
    let library = session.library.clone();
    let second = record(&library, "egret glide");
    let seed = library
        .create_entity(
            "std/record@1",
            json!({
                "body": "falcon egret",
                "attributes": {"see": [{"$ref": second.as_str()}]},
            }),
        )
        .expect("seed");

    let result = Recall::new(library.clone(), None)
        .run(args(json!({"query": "falcon"})))
        .await
        .expect("local recall");
    let results = result["results"].as_array().expect("results");
    assert_eq!(results.len(), 2, "{result}");
    let seed_item = results
        .iter()
        .find(|item| item["id"] == json!(seed.as_str()))
        .expect("seed");
    assert_eq!(seed_item["score"], json!(1.0));
    let item = results
        .iter()
        .find(|item| item["id"] == json!(second.as_str()))
        .expect("referenced evidence");
    assert_eq!(item["score"], json!(0.8));
    assert_eq!(
        item["path"],
        json!({"kind": "reference", "from": {"id": seed.as_str(), "segment": 0}})
    );
    let other_paths = item["other_paths"].as_array().expect("other_paths");
    let term_path =
        json!({"kind": "term", "term": "egret", "from": {"id": seed.as_str(), "segment": 0}});
    assert!(
        other_paths.contains(&term_path),
        "term path must remain in other_paths: {item}"
    );
    assert_eq!(result["initial"], json!(1));
    assert_eq!(result["expanded"], json!(1));
    assert_eq!(result["rounds"], json!(1));
}
