//! task1 验收（读侧）：一份查询，整组快照；双向翻页、区间端点、
//! 边界行被删、空结果、旧修订键；`GET /v1/rows` 形状不变（节点层另测）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use synap_core::{CanonicalValue, EntityId, Hlc, KeyScalar, TraitId};
use synap_runtime::{Engine, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume};

const TODO: &str = r#"
plugin "vilinko.todo" { api = 1 }

schema "vilinko.todo/item" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
    due   = "std/Time@1?",
    note  = "std/Text@1?",
  },
  fields = { priority = "u8", status = "text" },
  merge = { priority = "lww", status = "lww" },
  args = {
    title = "text",
    priority = "u8?",
    status = "text?",
    due = "time?",
    note = "bool?",
    text = "text?",
  },
  construct = function(args, ctx)
    local record = {
      title = args.title,
      done = false,
      priority = args.priority or 0,
      status = args.status or "open",
    }
    if args.due then record.due = args.due end
    if args.note then record.body = args.text end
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
"#;

/// 改了一处 map 体：定义块哈希变，投影修订跟着变，旧键变 `stale_cursor`。
const TODO_V2: &str = r#"
plugin "vilinko.todo" { api = 1 }

schema "vilinko.todo/item" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
    due   = "std/Time@1?",
    note  = "std/Text@1?",
  },
  fields = { priority = "u8", status = "text" },
  merge = { priority = "lww", status = "lww" },
  args = {
    title = "text",
    priority = "u8?",
    status = "text?",
    due = "time?",
    note = "bool?",
    text = "text?",
  },
  construct = function(args, ctx)
    local record = {
      title = args.title,
      done = false,
      priority = args.priority or 0,
      status = args.status or "open",
    }
    if args.due then record.due = args.due end
    if args.note then record.body = args.text end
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
    local title = t.Titled and t.Titled.title or "?"
    return { due and due.physical_ms or 0, title },
           { id = t.id, title = title, due = due and due.physical_ms or nil }
  end,
  index = true,
}
"#;

const PROJ: &str = "vilinko.todo/open_by_due";

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-read-{}-{}-{}",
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

fn page_query(limit: usize, after: Option<&str>, direction: &str) -> Value {
    let mut window = serde_json::Map::new();
    window.insert("kind".to_owned(), json!("page"));
    window.insert("limit".to_owned(), json!(limit));
    if let Some(a) = after {
        window.insert("after".to_owned(), json!(a));
    }
    json!({
        "projection": PROJ,
        "direction": direction,
        "window": Value::Object(window),
    })
}

