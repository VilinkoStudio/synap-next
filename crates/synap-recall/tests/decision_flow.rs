//! End-to-end recall flow against a local System One endpoint.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use synap_engine::{open_session, EngineLibrary, Session};
use synap_recall::{Decision, Recall};
use synap_surface::{DraftCommand, Library, MetadataQuery, VaultFacts};
use synap_tools::RecallArgs;
use tempfile::TempDir;

const MODEL: &str = "jev-recall-test";
const QUERY: &str = "merkle";
const SEED_TEXT: &str = "why merkle was chosen with zephyr";
const SECOND_TEXT: &str = "zephyr entry";
const EXCLUDED_TEXT: &str = "merkle zephyr excludedmarker";
const OPTOUT_TITLE: &str = "merkle zephyr optoutmarker";
const MIDROUND_TEXT: &str = "merkle zephyr midroundmarker";
const LEAKED_MARKERS: &[&str] = &["excludedmarker", "optoutmarker", "midroundmarker"];
const DECISION_SCHEMA: &str = "synap.settings/decision_service@1";
const DECISION_TRAIT: &str = "synap.settings/DecisionService@1";

enum Reply {
    Scores(Vec<f64>),
    Status(StatusCode),
}

type Handler = Arc<dyn Fn(usize, &Value) -> Reply + Send + Sync>;

struct Seen {
    body: Value,
    authorization: Option<String>,
}

#[derive(Clone)]
struct EndpointState {
    requests: Arc<Mutex<Vec<Seen>>>,
    handler: Handler,
}

struct Endpoint {
    url: String,
    requests: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Endpoint {
    fn requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .expect("requests lock poisoned")
            .iter()
            .map(|seen| seen.body.clone())
            .collect()
    }

