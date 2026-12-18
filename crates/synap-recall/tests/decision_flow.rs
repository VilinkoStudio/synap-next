//! End-to-end recall flow against a local System One endpoint.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use synap_engine::{open_session, EngineLibrary, Session};
use synap_recall::{Decision, Recall};
use synap_surface::{DraftCommand, Library, VaultFacts};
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

enum Reply {
    Scores(Vec<f64>),
    Status(StatusCode),
}

type Handler = Arc<dyn Fn(usize, &Value) -> Reply + Send + Sync>;

#[derive(Clone)]
struct EndpointState {
    requests: Arc<Mutex<Vec<Value>>>,
    handler: Handler,
}

struct Endpoint {
    url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Endpoint {
    fn requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .expect("requests lock poisoned")
            .clone()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answer(State(state): State<EndpointState>, Json(body): Json<Value>) -> Response {
    let index = {
        let mut requests = state.requests.lock().expect("requests lock poisoned");
        requests.push(body.clone());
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

fn record(library: &EngineLibrary, body: &str) -> String {
    library
        .create_entity("std/record@1", json!({"body": body}))
        .expect("create indexed record")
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
    library
        .create_entity(
            "synap.workspace/page@1",
            json!({"title": OPTOUT_TITLE, "projection": "sys/timeline"}),
        )
        .expect("create opted-out page");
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
    let hidden = library
        .create_entity(
            "synap.workspace/page@1",
            json!({
                "title": "optoutmarker", "projection": "sys/timeline"
            }),
        )
        .unwrap();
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