fn open_engine(path: &Path) -> Engine {
    let created = Volume::create(path, MasterCustody::Embedded).expect("create volume");
    Engine::open_with_workers(created.volume, &[STDLIB.as_bytes(), TODO.as_bytes()], 7, 1)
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

fn read(engine: &Engine, queries: Value) -> Value {
    let body = json!({ "queries": queries });
    synap_runtime::read_group(engine, &body).expect("read_group")
}

fn read_err(engine: &Engine, queries: Value) -> synap_runtime::QueryError {
    let body = json!({ "queries": queries });
    synap_runtime::read_group(engine, &body).expect_err("must fail")
}

fn main_rows(out: &Value) -> Vec<Value> {
    out["results"]["main"]["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn seed5(engine: &mut Engine) {
    for i in 0..5 {
        create(engine, &format!("t{i}"), 100 + i as u64 * 10, "open");
    }
}

#[test]
fn group_shares_one_snapshot_and_definition() {
    let file = TempFile::new("group");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let out = read(
        &engine,
        json!({
            "a": { "projection": PROJ, "window": { "kind": "page", "limit": 2 } },
            "b": { "projection": PROJ, "window": { "kind": "page", "limit": 5 } },
        }),
    );
    let snapshot = out["snapshot"].as_str().expect("snapshot");
    assert_eq!(snapshot.len(), 64, "{out}");
    assert_eq!(main_rows(&out).len(), 0); // 键是 a/b，不叫 main
    let ra = out["results"]["a"]["rows"].as_array().unwrap();
    let rb = out["results"]["b"]["rows"].as_array().unwrap();
    assert_eq!(ra.len(), 2);
    assert_eq!(rb.len(), 5);
    // 整组同一快照；定义是投影修订的 hex。
    assert_eq!(
        out["results"]["a"]["definition"],
        out["results"]["b"]["definition"]
    );
    assert_eq!(
        out["results"]["a"]["definition"].as_str().unwrap().len(),
        64
    );
}

#[test]
fn duplicate_sort_values_are_split_by_full_key() {
    let file = TempFile::new("dup");
    let mut engine = open_engine(&file.path);
    create(&mut engine, "same", 500, "open");
    create(&mut engine, "same", 500, "open");
    let first = read(&engine, json!({ "main": page_query(1, None, "forward") }));
    let rows1 = main_rows(&first);
    assert_eq!(rows1.len(), 1);
    let next = first["results"]["main"]["next"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = read(
        &engine,
        json!({ "main": page_query(1, Some(&next), "forward") }),
    );
    let rows2 = main_rows(&second);
    assert_eq!(rows2.len(), 1);
    // 同排序值、不同实体：键不同，不丢不重。
    assert_ne!(rows1[0]["key"], rows2[0]["key"]);
    assert_eq!(rows1[0]["value"]["title"], "same");
    assert_eq!(second["results"]["main"]["next"], Value::Null);
}

#[test]
fn forward_and_backward_paging_cover_all() {
    let file = TempFile::new("bidi");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let p1 = read(&engine, json!({ "main": page_query(2, None, "forward") }));
    let n1 = p1["results"]["main"]["next"].as_str().unwrap().to_owned();
    let p2 = read(
        &engine,
        json!({ "main": page_query(2, Some(&n1), "forward") }),
    );
    let n2 = p2["results"]["main"]["next"].as_str().unwrap().to_owned();
    let p3 = read(
        &engine,
        json!({ "main": page_query(2, Some(&n2), "forward") }),
    );
    assert_eq!(main_rows(&p3).len(), 1);
    // 往回：从尾游标倒读两条，是游标之前两行的逆序（`backward Exclusive` 定上界）。
    let back = read(
        &engine,
        json!({ "main": page_query(2, Some(&n2), "backward") }),
    );
    let brows = main_rows(&back);
    assert_eq!(brows.len(), 2);
    let p1rows = main_rows(&p1);
    let p2rows = main_rows(&p2);
    assert_eq!(brows[0]["key"], p2rows[0]["key"]);
    assert_eq!(brows[1]["key"], p1rows[1]["key"]);
}

#[test]
fn span_endpoints_are_inclusive() {
    let file = TempFile::new("span");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let all = read(&engine, json!({ "main": page_query(5, None, "forward") }));
    let rows = main_rows(&all);
    let lower = rows.first().unwrap()["key"].as_str().unwrap().to_owned();
    let upper = rows.last().unwrap()["key"].as_str().unwrap().to_owned();
    // 两端包含。
    let span = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "window": { "kind": "span", "lower": lower, "upper": upper },
        }}),
    );
    assert_eq!(main_rows(&span).len(), 5);
    assert_eq!(span["results"]["main"]["next"], Value::Null);
    // 单点区间恰好一行。
    let one = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "window": { "kind": "span", "lower": lower, "upper": lower },
        }}),
    );
    assert_eq!(main_rows(&one).len(), 1);
    // 空区间返回空行（已删行的键作区间，两端相等但树里没有）。
    let gone_key = {
        let id = create(&mut engine, "tmp", 999, "open");
        let probe = read(&engine, json!({ "main": page_query(100, None, "forward") }));
        let key = main_rows(&probe)
            .into_iter()
            .find(|r| r["value"]["title"] == "tmp")
            .unwrap()["key"]
            .as_str()
            .unwrap()
            .to_owned();
        finish(&mut engine, id);
        key
    };
    let empty = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "window": { "kind": "span", "lower": gone_key, "upper": gone_key },
        }}),
    );
    assert_eq!(main_rows(&empty).len(), 0);
    // 倒置边界报错。
    let err = read_err(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "window": { "kind": "span", "lower": upper, "upper": lower },
        }}),
    );
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");
}

