//! `window.kind = "around"` focused coverage: exact cursor/ref anchors,
//! display order in both directions, filters, continuation and anchor errors.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use synap_core::{CanonicalValue, EntityId, Hlc, TraitId};
use synap_runtime::{Engine, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume};

const PLUGIN: &str = r#"
plugin "vilinko.todo" { api = 1 }

schema "vilinko.todo/item" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
    due   = "std/Time@1?",
  },
  fields = { status = "text" },
  merge = { status = "lww" },
  args = {
    title = "text",
    status = "text?",
    due = "time?",
  },
  construct = function(args)
    local record = {
      title = args.title,
      done = false,
      status = args.status or "open",
    }
    if args.due then record.due = args.due end
    return record
  end,
}

impl "std/Checkable@1" {
  schema = "vilinko.todo/item@1",
  extract = function(r) return { done = r.status == "done" } end,
  set_done = function(r, a) r.status = a.done and "done" or "open"; return r end,
}

projection "vilinko.todo/open_by_due" {
  from = "std/Checkable@1",
  filter = function(t) return not t.Checkable.done end,
  map = function(t)
    local due = t.Temporal and t.Temporal.due
    local title = t.Titled and t.Titled.title or ""
    return { due and due.physical_ms or 0, title },
           { id = t.id, title = title, due = due and due.physical_ms or nil }
  end,
  index = true,
}

projection "vilinko.todo/by_title" {
  from = "std/Titled@1",
  map = function(t)
    local title = t.Titled and t.Titled.title or ""
    return { title }, { id = t.id, title = title }
  end,
  index = true,
}

projection "vilinko.todo/title_cursor" {
  from = "std/Titled@1",
  map = function(t)
    local title = t.Titled and t.Titled.title or ""
    return { title }, { title = title }
  end,
  index = true,
}

projection "vilinko.todo/dups" {
  from = "std/Checkable@1",
  flat_map = function(t)
    local title = t.Titled and t.Titled.title or ""
    return {
      { key = { 1, title }, value = { id = t.id, slot = 1, title = title } },
      { key = { 2, title }, value = { id = t.id, slot = 2, title = title } },
    }
  end,
  index = true,
}
"#;