    fn authorizations(&self) -> Vec<Option<String>> {
        self.requests
            .lock()
            .expect("requests lock poisoned")
            .iter()
            .map(|seen| seen.authorization.clone())
            .collect()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answer(
    State(state): State<EndpointState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let authorization = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let index = {
        let mut requests = state.requests.lock().expect("requests lock poisoned");
        requests.push(Seen {
            body: body.clone(),
            authorization,
        });
        requests.len() - 1
    };
    match (state.handler)(index, &body) {
        Reply::Scores(scores) => {
            let candidates = body["state"]["candidates"].as_object().map_or(0, Map::len);
            assert_eq!(scores.len(), candidates, "one scripted score per candidate");
            let answers: Map<String, Value> = scores
                .into_iter()
                .enumerate()
                .map(|(index, score)| (format!("c{index}"), json!({"type": "noul", "noul": score})))
                .collect();
            Json(json!({"answers": answers})).into_response()
        }
        Reply::Status(status) => status.into_response(),
    }
}

async fn serve(handler: impl Fn(usize, &Value) -> Reply + Send + Sync + 'static) -> Endpoint {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = EndpointState {
        requests: requests.clone(),
        handler: Arc::new(handler),
    };
    let app = Router::new()
        .route("/v1/systemone", post(answer))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local decision endpoint");
    let addr = listener.local_addr().expect("local address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Endpoint {
        url: format!("http://{addr}/v1/systemone"),
        requests,
        task,
    }
}

fn open_vault(name: &str) -> (TempDir, Session) {
    let temp = tempfile::tempdir().expect("tempdir");
    let session = open_session(&temp.path().join(name), name).expect("open session");
    (temp, session)
}

fn opted_out_page(library: &EngineLibrary, title: &str) -> String {
    let catalog = library.metadata(MetadataQuery::Describe, None).unwrap();
    let schema = catalog["schemas"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|schema| schema["id"].as_str())
        .find(|id| id.starts_with("synap.workspace/page@"))
        .expect("installed workspace page schema");
    library
        .create_entity(
            schema,
            json!({"title": title, "projection": "sys/timeline"}),
        )
        .expect("create opted-out page")
}

fn record(library: &EngineLibrary, body: &str) -> String {
    library
        .create_entity("std/record@1", json!({"body": body}))
        .expect("create indexed record")
}

#[tokio::test]
async fn useful_bridge_precedes_unrelated_sentence_without_hiding_the_other_hit() {
    let (_temp, session) = open_vault("sentence-bridge");
    let library = session.library;
    record(&library, "赛博仓鼠 产品。但是 想过。");
    let other = record(&library, "但是 选表");
    let useful = record(&library, "产品 初心");
    let result = Recall::new(library, None)
        .run(RecallArgs {
            query: Some("赛博仓鼠".into()),
            ..RecallArgs::default()
        })
        .await
        .unwrap();
    let results = result["results"].as_array().unwrap();
    assert_eq!(results[1]["id"], useful);
    assert_eq!(results[2]["id"], other);
    assert!(results[1]["score"].as_f64().unwrap() > results[2]["score"].as_f64().unwrap());
}
fn flat_scores(body: &Value, score: f64) -> Reply {
    let candidates = body["state"]["candidates"].as_object().map_or(0, Map::len);
    Reply::Scores(vec![score; candidates])
}

fn create_decision_service(
    library: &EngineLibrary,
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
) -> String {
    let mut args = json!({"endpoint": endpoint, "model": model});
    if let Some(key) = api_key {
        args["api_key"] = json!(key);
    }
    library
        .create_entity(DECISION_SCHEMA, args)
        .expect("create decision service")
}

fn configure_decision(
    library: &EngineLibrary,
    id: &str,
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
    draft: Option<&str>,
) {
    let mut args = json!({"endpoint": endpoint, "model": model});
    if let Some(key) = api_key {
        args["api_key"] = json!(key);
    }
    let result = match draft {
        Some(draft) => library.call_in(id, DECISION_TRAIT, "configure", args, Some(draft)),
        None => library.call_entity(id, DECISION_TRAIT, "configure", args),
    };
    result.expect("configure decision service");
}

fn assert_absent(value: &Value, markers: &[&str]) {
    let encoded = value.to_string();
    for marker in markers {
        assert!(!encoded.contains(marker), "{marker} leaked into {encoded}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decision_flow_expands_shared_rare_word_on_pinned_snapshot() {
    let (_temp, session) = open_vault("recall-flow");
    let library = session.library.clone();
    let seed = record(&library, SEED_TEXT);
    let second = record(&library, SECOND_TEXT);
    let excluded = record(&library, EXCLUDED_TEXT);
    opted_out_page(&library, OPTOUT_TITLE);
    assert_eq!(
        library
            .search("excludedmarker", 20, None)
            .expect("search excluded fixture")
            .len(),
        1,
        "the excluded document is indexed and only omitted by recall arguments"
    );
    assert!(
        library
            .search("optoutmarker", 20, None)
            .expect("search opted-out fixture")
            .is_empty(),
        "the opted-out page declares an empty Searchable corpus"
    );

    let old_root = library
        .root()
        .expect("read root")
        .expect("main root exists");
    let writer = library.clone();
    let endpoint = serve(move |index, body| {
        assert_absent(body, LEAKED_MARKERS);
        assert_eq!(body["state"]["question"], json!(QUERY));
        match index {
            0 => {
                assert_eq!(
                    body["state"]["evidence"],
                    json!([]),
                    "the first round has no prior evidence"
                );
                assert_eq!(
                    body["state"]["candidates"].as_object().map_or(0, Map::len),
                    1
                );
                assert_eq!(body["state"]["candidates"]["c0"], json!(SEED_TEXT));
                writer
                    .create_entity("std/record@1", json!({"body": MIDROUND_TEXT}))
                    .expect("write between rounds");
                Reply::Scores(vec![0.4])
            }
            1 => {
                assert_eq!(body["state"]["evidence"], json!([SEED_TEXT]));
                assert_eq!(
                    body["state"]["candidates"].as_object().map_or(0, Map::len),
                    2
                );
                assert_eq!(body["state"]["candidates"]["c0"], json!(SEED_TEXT));
                assert_eq!(body["state"]["candidates"]["c1"], json!(SECOND_TEXT));
                Reply::Scores(vec![0.2, 0.8])
            }
            other => panic!("unexpected decision request {other}"),
        }
    })
    .await;
    let decision = Decision::new(&endpoint.url, MODEL, None).expect("configure decision client");
    let recall = Recall::new(library.clone(), Some(Arc::new(decision)));
    let result = recall
        .run(RecallArgs {
            query: Some(QUERY.to_owned()),
            exclude: vec![excluded],
            decision: true,
            ..RecallArgs::default()
        })
        .await
        .expect("recall succeeds");

    let current_root = library
        .root()
        .expect("read root")
        .expect("main root exists");
    assert_ne!(
        current_root, old_root,
        "the mid-round write publishes a new main root"
    );
    assert_eq!(result["snapshot"], json!(old_root.as_str()));
    assert_eq!(result["scoring"], json!("decision"));
    assert_eq!(result["warning"], json!(null));
    assert_eq!(result["initial"], json!(1));
    assert_eq!(result["expanded"], json!(1));
    assert_eq!(result["rounds"], json!(1));
    assert_eq!(result["judgments"], json!(3));
    assert_eq!(endpoint.requests().len(), 2);

    let results = result["results"].as_array().expect("results array");
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["id"], json!(second.as_str()));
    assert_eq!(results[0]["excerpt"], json!(SECOND_TEXT));
    assert_eq!(results[0]["score"], json!(0.8));
    assert_eq!(
        results[0]["path"],
        json!({"kind": "term", "term": "zephyr", "from": {"id": seed.as_str(), "segment": 0}})
    );
    assert_eq!(results[1]["id"], json!(seed.as_str()));
    assert_eq!(results[1]["excerpt"], json!(SEED_TEXT));
    assert_eq!(results[1]["score"], json!(0.2));
    assert_absent(&result, LEAKED_MARKERS);
}

#[tokio::test]
async fn source_follows_draft_links_without_exporting_hidden_or_excluded_neighbors() {
    let (_temp, session) = open_vault("recall-links");
    let library = session.library;
    let hidden = opted_out_page(&library, "optoutmarker");
    let excluded = record(&library, "excludedmarker");
    let target = record(&library, "reference");
    let source = library.create_entity("std/record@1", json!({
        "body":"quasar", "attributes":{"see":[{"$ref":target},{"$ref":hidden},{"$ref":excluded}],"private":"attributemarker"}
    })).unwrap();
    let context = library
        .create_entity("std/context@1", json!({"title":"observatory"}))
        .unwrap();
    let peer = record(&library, "telescope");
    let draft = library.draft(DraftCommand::Open).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let attached = library
        .create_in(
            "synap.workspace/todo@1",
            json!({"title":"calibrate", "subject":{"$ref":source}}),
            Some(&draft),
        )
        .unwrap();
    let backlink = library
        .create_in(
            "std/record@1",
            json!({"body":"correction", "attributes":{"see":{"$ref":source}}}),
            Some(&draft),
        )
        .unwrap();
    library
        .call_in(
            &context,
            "std/Context@1",
            "set_members",
            json!({
                "members":[{"$ref":source},{"$ref":peer},{"$ref":hidden},{"$ref":excluded}]
            }),
            Some(&draft),
        )
        .unwrap();
    let endpoint = serve(|_, body| {
        assert_eq!(body["state"]["evidence"], json!(["quasar"]));
        let mut candidates: Vec<_> = body["state"]["candidates"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_str().unwrap())
            .collect();
        candidates.sort_unstable();
        assert_eq!(
            candidates,
            [
                "calibrate",
                "correction",
                "observatory",
                "reference",
                "telescope"
            ]
        );
        Reply::Scores(vec![0.8; 5])
    })
    .await;
    let decision = Decision::new(&endpoint.url, MODEL, None).unwrap();
    let recall = Recall::new(library.clone(), Some(Arc::new(decision)));
    let main = RecallArgs {
        source: Some(source.clone()),
        exclude: vec![excluded.clone()],
        ..RecallArgs::default()
    };
    let local = recall.run(main.clone()).await.unwrap();
    assert_eq!(local["results"][0]["id"], target);
    assert_eq!(local["results"].as_array().unwrap().len(), 1);
    let reviewed = || {
        library
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: 1,
            })
            .unwrap()
    };
    let before = reviewed();
    let result = recall
        .run(RecallArgs {
            draft: Some(draft.clone()),
            decision: true,
            ..main.clone()
        })
        .await
        .unwrap();
    assert_eq!(reviewed(), before, "recall is not a replay dependency");
    assert_eq!(result["snapshot"], before["root"]);
    assert_eq!(result["scoring"], "decision");
    assert_eq!(result["judgments"], 5);
    assert_eq!(endpoint.requests().len(), 1);
    for value in [&result, &endpoint.requests()[0]] {
        assert_absent(
            value,
            &[
                &hidden,
                &excluded,
                "attributemarker",
                "optoutmarker",
                "excludedmarker",
            ],
        );
    }
    for (id, kind) in [
        (&attached, "attachment"),
        (&target, "reference"),
        (&context, "context"),
        (&backlink, "backlink"),
        (&peer, "same_context"),
    ] {
        let item = result["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id.as_str())
            .unwrap();
        assert_eq!(item["path"]["kind"], kind);
        assert_eq!(item["path"]["from"]["id"], source);
        if id == &peer {
            assert_eq!(item["path"]["context"], context);
        }
    }
    let no_bridge = recall
        .run(RecallArgs {
            draft: Some(draft.clone()),
            exclude: vec![excluded, context],
            ..main.clone()
        })
        .await
        .unwrap();
    assert_absent(&no_bridge, &[&peer]);
    library
        .draft(DraftCommand::Discard { id: draft.clone() })
        .unwrap();
    assert!(recall
        .run(RecallArgs {
            draft: Some(draft),
            ..main
        })
        .await
        .unwrap_err()
        .contains("draft"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decision_false_never_contacts_the_configured_endpoint() {
    let (_temp, session) = open_vault("recall-local");
    let library = session.library.clone();
    let seed = record(&library, "why merkle was chosen");
    let endpoint = serve(|_, _| Reply::Status(StatusCode::INTERNAL_SERVER_ERROR)).await;
    let decision = Decision::new(&endpoint.url, MODEL, None).expect("configure decision client");
    let recall = Recall::new(library, Some(Arc::new(decision)));
    let result = recall
        .run(RecallArgs {
            query: Some(QUERY.to_owned()),
            ..RecallArgs::default()
        })
        .await
        .expect("recall succeeds");

    assert!(
        endpoint.requests().is_empty(),
        "decision: false must not call the endpoint"
    );
    assert_eq!(result["scoring"], json!("local"));
    assert_eq!(result["warning"], json!(null));
    assert_eq!(result["judgments"], json!(0));
    assert_eq!(result["rounds"], json!(0));
    let results = result["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], json!(seed.as_str()));
    assert_eq!(results[0]["score"], json!(1.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_round_falls_back_to_local_ranking_without_model_scores() {
    let (_temp, session) = open_vault("recall-fallback");
    let library = session.library.clone();
    let seed = record(&library, SEED_TEXT);
    let second = record(&library, SECOND_TEXT);
    let endpoint = serve(|index, body| match index {
        0 => {
            assert_eq!(body["state"]["evidence"], json!([]));
            assert_eq!(body["state"]["candidates"]["c0"], json!(SEED_TEXT));
            Reply::Scores(vec![0.05])
        }
        1 => {
            assert_eq!(body["state"]["evidence"], json!([SEED_TEXT]));
            assert_eq!(
                body["state"]["candidates"].as_object().map_or(0, Map::len),
                2
            );
            Reply::Status(StatusCode::INTERNAL_SERVER_ERROR)
        }
        other => panic!("unexpected decision request {other}"),
    })
    .await;
    let decision = Decision::new(&endpoint.url, MODEL, None).expect("configure decision client");
    let recall = Recall::new(library, Some(Arc::new(decision)));
    let result = recall
        .run(RecallArgs {
            query: Some(QUERY.to_owned()),
            decision: true,
            ..RecallArgs::default()
        })
        .await
        .expect("recall succeeds with a warning");

    assert_eq!(endpoint.requests().len(), 2);
    assert_eq!(result["scoring"], json!("fallback"));
    assert_eq!(result["warning"], json!("decision request failed: 500"));
    assert_eq!(result["rounds"], json!(1));
    assert_eq!(result["expanded"], json!(1));
    assert_eq!(result["judgments"], json!(3));
    let results = result["results"].as_array().expect("results array");
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["id"], json!(seed.as_str()));
    assert_eq!(results[0]["score"], json!(1.0));
    assert_eq!(results[0]["path"]["kind"], json!("bm25"));
    assert_eq!(results[1]["id"], json!(second.as_str()));
    assert_eq!(results[1]["score"], json!(0.75));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persisted_decision_config_uses_changes_and_survives_reopen() {
    const KEY: &str = "synthetic-persisted-key";
    let (temp, session) = open_vault("decision-persist");
    let path = temp.path().join("decision-persist");
    let first_ep = serve(|_, body| flat_scores(body, 0.75)).await;
    let second_ep = serve(|_, body| flat_scores(body, 0.75)).await;
    let seed = record(&session.library, SEED_TEXT);
    let service = create_decision_service(&session.library, &first_ep.url, "first-model", None);

    let recall = Recall::new(session.library.clone(), None);
    let args = |decision: bool| RecallArgs {
        query: Some(QUERY.to_owned()),
        decision,
        ..RecallArgs::default()
    };
    let local = recall
        .run(args(false))
        .await
        .expect("local recall succeeds");
    assert_eq!(local["scoring"], json!("local"));
    assert!(
        first_ep.requests().is_empty(),
        "decision: false must not contact the persisted endpoint"
    );

    let selected = recall
        .run(args(true))
        .await
        .expect("persisted decision recall succeeds");
    assert_eq!(selected["scoring"], json!("decision"));
    assert_eq!(selected["results"][0]["id"], json!(seed.as_str()));
    assert_eq!(first_ep.requests().len(), 1);
    assert_eq!(first_ep.requests()[0]["model"], json!("first-model"));
    assert_eq!(first_ep.authorizations(), vec![None]);

    configure_decision(
        &session.library,
        &service,
        &second_ep.url,
        "second-model",
        Some(KEY),
        None,
    );
    let updated = recall
        .run(args(true))
        .await
        .expect("updated decision recall succeeds");
    assert_eq!(updated["scoring"], json!("decision"));
    assert_eq!(
        first_ep.requests().len(),
        1,
        "the old endpoint is not reused after a config change"
    );
    assert_eq!(second_ep.requests().len(), 1);
    assert_eq!(second_ep.requests()[0]["model"], json!("second-model"));
    assert_eq!(
        second_ep.authorizations(),
        vec![Some(format!("Bearer {KEY}"))]
    );

    drop(recall);
    drop(session);
    let reopened = open_session(&path, "decision-persist").expect("reopen session");
    let recall = Recall::new(reopened.library.clone(), None);
    let persisted = recall
        .run(args(true))
        .await
        .expect("reopened decision recall succeeds");
    assert_eq!(persisted["scoring"], json!("decision"));
    assert_eq!(persisted["results"][0]["id"], json!(seed.as_str()));
    assert_eq!(first_ep.requests().len(), 1);
    assert_eq!(
        second_ep.requests().len(),
        2,
        "the saved endpoint survives reopen"
    );
    assert!(second_ep
        .requests()
        .iter()
        .all(|body| body["model"] == json!("second-model")));
    assert_eq!(
        second_ep.authorizations(),
        vec![Some(format!("Bearer {KEY}")); 2]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_query_uses_published_main_decision_config() {
    const MAIN_KEY: &str = "synthetic-main-key";
    const DRAFT_KEY: &str = "synthetic-draft-key";
    let (_temp, session) = open_vault("decision-draft");
    let library = session.library.clone();
    let seed = record(&library, SEED_TEXT);
    let main_ep = serve(|_, body| flat_scores(body, 0.75)).await;
    let draft_ep = serve(|_, body| flat_scores(body, 0.75)).await;
    let service = create_decision_service(&library, &main_ep.url, "main-model", Some(MAIN_KEY));
    let draft = library.draft(DraftCommand::Open).expect("open draft")["id"]
        .as_str()
        .expect("draft id")
        .to_owned();
    configure_decision(
        &library,
        &service,
        &draft_ep.url,
        "draft-model",
        Some(DRAFT_KEY),
        Some(&draft),
    );
    assert_eq!(
        library
            .get_in(&service, Some(&draft))
            .expect("draft service")["fields"]["model"],
        json!("draft-model")
    );
    assert_eq!(
        library.get_entity(&service).expect("main service")["fields"]["model"],
        json!("main-model")
    );

    let recall = Recall::new(library.clone(), None);
    let result = recall
        .run(RecallArgs {
            query: Some(QUERY.to_owned()),
            draft: Some(draft),
            decision: true,
            ..RecallArgs::default()
        })
        .await
        .expect("draft decision recall succeeds");
    assert_eq!(result["scoring"], json!("decision"));
    assert_eq!(result["results"][0]["id"], json!(seed.as_str()));
    assert_eq!(main_ep.requests().len(), 1);
    assert_eq!(main_ep.requests()[0]["model"], json!("main-model"));
    assert_eq!(
        main_ep.authorizations(),
        vec![Some(format!("Bearer {MAIN_KEY}"))]
    );
    assert!(
        draft_ep.requests().is_empty(),
        "a draft's decision service must not configure recall"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mid_call_decision_config_change_keeps_the_second_round_on_the_selected_service() {
    const FIRST_KEY: &str = "synthetic-first-key";
    const SECOND_KEY: &str = "synthetic-second-key";
    let (_temp, session) = open_vault("decision-midcall");
    let library = session.library.clone();
    record(&library, SEED_TEXT);
    record(&library, SECOND_TEXT);
    let next = serve(|_, body| flat_scores(body, 0.5)).await;
    let service = create_decision_service(
        &library,
        "http://127.0.0.1:1/unused",
        "first-model",
        Some(FIRST_KEY),
    );
    let writer = library.clone();
    let service_id = service.clone();
    let next_url = next.url.clone();
    let current = serve(move |index, body| {
        if index == 0 {
            configure_decision(
                &writer,
                &service_id,
                &next_url,
                "second-model",
                Some(SECOND_KEY),
                None,
            );
        }
        flat_scores(body, 0.5)
    })
    .await;
    configure_decision(
        &library,
        &service,
        &current.url,
        "first-model",
        Some(FIRST_KEY),
        None,
    );

    let recall = Recall::new(library.clone(), None);
    let args = || RecallArgs {
        query: Some(QUERY.to_owned()),
        decision: true,
        ..RecallArgs::default()
    };
    let first = recall.run(args()).await.expect("decision recall succeeds");
    assert_eq!(first["scoring"], json!("decision"));
    assert_eq!(
        current.requests().len(),
        2,
        "the two rounds keep the call's selected service"
    );
    assert!(current
        .requests()
        .iter()
        .all(|body| body["model"] == json!("first-model")));
    assert_eq!(
        current.authorizations(),
        vec![Some(format!("Bearer {FIRST_KEY}")); 2]
    );
    assert!(
        next.requests().is_empty(),
        "an update during the first round must not redirect it"
    );

    let second = recall
        .run(args())
        .await
        .expect("updated decision recall succeeds");
    assert_eq!(second["scoring"], json!("decision"));
    assert_eq!(current.requests().len(), 2);
    assert!(
        !next.requests().is_empty(),
        "the next call uses the updated configuration"
    );
    assert!(next
        .requests()
        .iter()
        .all(|body| body["model"] == json!("second-model")));
    let second_auth = format!("Bearer {SECOND_KEY}");
    assert!(next
        .authorizations()
        .iter()
        .all(|auth| auth.as_deref() == Some(second_auth.as_str())));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_scorer_overrides_persisted_decision_config() {
    const OVERRIDE_KEY: &str = "synthetic-override-key";
    const PERSISTED_KEY: &str = "synthetic-persisted-key";
    let (_temp, session) = open_vault("decision-override");
    let library = session.library.clone();
    let seed = record(&library, SEED_TEXT);
    let persisted = serve(|_, body| flat_scores(body, 0.5)).await;
    let override_ep = serve(|_, body| flat_scores(body, 0.25)).await;
    create_decision_service(
        &library,
        &persisted.url,
        "persisted-model",
        Some(PERSISTED_KEY),
    );
    let decision = Decision::new(&override_ep.url, "override-model", Some(OVERRIDE_KEY))
        .expect("configure override decision client");
    let recall = Recall::new(library.clone(), Some(Arc::new(decision)));
    let result = recall
        .run(RecallArgs {
            query: Some(QUERY.to_owned()),
            decision: true,
            ..RecallArgs::default()
        })
        .await
        .expect("override decision recall succeeds");

    assert_eq!(result["scoring"], json!("decision"));
    assert_eq!(result["results"][0]["id"], json!(seed.as_str()));
    assert_eq!(override_ep.requests().len(), 1);
    assert_eq!(override_ep.requests()[0]["model"], json!("override-model"));
    assert_eq!(
        override_ep.authorizations(),
        vec![Some(format!("Bearer {OVERRIDE_KEY}"))]
    );
    assert!(
        persisted.requests().is_empty(),
        "an explicit scorer wins over persisted config"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_decision_config_and_chat_service_alone_do_not_score_or_leak() {
    const CHAT_KEY: &str = "synthetic-chat-key";
    let (_temp, session) = open_vault("decision-missing");
    let library = session.library.clone();
    record(&library, SEED_TEXT);
    let chat_ep = serve(|_, _| Reply::Status(StatusCode::INTERNAL_SERVER_ERROR)).await;
    let recall = Recall::new(library.clone(), None);
    let args = || RecallArgs {
        query: Some(QUERY.to_owned()),
        decision: true,
        ..RecallArgs::default()
    };
    let missing = recall
        .run(args())
        .await
        .expect_err("decision scoring needs a configured service");
    assert!(
        missing.contains("decision") && missing.contains("configured"),
        "unexpected error: {missing}"
    );
    assert!(chat_ep.requests().is_empty());

    library
        .create_entity(
            "synap.settings/model_service@1",
            json!({
                "base_url": chat_ep.url.clone(),
                "model": "chat-model",
                "api_key": CHAT_KEY,
            }),
        )
        .expect("create chat model service");
    let chat_only = recall
        .run(args())
        .await
        .expect_err("chat service alone cannot enable decision scoring");
    assert!(
        chat_only.contains("decision") && chat_only.contains("configured"),
        "unexpected error: {chat_only}"
    );
    assert!(
        !chat_only.contains(CHAT_KEY),
        "chat key leaked into error: {chat_only}"
    );
    assert!(
        chat_ep.requests().is_empty(),
        "decision recall must not borrow the chat endpoint"
    );
}