#[test]
fn range_filters_before_paging_spans_and_reverse() {
    let file = TempFile::new("range");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let page = |limit: usize, after: Option<&str>, direction: &str, start: i64, end: i64| {
        let mut window = json!({ "kind": "page", "limit": limit });
        if let Some(after) = after {
            window["after"] = json!(after);
        }
        json!({
            "main": {
                "projection": PROJ,
                "direction": direction,
                "range": { "start": start, "end": end },
                "window": window,
            }
        })
    };
    let titles = |out: &Value| -> Vec<String> {
        main_rows(out)
            .iter()
            .map(|row| row["value"]["title"].as_str().unwrap().to_owned())
            .collect()
    };

    // [110, 131) includes 110 and 130, excludes everything outside.
    let p1 = read(&engine, page(2, None, "forward", 110, 131));
    assert_eq!(titles(&p1), vec!["t1".to_owned(), "t2".to_owned()]);
    let next = p1["results"]["main"]["next"].as_str().unwrap().to_owned();
    let p2 = read(&engine, page(2, Some(&next), "forward", 110, 131));
    assert_eq!(titles(&p2), vec!["t3".to_owned()]);
    assert_eq!(p2["results"]["main"]["next"], Value::Null);

    // Backward pages through the same range, newest to oldest.
    let back1 = read(&engine, page(2, None, "backward", 110, 131));
    assert_eq!(titles(&back1), vec!["t3".to_owned(), "t2".to_owned()]);
    let back_next = back1["results"]["main"]["next"]
        .as_str()
        .unwrap()
        .to_owned();
    let back2 = read(&engine, page(2, Some(&back_next), "backward", 110, 131));
    assert_eq!(titles(&back2), vec!["t1".to_owned()]);
    assert_eq!(back2["results"]["main"]["next"], Value::Null);

    let all = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "window": { "kind": "page", "limit": 10 },
        }}),
    );
    let rows = main_rows(&all);
    assert_eq!(rows.len(), 5);
    let lower = rows[0]["key"].clone();
    let upper = rows[4]["key"].clone();
    let span = |direction: &str, range: Value, lower: Value, upper: Value| {
        json!({
            "main": {
                "projection": PROJ,
                "direction": direction,
                "range": range,
                "window": { "kind": "span", "lower": lower, "upper": upper },
            }
        })
    };
    // Span bounds are inclusive, but the top-level range is applied as an
    // intersection before the span's output direction.
    let ranged = read(
        &engine,
        span(
            "forward",
            json!({ "start": 110, "end": 131 }),
            lower.clone(),
            upper.clone(),
        ),
    );
    assert_eq!(
        titles(&ranged),
        vec!["t1".to_owned(), "t2".to_owned(), "t3".to_owned()]
    );
    let reversed = read(
        &engine,
        span(
            "backward",
            json!({ "start": 110, "end": 131 }),
            lower,
            upper,
        ),
    );
    assert_eq!(
        titles(&reversed),
        vec!["t3".to_owned(), "t2".to_owned(), "t1".to_owned()]
    );
    // Whichever side is tighter still bounds the same intersection.
    let tight_span = read(
        &engine,
        span(
            "forward",
            json!({ "start": 110, "end": 131 }),
            rows[0]["key"].clone(),
            rows[2]["key"].clone(),
        ),
    );
    assert_eq!(titles(&tight_span), vec!["t1".to_owned(), "t2".to_owned()]);
    let tight_range = read(
        &engine,
        span(
            "forward",
            json!({ "start": 120, "end": 131 }),
            rows[0]["key"].clone(),
            rows[4]["key"].clone(),
        ),
    );
    assert_eq!(titles(&tight_range), vec!["t2".to_owned(), "t3".to_owned()]);

    // Top-level prefix combines with range.
    let prefixed = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "prefix": [120],
            "range": { "start": 110, "end": 131 },
            "window": { "kind": "page", "limit": 10 },
        }}),
    );
    assert_eq!(titles(&prefixed), vec!["t2".to_owned()]);
    let disjoint = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "prefix": [100],
            "range": { "start": 110, "end": 131 },
            "window": { "kind": "page", "limit": 10 },
        }}),
    );
    assert!(main_rows(&disjoint).is_empty());
}