const BY_DUE: &str = "vilinko.todo/open_by_due";
const BY_TITLE: &str = "vilinko.todo/by_title";
const TITLE_CURSOR: &str = "vilinko.todo/title_cursor";
const DUPS: &str = "vilinko.todo/dups";

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-around-{}-{}-{}",
            tag,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self { path }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn open_engine(path: &Path) -> Engine {
    let created = Volume::create(path, MasterCustody::Embedded).expect("create volume");
    Engine::open_with_workers(
        created.volume,
        &[STDLIB.as_bytes(), PLUGIN.as_bytes()],
        7,
        1,
    )
    .expect("open engine")
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn trait_id(text: &str) -> TraitId {
    let (n, major) = text.rsplit_once('@').expect("@major");
    TraitId::parse(n, major.parse().expect("major")).expect("trait id")
}

fn text(value: &str) -> CanonicalValue {
    CanonicalValue::String(value.to_owned())
}

fn create(engine: &mut Engine, title: &str, due_ms: u64, status: &str) -> EntityId {
    engine
        .create(
            &name("vilinko.todo/item@1"),
            &CanonicalValue::Map(
                [
                    ("title".to_owned(), text(title)),
                    (
                        "due".to_owned(),
                        CanonicalValue::Hlc(Hlc {
                            physical_ms: due_ms,
                            logical: 0,
                            node_id: 7,
                        }),
                    ),
                    ("status".to_owned(), text(status)),
                ]
                .into_iter()
                .collect(),
            ),
        )
        .expect("create")
}

fn finish(engine: &mut Engine, id: EntityId) {
    engine
        .write(
            id,
            &trait_id("std/Checkable@1"),
            "set_done",
            &CanonicalValue::Map(
                [("done".to_owned(), CanonicalValue::Bool(true))]
                    .into_iter()
                    .collect(),
            ),
        )
        .expect("finish");
}

fn seed5(engine: &mut Engine) {
    for i in 0..5 {
        create(engine, &format!("t{i}"), 100 + i as u64 * 10, "open");
    }
}

fn read(engine: &Engine, queries: Value) -> Value {
    let body = json!({ "queries": queries });
    synap_runtime::read_group(engine, &body).expect("read_group")
}

fn read_query(engine: &Engine, spec: Value) -> Value {
    read(engine, json!({ "main": spec }))
}

fn read_query_err(engine: &Engine, spec: Value) -> synap_runtime::QueryError {
    let body = json!({ "queries": { "main": spec } });
    synap_runtime::read_group(engine, &body).expect_err("must fail")
}

fn main_rows(out: &Value) -> Vec<Value> {
    out["results"]["main"]["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn titles(out: &Value) -> Vec<String> {
    main_rows(out)
        .iter()
        .map(|row| row["value"]["title"].as_str().unwrap().to_owned())
        .collect()
}

fn all_rows(engine: &Engine, projection: &str, direction: &str) -> Vec<Value> {
    main_rows(&read_query(
        engine,
        json!({
            "projection": projection,
            "direction": direction,
            "window": { "kind": "page", "limit": 100 },
        }),
    ))
}

fn around_spec(
    projection: &str,
    direction: &str,
    anchor: Value,
    before: usize,
    after: usize,
) -> Value {
    json!({
        "projection": projection,
        "direction": direction,
        "window": {
            "kind": "around",
            "anchor": anchor,
            "before": before,
            "after": after,
        },
    })
}

fn page_spec(direction: &str, after: &str, limit: usize) -> Value {
    json!({
        "projection": BY_DUE,
        "direction": direction,
        "window": { "kind": "page", "limit": limit, "after": after },
    })
}

#[test]
fn around_returns_before_anchor_after_in_display_order_and_next_continues() {
    let file = TempFile::new("order");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let rows = all_rows(&engine, BY_DUE, "forward");
    assert_eq!(
        rows.iter()
            .map(|row| row["value"]["title"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["t0", "t1", "t2", "t3", "t4"]
    );
    let anchor = rows[2]["key"].clone();

    // Forward middle: one row on each side in ascending display order.
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "forward", anchor.clone(), 1, 1),
    );
    assert_eq!(titles(&out), ["t1", "t2", "t3"]);
    assert_eq!(main_rows(&out)[0]["key"], rows[1]["key"]);
    assert_eq!(main_rows(&out)[1]["key"], rows[2]["key"]);
    assert_eq!(main_rows(&out)[2]["key"], rows[3]["key"]);
    let next = out["results"]["main"]["next"].as_str().unwrap().to_owned();
    assert_eq!(next, rows[3]["key"].as_str().unwrap());
    let cont = read_query(&engine, page_spec("forward", &next, 10));
    assert_eq!(titles(&cont), ["t4"]);
    assert_eq!(cont["results"]["main"]["next"], Value::Null);

    // Before count clamps at the start; after side reports next only if more rows exist.
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "forward", rows[2]["key"].clone(), 5, 1),
    );
    assert_eq!(titles(&out), ["t0", "t1", "t2", "t3"]);
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "forward", rows[4]["key"].clone(), 2, 2),
    );
    assert_eq!(titles(&out), ["t2", "t3", "t4"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);

    // Zero counts return only the anchor and still let paging continue from it.
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "forward", rows[2]["key"].clone(), 0, 0),
    );
    assert_eq!(titles(&out), ["t2"]);
    let next = out["results"]["main"]["next"].as_str().unwrap().to_owned();
    assert_eq!(next, rows[2]["key"].as_str().unwrap());
    let cont = read_query(&engine, page_spec("forward", &next, 1));
    assert_eq!(titles(&cont), ["t3"]);
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "forward", rows[4]["key"].clone(), 0, 0),
    );
    assert_eq!(titles(&out), ["t4"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);

    // Backward middle: display order is descending on both sides of the anchor.
    let out = read_query(&engine, around_spec(BY_DUE, "backward", anchor, 1, 1));
    assert_eq!(titles(&out), ["t3", "t2", "t1"]);
    let next = out["results"]["main"]["next"].as_str().unwrap().to_owned();
    assert_eq!(next, rows[1]["key"].as_str().unwrap());
    let cont = read_query(&engine, page_spec("backward", &next, 10));
    assert_eq!(titles(&cont), ["t0"]);

    // Backward at both ends keeps the display direction and truncates naturally.
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "backward", rows[0]["key"].clone(), 2, 2),
    );
    assert_eq!(titles(&out), ["t2", "t1", "t0"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "backward", rows[4]["key"].clone(), 1, 1),
    );
    assert_eq!(titles(&out), ["t4", "t3"]);
    assert_eq!(out["results"]["main"]["next"], rows[3]["key"].clone());
    // Counts follow display direction: backward `before` takes higher keys.
    let out = read_query(
        &engine,
        around_spec(BY_DUE, "backward", rows[2]["key"].clone(), 2, 0),
    );
    assert_eq!(titles(&out), ["t4", "t3", "t2"]);
    assert_eq!(out["results"]["main"]["next"], rows[2]["key"].clone());
}

