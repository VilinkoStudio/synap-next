use std::collections::BTreeMap;

use serde_json::{json, Value};
use synap_engine::open_session;
use synap_surface::{DraftCommand, ErrorCode, Library, MAX_BATCH_ENTITIES};

fn entity(library: &dyn Library, title: &str) -> String {
    library
        .create_entity("std/context@1", json!({ "title": title }))
        .expect("create context")
}

fn head_hex(library: &dyn Library, entity: &str) -> String {
    library
        .get_in(entity, None)
        .expect("read entity")
        .get("history")
        .and_then(Value::as_array)
        .and_then(|history| history.first())
        .and_then(|item| item.get("block"))
        .and_then(Value::as_str)
        .expect("head block hash")
        .to_owned()
}

#[test]
fn get_many_preserves_order_and_flags_missing_and_changed() {
    let temp = tempfile::tempdir().unwrap();
    let session = open_session(&temp.path().join("vault"), "batch-get").unwrap();
    let library = &*session.library;
    let hit = entity(library, "命中");
    let stale = entity(library, "旧标题");
    let old_head = head_hex(library, &stale);
    library
        .call_entity(
            &stale,
            "std/Titled@1",
            "set_title",
            json!({ "title": "新标题" }),
        )
        .unwrap();
    let current_head = head_hex(library, &stale);
    assert_ne!(old_head, current_head);
    let missing = synap_core::EntityId::new().to_string();
    let hit_head = head_hex(library, &hit);

    let mut expected = BTreeMap::new();
    // Set comparison: duplicates and hex case do not change the expected heads.
    expected.insert(hit.clone(), vec![hit_head.clone(), hit_head.to_uppercase()]);
    expected.insert(stale.clone(), vec![old_head]);

    let entities = vec![hit.clone(), missing.clone(), stale.clone(), hit.clone()];
    let out = library.get_many(&entities, &expected, None).unwrap();
    assert!(out["snapshot"]
        .as_str()
        .is_some_and(|snapshot| snapshot.len() == 64));

    let results = out["results"].as_array().expect("results array");
    assert_eq!(results.len(), 4);
    assert_eq!(results[0]["id"], json!(hit));
    assert_eq!(results[0]["status"], "ok");
    assert_eq!(results[0]["entity"], library.get_entity(&hit).unwrap());
    assert_eq!(results[1]["id"], json!(missing));
    assert_eq!(results[1]["status"], "missing");
    assert!(results[1].get("entity").is_none());
    assert_eq!(results[2]["id"], json!(stale));
    assert_eq!(results[2]["status"], "changed");
    assert_eq!(results[2]["heads"], json!([current_head]));
    assert!(results[2].get("entity").is_none());
    assert!(!results[2].to_string().contains("新标题"));
    assert_eq!(results[3]["id"], json!(hit));
    assert_eq!(results[3]["status"], "ok");
}