#[test]
fn range_validation_and_limits() {
    let file = TempFile::new("range-errors");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let query = |range: Value| {
        json!({ "main": {
            "projection": PROJ,
            "range": range,
            "window": { "kind": "page", "limit": 10 },
        }})
    };
    let too_big = 9_223_372_036_854_775_808u64;
    for bad in [
        json!("range"),
        json!([]),
        json!({}),
        json!({ "start": 1 }),
        json!({ "end": 2 }),
        json!({ "start": "1", "end": 2 }),
        json!({ "start": 1.5, "end": 2 }),
        json!({ "start": 1, "end": 2.5 }),
        json!({ "start": 2, "end": 2 }),
        json!({ "start": 3, "end": 2 }),
        json!({ "start": 1, "end": too_big }),
    ] {
        let err = read_err(&engine, query(bad.clone()));
        assert_eq!(
            (err.status, err.code),
            (400, "invalid_query"),
            "{bad}: {err}"
        );
    }
    // `text_prefix` targets a first text component, so combining it with the
    // integer range is a valid but empty intersection.
    let empty = read(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "text_prefix": "t",
            "range": { "start": 1, "end": 3 },
            "window": { "kind": "page", "limit": 10 },
        }}),
    );
    assert!(main_rows(&empty).is_empty());
    assert_eq!(empty["results"]["main"]["next"], Value::Null);

    // Null means absent; valid i64 extremes stay accepted.
    let out = read(&engine, query(Value::Null));
    assert_eq!(main_rows(&out).len(), 5);
    let min = i64::MIN;
    let max = i64::MAX;
    let out = read(&engine, query(json!({ "start": min, "end": max })));
    assert_eq!(main_rows(&out).len(), 5);

    // Existing page limits are still enforced with a range.
    let err = read_err(
        &engine,
        json!({ "main": {
            "projection": PROJ,
            "range": { "start": 110, "end": 131 },
            "window": { "kind": "page", "limit": 1001 },
        }}),
    );
    assert_eq!((err.status, err.code), (413, "query_too_large"), "{err}");
}

#[test]
fn cursor_after_deleted_row_still_pages() {
    let file = TempFile::new("delcur");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let p1 = read(&engine, json!({ "main": page_query(2, None, "forward") }));
    let rows1 = main_rows(&p1);
    assert_eq!(rows1.len(), 2);
    let cursor = p1["results"]["main"]["next"].as_str().unwrap().to_owned();
    // 把边界行勾掉：游标指向的行已经不在树里，翻页仍从该字节位置之后读。
    // 值里的 `id` 是 `{"$ref": "<uuid>"}` 引用（与键里的实体标识同一实体）。
    let victim = rows1.last().unwrap()["value"]["id"]["$ref"]
        .as_str()
        .unwrap()
        .to_owned();
    finish(&mut engine, victim.parse().expect("entity"));
    let p2 = read(
        &engine,
        json!({ "main": page_query(10, Some(&cursor), "forward") }),
    );
    let rows2 = main_rows(&p2);
    assert_eq!(rows2.len(), 3, "{p2}");
    assert!(rows2
        .iter()
        .all(|r| r["key"] != rows1.last().unwrap()["key"]));
}

#[test]
fn query_errors_have_codes() {
    let file = TempFile::new("errs");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);

    let err = read_err(
        &engine,
        json!({ "main": { "projection": "no/such", "window": { "kind": "page" } } }),
    );
    assert_eq!((err.status, err.code), (404, "unknown_projection"), "{err}");

    let err = read_err(
        &engine,
        json!({ "main": { "projection": PROJ, "direction": "sideways", "window": { "kind": "page" } } }),
    );
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    let err = read_err(
        &engine,
        json!({ "main": { "projection": PROJ, "window": { "kind": "page", "limit": 0 } } }),
    );
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    let err = read_err(
        &engine,
        json!({ "main": { "projection": PROJ, "window": { "kind": "page", "limit": 1001 } } }),
    );
    assert_eq!((err.status, err.code), (413, "query_too_large"), "{err}");

    let err = read_err(
        &engine,
        json!({ "main": { "projection": PROJ, "window": { "kind": "page", "after": "zzzz" } } }),
    );
    assert_eq!((err.status, err.code), (400, "invalid_query"), "{err}");

    // 组查询数上限。
    let mut queries = serde_json::Map::new();
    for i in 0..33 {
        queries.insert(
            format!("q{i}"),
            json!({ "projection": PROJ, "window": { "kind": "page" } }),
        );
    }
    let err = read_err(&engine, Value::Object(queries));
    assert_eq!((err.status, err.code), (413, "query_too_large"), "{err}");
}