#[test]
fn around_respects_prefix_text_prefix_and_range() {
    let file = TempFile::new("filters");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let rows = all_rows(&engine, BY_DUE, "forward");
    let anchor = rows[2]["key"].clone();
    let t2 = rows[2]["value"]["id"]["$ref"].as_str().unwrap().to_owned();
    let t4 = rows[4]["value"]["id"]["$ref"].as_str().unwrap().to_owned();
    let t2_ref = json!({ "$ref": t2 });

    // Prefix: count only rows matching the prefix; the anchor must be inside it.
    let mut spec = around_spec(BY_DUE, "forward", anchor.clone(), 2, 2);
    spec["prefix"] = json!([120]);
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t2"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);
    let mut spec = around_spec(BY_DUE, "forward", anchor.clone(), 2, 2);
    spec["prefix"] = json!([130]);
    let err = read_query_err(&engine, spec);
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // Text prefix applies to both sides. A value without an id only supports cursors.
    let title_rows = all_rows(&engine, BY_TITLE, "forward");
    let title_anchor = title_rows[2]["key"].clone();
    let mut spec = around_spec(BY_TITLE, "forward", title_anchor.clone(), 1, 2);
    spec["text_prefix"] = json!("t");
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t1", "t2", "t3", "t4"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);
    let mut spec = around_spec(BY_TITLE, "forward", title_anchor.clone(), 1, 1);
    spec["text_prefix"] = json!("t2");
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t2"]);
    let mut spec = around_spec(BY_TITLE, "forward", title_anchor, 0, 0);
    spec["text_prefix"] = json!("t3");
    let err = read_query_err(&engine, spec);
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");
    let mut spec = around_spec(BY_TITLE, "forward", t2_ref.clone(), 1, 1);
    spec["text_prefix"] = json!("t");
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t1", "t2", "t3"]);
    let mut spec = around_spec(BY_TITLE, "forward", title_rows[2]["key"].clone(), 0, 0);
    spec["text_prefix"] = json!("t");
    spec["range"] = json!({ "start": 1, "end": 2 });
    let err = read_query_err(&engine, spec);
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // Range intersects both bounded reads; outside anchors (cursor and ref) fail.
    let mut spec = around_spec(BY_DUE, "forward", anchor.clone(), 5, 5);
    spec["range"] = json!({ "start": 110, "end": 140 });
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t1", "t2", "t3"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);
    let mut spec = around_spec(BY_DUE, "forward", t2_ref, 2, 2);
    spec["range"] = json!({ "start": 110, "end": 140 });
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t1", "t2", "t3"]);
    let mut spec = around_spec(BY_DUE, "forward", json!({ "$ref": t4 }), 0, 0);
    spec["range"] = json!({ "start": 110, "end": 140 });
    let err = read_query_err(&engine, spec);
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");
    let mut spec = around_spec(BY_DUE, "forward", rows[0]["key"].clone(), 0, 0);
    spec["range"] = json!({ "start": 110, "end": 140 });
    let err = read_query_err(&engine, spec);
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // Backward display order inside a text prefix.
    let mut spec = around_spec(BY_TITLE, "backward", title_rows[3]["key"].clone(), 1, 1);
    spec["text_prefix"] = json!("t");
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t4", "t3", "t2"]);
    assert_eq!(out["results"]["main"]["next"], title_rows[2]["key"]);
}