#[test]
fn get_many_reads_one_draft_and_logs_the_read_step() {
    let temp = tempfile::tempdir().unwrap();
    let session = open_session(&temp.path().join("vault"), "batch-get-draft").unwrap();
    let library = &*session.library;
    let main = entity(library, "主库");
    let draft = library.draft(DraftCommand::Open).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let staged = library
        .create_in("std/context@1", json!({ "title": "草稿" }), Some(&draft))
        .unwrap();

    let empty = BTreeMap::new();
    let entities = vec![main.clone(), staged.clone()];
    let on_main = library.get_many(&entities, &empty, None).unwrap();
    assert_eq!(on_main["results"][0]["status"], "ok");
    assert_eq!(
        on_main["results"][0]["entity"],
        library.get_in(&main, None).unwrap()
    );
    assert_eq!(on_main["results"][1]["id"], json!(staged));
    assert_eq!(on_main["results"][1]["status"], "missing");

    let on_draft = library.get_many(&entities, &empty, Some(&draft)).unwrap();
    assert_eq!(on_draft["results"][0]["status"], "ok");
    assert_eq!(on_draft["results"][1]["status"], "ok");
    assert_eq!(
        on_draft["results"][1]["entity"],
        library.get_in(&staged, Some(&draft)).unwrap()
    );
    assert_eq!(on_draft["results"][1]["entity"]["fields"]["title"], "草稿");
    assert_ne!(on_draft["snapshot"], on_main["snapshot"]);

    let report = library
        .draft(DraftCommand::Changeset {
            id: draft.clone(),
            limit: 10,
        })
        .unwrap();
    assert!(
        report["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|step| step["tool"] == "get" && step["ok"] == true),
        "{report}"
    );

    // The batch read is a replay dependency just like a single get: changing main
    // after the draft read makes the publish warn instead of silently applying.
    let root = report["root"].as_str().expect("reviewed root").to_owned();
    library
        .call_entity(
            &main,
            "std/Titled@1",
            "set_title",
            json!({ "title": "主库已改" }),
        )
        .unwrap();
    let applied = library
        .draft(DraftCommand::ApplyIfCurrent {
            id: draft.clone(),
            rebase: true,
            root,
        })
        .unwrap();
    assert_eq!(applied["applied"], false, "{applied}");
    assert_eq!(applied["warning"], json!([main]), "{applied}");

    let err = library
        .get_many(&entities, &empty, Some("missing-draft"))
        .unwrap_err();
    assert_eq!((err.status, err.code), (404, ErrorCode::DraftMissing));
}

#[test]
fn get_many_rejects_invalid_inputs_and_draft_targets() {
    let temp = tempfile::tempdir().unwrap();
    let session = open_session(&temp.path().join("vault"), "batch-get-errors").unwrap();
    let library = &*session.library;
    let target = entity(library, "目标");
    let empty = BTreeMap::new();

    let err = library.get_many(&[], &empty, None).unwrap_err();
    assert_eq!((err.status, err.code), (400, ErrorCode::InvalidQuery));

    let too_many: Vec<String> = (0..=MAX_BATCH_ENTITIES)
        .map(|_| synap_core::EntityId::new().to_string())
        .collect();
    let err = library.get_many(&too_many, &empty, None).unwrap_err();
    assert_eq!((err.status, err.code), (413, ErrorCode::QueryTooLarge));

    let at_limit: Vec<String> = (0..MAX_BATCH_ENTITIES)
        .map(|_| synap_core::EntityId::new().to_string())
        .collect();
    let out = library.get_many(&at_limit, &empty, None).unwrap();
    assert_eq!(
        out["results"].as_array().map(Vec::len),
        Some(MAX_BATCH_ENTITIES)
    );

    let err = library
        .get_many(&["not-a-uuid".to_owned()], &empty, None)
        .unwrap_err();
    assert_eq!((err.status, err.code), (400, ErrorCode::InvalidQuery));

    let mut bad_head = BTreeMap::new();
    bad_head.insert(target.clone(), vec!["zz".to_owned()]);
    let err = library
        .get_many(std::slice::from_ref(&target), &bad_head, None)
        .unwrap_err();
    assert_eq!((err.status, err.code), (400, ErrorCode::InvalidQuery));

    let mut bad_key = BTreeMap::new();
    bad_key.insert("not-a-uuid".to_owned(), Vec::new());
    let err = library
        .get_many(std::slice::from_ref(&target), &bad_key, None)
        .unwrap_err();
    assert_eq!((err.status, err.code), (400, ErrorCode::InvalidQuery));

    let mut stray = BTreeMap::new();
    stray.insert(
        synap_core::EntityId::new().to_string(),
        vec![head_hex(library, &target)],
    );
    let err = library
        .get_many(std::slice::from_ref(&target), &stray, None)
        .unwrap_err();
    assert_eq!((err.status, err.code), (400, ErrorCode::InvalidQuery));

    let err = library
        .get_many(std::slice::from_ref(&target), &empty, Some(" "))
        .unwrap_err();
    assert_eq!((err.status, err.code), (400, ErrorCode::InvalidQuery));

    let err = library
        .get_many(&[target], &empty, Some("missing-draft"))
        .unwrap_err();
    assert_eq!((err.status, err.code), (404, ErrorCode::DraftMissing));
}

#[test]
fn get_many_rejects_oversized_results() {
    let temp = tempfile::tempdir().unwrap();
    let session = open_session(&temp.path().join("vault"), "batch-get-size").unwrap();
    let library = &*session.library;
    let args = json!({ "body": "x".repeat(33_000) });
    let ids: Vec<String> = (0..MAX_BATCH_ENTITIES)
        .map(|_| library.create_entity("std/record@1", args.clone()).unwrap())
        .collect();
    let err = library.get_many(&ids, &BTreeMap::new(), None).unwrap_err();
    assert_eq!((err.status, err.code), (413, ErrorCode::QueryTooLarge));
}