#[test]
fn stale_cursor_after_redefinition() {
    let file = TempFile::new("stale");
    let mut engine = open_engine(&file.path);
    seed5(&mut engine);
    let p1 = read(&engine, json!({ "main": page_query(2, None, "forward") }));
    let def1 = p1["results"]["main"]["definition"]
        .as_str()
        .unwrap()
        .to_owned();
    let cursor = p1["results"]["main"]["next"].as_str().unwrap().to_owned();
    // 换定义：修订变，新读带新修订，旧键按 `stale_cursor` 停掉。
    engine
        .plugin_via_draft(TODO_V2.as_bytes(), true)
        .expect("reinstall");
    let p2 = read(&engine, json!({ "main": page_query(2, None, "forward") }));
    let def2 = p2["results"]["main"]["definition"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(def1, def2, "revision must bump");
    let err = read_err(
        &engine,
        json!({ "main": page_query(2, Some(&cursor), "forward") }),
    );
    assert_eq!((err.status, err.code), (409, "stale_cursor"), "{err}");
}

#[test]
fn a_group_read_is_a_replay_dependency_scoped_to_its_window() {
    let file = TempFile::new("group-dep");
    let mut engine = open_engine(&file.path);
    create(&mut engine, "先来的", 100, "open");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let queries = json!({ "g": page_query(50, None, "forward") });
    let body = json!({ "queries": queries });
    let before =
        synap_runtime::read_group_at(&engine, &body, &draft_root).expect("draft group read");
    assert_eq!(
        before["results"]["g"]["rows"].as_array().map(Vec::len),
        Some(1),
        "{before}"
    );
    engine
        .note_group(&draft, &queries, &before)
        .expect("record the group read");

    // main 在同一窗口里新增一条：草稿看过的这一页变了，重放要拒绝。
    create(&mut engine, "后来的", 200, "open");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(entities, vec![format!("projection:{PROJ}")]);
        }
        synap_runtime::DraftApply::Applied => {
            panic!("a new row in the group window must refuse the replay")
        }
    }
    assert_eq!(engine.list_drafts().expect("drafts"), vec![draft.clone()]);
    // 草稿仍按它自己的快照回答同一组查询。
    let again = synap_runtime::read_group_at(&engine, &body, &draft_root).expect("draft read");
    assert_eq!(again["results"], before["results"]);
}

#[test]
fn a_group_read_lets_a_change_outside_its_window_replay() {
    let file = TempFile::new("group-dep-ok");
    let mut engine = open_engine(&file.path);
    create(&mut engine, "先来的", 100, "open");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let queries = json!({ "g": page_query(50, None, "forward") });
    let body = json!({ "queries": queries });
    let before =
        synap_runtime::read_group_at(&engine, &body, &draft_root).expect("draft group read");
    engine
        .note_group(&draft, &queries, &before)
        .expect("record the group read");

    // 改的是另一条投影（不在这一组查询里）：不算相关，重放照常。
    engine
        .create(
            &name("std/context@1"),
            &CanonicalValue::Map([("title".to_owned(), text("旁边的"))].into_iter().collect()),
        )
        .expect("unrelated main write");
    assert!(matches!(
        engine.apply_draft(&draft, true).expect("apply"),
        synap_runtime::DraftApply::Applied
    ));
}

#[test]
fn a_rows_prefix_read_ignores_changes_outside_its_prefix() {
    let file = TempFile::new("rows-prefix");
    let mut engine = open_engine(&file.path);
    create(&mut engine, "窗口内", 100, "open");
    let outside = create(&mut engine, "窗口外", 200, "open");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let key = [KeyScalar::Int(100)];
    let rows = engine
        .rows_at(&draft_root, PROJ, Some(&key), 10)
        .expect("draft rows");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["title"], "窗口内");
    engine
        .note_rows(&draft, PROJ, Some(&key), 10, &rows)
        .expect("record the read");

    // 前缀窗口外的记录消失：这一页没变，重放照常干净。
    finish(&mut engine, outside);
    assert!(matches!(
        engine.apply_draft(&draft, true).expect("apply"),
        synap_runtime::DraftApply::Applied
    ));
}

/// 1005 次全栈写入（Lua + 加密提交 + 投影），debug 下约 80s。
/// 默认跳过保持 `cargo test` 秒级；CI/发布前用
/// `cargo test -p synap-runtime --test read_group -- --ignored` 显式跑。
#[test]
#[ignore]
fn span_budget_is_capped() {
    let file = TempFile::new("budget");
    let mut engine = open_engine(&file.path);
    for i in 0..1005 {
        create(&mut engine, &format!("bulk{i:04}"), 1000 + i as u64, "open");
    }
    // 固定区间不补位、不静默截断：超预算直接 413。
    let err = read_err(
        &engine,
        json!({ "main": { "projection": PROJ, "window": { "kind": "span" } } }),
    );
    assert_eq!((err.status, err.code), (413, "query_too_large"), "{err}");
    // page 照常工作。
    let p1 = read(&engine, json!({ "main": page_query(40, None, "forward") }));
    assert_eq!(main_rows(&p1).len(), 40);
}