#[test]
fn around_rejects_missing_outside_and_ambiguous_anchors_and_bounds() {
    let file = TempFile::new("errors");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let rows = all_rows(&engine, BY_DUE, "forward");
    let anchor = rows[2]["key"].clone();
    let t2 = rows[2]["value"]["id"]["$ref"].as_str().unwrap().to_owned();
    let t2_ref = json!({ "$ref": t2 });

    // Missing cursor row: the row is filtered out after its cursor was captured.
    let tmp_id = create(&mut engine, "tmp", 125, "open");
    let probe = all_rows(&engine, BY_DUE, "forward");
    let tmp_key = probe
        .iter()
        .find(|row| row["value"]["title"] == "tmp")
        .unwrap()["key"]
        .clone();
    finish(&mut engine, tmp_id);
    let err = read_query_err(&engine, around_spec(BY_DUE, "forward", tmp_key, 1, 1));
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");
    let err = read_query_err(
        &engine,
        around_spec(
            BY_DUE,
            "forward",
            json!({ "$ref": tmp_id.to_string() }),
            1,
            1,
        ),
    );
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // Opaque cursor works even when the row value carries no `$ref` id field.
    let cursor_rows = all_rows(&engine, TITLE_CURSOR, "forward");
    let cursor_anchor = cursor_rows[2]["key"].clone();
    let out = read_query(
        &engine,
        around_spec(TITLE_CURSOR, "forward", cursor_anchor.clone(), 1, 1),
    );
    assert_eq!(titles(&out), ["t1", "t2", "t3"]);
    assert!(main_rows(&out)[1]["value"].get("id").is_none());
    // A cursor from another projection is rejected.
    let err = read_query_err(&engine, around_spec(BY_DUE, "forward", cursor_anchor, 1, 1));
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // Multiple rows for one entity are ambiguous unless a filter selects exactly one.
    let err = read_query_err(&engine, around_spec(DUPS, "forward", t2_ref.clone(), 1, 1));
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");
    let mut spec = around_spec(DUPS, "forward", t2_ref.clone(), 0, 0);
    spec["prefix"] = json!([1]);
    let out = read_query(&engine, spec);
    assert_eq!(main_rows(&out).len(), 1);
    assert_eq!(main_rows(&out)[0]["value"]["slot"], 1);
    let mut spec = around_spec(DUPS, "forward", t2_ref.clone(), 1, 1);
    spec["range"] = json!({ "start": 1, "end": 2 });
    let out = read_query(&engine, spec);
    assert_eq!(titles(&out), ["t1", "t2", "t3"]);
    let mut spec = around_spec(DUPS, "forward", t2_ref.clone(), 0, 0);
    spec["range"] = json!({ "start": 1, "end": 3 });
    let err = read_query_err(&engine, spec);
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");
    // An exact cursor is unambiguous even when the entity has several rows.
    let dups_rows = all_rows(&engine, DUPS, "forward");
    let out = read_query(
        &engine,
        around_spec(DUPS, "forward", dups_rows[0]["key"].clone(), 0, 0),
    );
    assert_eq!(main_rows(&out).len(), 1);
    assert_eq!(main_rows(&out)[0]["key"], dups_rows[0]["key"]);

    // Malformed anchors.
    for bad in [
        Value::Null,
        json!(5),
        json!({}),
        json!({ "$ref": "not-a-uuid" }),
        json!({ "$ref": 123 }),
        json!({ "$ref": t2_ref["$ref"].clone(), "extra": true }),
        json!("zzzz"),
    ] {
        let err = read_query_err(&engine, around_spec(BY_DUE, "forward", bad.clone(), 0, 0));
        assert_eq!(
            (err.status, err.code),
            (400, "invalid_query"),
            "{bad}: {err}"
        );
    }
    let err = read_query_err(
        &engine,
        json!({
            "projection": BY_DUE,
            "window": { "kind": "around", "before": 1, "after": 1 },
        }),
    );
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // Counts are non-negative integers and the whole window stays within MAX_WINDOW_ROWS.
    let anchored = |before: Value, after: Value| {
        json!({
            "projection": BY_DUE,
            "window": {
                "kind": "around",
                "anchor": anchor.clone(),
                "before": before,
                "after": after,
            },
        })
    };
    for (before, after, status, code) in [
        (json!(-1), json!(0), 400u16, "invalid_query"),
        (json!(0), json!(-1), 400u16, "invalid_query"),
        (json!("1"), json!(0), 400u16, "invalid_query"),
        (json!(0), json!(1.5), 400u16, "invalid_query"),
        (json!(1000), json!(0), 413u16, "query_too_large"),
        (json!(600), json!(600), 413u16, "query_too_large"),
        (json!(1001), json!(0), 413u16, "query_too_large"),
    ] {
        let err = read_query_err(&engine, anchored(before.clone(), after.clone()));
        assert_eq!(
            (err.status, err.code),
            (status, code),
            "{before}/{after}: {err}"
        );
    }
    // Missing counts default to zero; the full 1000-row window is accepted.
    let out = read_query(
        &engine,
        json!({
            "projection": BY_DUE,
            "window": { "kind": "around", "anchor": anchor.clone() },
        }),
    );
    assert_eq!(titles(&out), ["t2"]);
    let out = read_query(
        &engine,
        json!({
            "projection": BY_DUE,
            "window": {
                "kind": "around",
                "anchor": rows[4]["key"].clone(),
                "before": 999,
                "after": 0,
            },
        }),
    );
    assert_eq!(titles(&out), ["t0", "t1", "t2", "t3", "t4"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);
    let out = read_query(
        &engine,
        json!({
            "projection": BY_DUE,
            "window": {
                "kind": "around",
                "anchor": rows[0]["key"].clone(),
                "before": 0,
                "after": 999,
            },
        }),
    );
    assert_eq!(titles(&out), ["t0", "t1", "t2", "t3", "t4"]);
    assert_eq!(out["results"]["main"]["next"], Value::Null);
}
