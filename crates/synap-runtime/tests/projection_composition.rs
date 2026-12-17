//! 组合投影：上游投影、等值连接、去重、私有内部流与传递修订。
//! 只经公开的 `Engine` / `Registry` 验证声明与结果。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use synap_core::{EntityId, TraitId};
use synap_runtime::{
    from_json, read_group, Engine, ImportOptions, QueryError, Registry, VersionedName, STDLIB,
};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const COMPOSED: &str = r#"
plugin "test.comp" { api = 1 }
trait "test.comp/Item@1" {
  read = { name = "text", group = "text", sub = "text" },
  write = { set_place = { args = { group = "text", sub = "text" } } },
}
schema "test.comp/item" {
  fields = { name = "text", group = "text", sub = "text" },
  merge = { name = "lww", group = "lww", sub = "lww" },
  args = { name = "text", group = "text", sub = "text" },
  construct = function(a) return { name = a.name, group = a.group, sub = a.sub } end,
}
impl "test.comp/Item@1" {
  schema = "test.comp/item@1",
  extract = function(r) return { name = r.name, group = r.group, sub = r.sub } end,
  set_place = function(r, a) r.group = a.group; r.sub = a.sub; return r end,
}
projection "test.comp/left" {
  from = "test.comp/Item@1",
  map = function(t) local v = t.Item; return { v.group, v.sub, v.name }, { id = t.id, name = v.name, group = v.group, sub = v.sub } end,
  index = false,
}
projection "test.comp/right" {
  from = "test.comp/Item@1",
  map = function(t) local v = t.Item; return { v.group, v.sub, v.name }, { id = t.id, name = v.name, group = v.group, sub = v.sub } end,
  index = false,
}
projection "test.comp/labels" {
  from = { projection = "test.comp/left" },
  map = function(t) return { t.key[1], t.key[2], t.value.name }, { group = t.key[1], sub = t.key[2], name = t.value.name, key_width = #t.key } end,
  index = true,
}
projection "test.comp/by_group" {
  from = { projection = "test.comp/left" },
  join = { projection = "test.comp/right", on = 1 },
  map = function(t) local l, r = t.left, t.right; return { l.key[1], l.value.name, r.value.name }, { group = l.key[1], left = l.value.name, right = r.value.name, left_id = l.value.id, right_id = r.value.id, left_width = #l.key, right_width = #r.key } end,
  index = true,
}
projection "test.comp/by_place" {
  from = { projection = "test.comp/left" },
  join = { projection = "test.comp/right", on = 2 },
  map = function(t) local l, r = t.left, t.right; return { l.key[1], l.key[2], l.value.name, r.value.name }, { group = l.key[1], sub = l.key[2], left = l.value.name, right = r.value.name } end,
  index = true,
}
projection "test.comp/plain_left" {
  from = { projection = "test.comp/left" },
  join = { projection = "test.comp/right", on = 1 },
  map = function(t) return { t.left.key[1], t.left.key[2] }, { name = t.left.value.name } end,
  index = true,
}
projection "test.comp/distinct_left" {
  from = { projection = "test.comp/left" },
  join = { projection = "test.comp/right", on = 1 },
  distinct = true,
  map = function(t) return { t.left.key[1], t.left.key[2] }, { name = t.left.value.name } end,
  index = true,
}
"#;

const REV_V1: &str = r#"
plugin "test.rev" { api = 1 }
trait "test.rev/Tag@1" { read = { label = "text" } }
schema "test.rev/tag" {
  fields = { label = "text" },
  merge = { label = "lww" },
  args = { label = "text" },
  construct = function(a) return { label = a.label } end,
}
impl "test.rev/Tag@1" {
  schema = "test.rev/tag@1",
  extract = function(r) return { label = r.label } end,
}
projection "test.rev/base" {
  from = "test.rev/Tag@1",
  map = function(t) return { t.Tag.label }, { id = t.id, label = "base:" .. t.Tag.label } end,
  index = false,
}
projection "test.rev/mid" {
  from = { projection = "test.rev/base" },
  map = function(t) return { t.key[1] }, { id = t.value.id, label = "mid:" .. t.value.label } end,
  index = false,
}
projection "test.rev/final" {
  from = { projection = "test.rev/mid" },
  map = function(t) return { t.key[1] }, { id = t.value.id, label = "final:" .. t.value.label } end,
  index = true,
}
"#;

const CYCLE: &str = r#"
plugin "test.cycle" { api = 1 }
projection "test.cycle/a" { from = { projection = "test.cycle/b" }, map = function(t) return t.key, t.value end, index = true }
projection "test.cycle/b" { from = { projection = "test.cycle/a" }, map = function(t) return t.key, t.value end, index = true }
"#;

const MISSING: &str = r#"
plugin "test.missing" { api = 1 }
projection "test.missing/a" { from = { projection = "test.missing/nope" }, map = function(t) return t.key, t.value end, index = true }
"#;

const MISSING_JOIN: &str = r#"
plugin "test.missingjoin" { api = 1 }
projection "test.missingjoin/left" { from = "std/Titled@1", map = function(t) return { t.Titled.title }, { title = t.Titled.title } end, index = false }
projection "test.missingjoin/out" { from = { projection = "test.missingjoin/left" }, join = { projection = "test.missingjoin/right", on = 1 }, map = function(t) return t.left.key, t.left.value end, index = true }
"#;

const PROVIDER: &str = r#"
plugin "test.provider" { api = 1 }
projection "test.provider/secret" { from = "std/Titled@1", map = function(t) return { t.Titled.title }, { title = t.Titled.title } end, index = false }
projection "test.provider/open" { from = "std/Titled@1", map = function(t) return { t.Titled.title }, { title = t.Titled.title } end, index = true }
"#;

const CONSUMER: &str = r#"
plugin "test.consumer" { api = 1 }
projection "test.consumer/use" { from = { projection = "test.provider/UPSTREAM" }, map = function(t) return t.key, t.value end, index = true }
"#;

const REV_FINAL: &str = "test.rev/final";

struct Torrent(PathBuf);

impl Torrent {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!("synap-compose-{tag}-{}.redb", EntityId::new())))
    }
}

impl Drop for Torrent {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn open_at(path: &Path, plugin: &[u8]) -> Engine {
    let volume = Volume::create(path, MasterCustody::Embedded)
        .expect("create")
        .volume;
    let engine =
        Engine::open_with_workers(volume, &[STDLIB.as_bytes(), plugin], 1, 1).expect("open engine");
    assert!(engine.issues().is_empty(), "{:?}", engine.issues());
    engine
}

fn reopen_at(path: &Path) -> Engine {
    let volume = Volume::open(path, None).expect("open volume");
    Engine::open_with_workers(volume, &[], 1, 1).expect("reopen engine")
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn trait_id(text: &str) -> TraitId {
    TraitId::parse(text, 1).expect("trait id")
}

fn read(e: &Engine, projection: &str, extra: Value) -> Result<Value, QueryError> {
    let mut spec = json!({ "projection": projection });
    if let Some(fields) = extra.as_object() {
        for (key, value) in fields {
            spec[key] = value.clone();
        }
    }
    let body = json!({ "queries": { "q": spec } });
    read_group(e, &body).map(|value| value["results"]["q"].clone())
}

fn values(e: &Engine, projection: &str, extra: Value) -> Vec<Value> {
    read(e, projection, extra).expect("read_group")["rows"]
        .as_array()
        .expect("projection rows")
        .iter()
        .map(|row| row["value"].clone())
        .collect()
}

fn col(rows: &[Value], field: &str) -> Vec<String> {
    let mut out: Vec<String> = rows
        .iter()
        .map(|row| row[field].as_str().expect("string field").to_owned())
        .collect();
    out.sort();
    out
}

fn pairs(rows: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = rows
        .iter()
        .map(|row| {
            format!(
                "({},{})",
                row["left"].as_str().unwrap(),
                row["right"].as_str().unwrap()
            )
        })
        .collect();
    out.sort();
    out
}

fn item(e: &mut Engine, item_name: &str, group: &str, sub: &str) -> EntityId {
    let args = from_json(&json!({ "name": item_name, "group": group, "sub": sub })).expect("args");
    e.create(&name("test.comp/item@1"), &args)
        .expect("create item")
}

#[test]
fn private_index_false_projections_are_hidden_but_feed_same_plugin_unary() {
    let torrent = Torrent::new("private");
    let mut e = open_at(&torrent.0, COMPOSED.as_bytes());
    let item_id = item(&mut e, "x", "g", "s1");

    let catalog = e.catalog().expect("catalog");
    let listed: Vec<String> = catalog["projections"]
        .as_array()
        .expect("projections")
        .iter()
        .map(|row| row["name"].as_str().expect("name").to_owned())
        .collect();
    for public in [
        "test.comp/labels",
        "test.comp/by_group",
        "test.comp/by_place",
        "test.comp/plain_left",
        "test.comp/distinct_left",
    ] {
        assert!(listed.iter().any(|entry| entry == public), "{listed:?}");
    }
    for private in ["test.comp/left", "test.comp/right"] {
        assert!(!listed.iter().any(|entry| entry == private), "{listed:?}");
        let err = read(&e, private, json!({})).expect_err("private read");
        assert_eq!((err.status, err.code), (404, "unknown_projection"), "{err}");
        assert!(e.projection_info(private).is_err());
    }

    assert_eq!(
        values(&e, "test.comp/labels", json!({})),
        vec![json!({"group":"g","sub":"s1","name":"x","key_width":3})]
    );
    e.write(
        item_id,
        &trait_id("test.comp/Item"),
        "set_place",
        &from_json(&json!({"group":"g2","sub":"s2"})).unwrap(),
    )
    .expect("set_place");
    assert_eq!(
        values(&e, "test.comp/labels", json!({})),
        vec![json!({"group":"g2","sub":"s2","name":"x","key_width":3})],
        "unary downstream must move without leaving old rows"
    );
}

#[test]
fn join_matches_on_the_first_logical_key_component() {
    let torrent = Torrent::new("join-one");
    let mut e = open_at(&torrent.0, COMPOSED.as_bytes());
    item(&mut e, "x", "g", "s1");
    item(&mut e, "y", "g", "s2");
    item(&mut e, "z", "h", "s1");

    let rows = values(&e, "test.comp/by_group", json!({}));
    assert_eq!(
        pairs(&rows),
        vec!["(x,x)", "(x,y)", "(y,x)", "(y,y)", "(z,z)"]
    );
    assert!(rows.iter().all(|row| {
        row["left_width"] == json!(3)
            && row["right_width"] == json!(3)
            && row["left_id"]["$ref"].is_string()
            && row["right_id"]["$ref"].is_string()
    }));
    assert_eq!(
        values(&e, "test.comp/by_group", json!({ "prefix": ["g"] })).len(),
        4
    );
}

#[test]
fn join_on_two_requires_both_leading_key_components() {
    let torrent = Torrent::new("join-two");
    let mut e = open_at(&torrent.0, COMPOSED.as_bytes());
    item(&mut e, "x", "g", "s1");
    item(&mut e, "y", "g", "s1");
    item(&mut e, "z", "g", "s2");

    let rows = values(&e, "test.comp/by_place", json!({}));
    assert_eq!(
        pairs(&rows),
        vec!["(x,x)", "(x,y)", "(y,x)", "(y,y)", "(z,z)"]
    );
    let s1 = values(&e, "test.comp/by_place", json!({ "prefix": ["g", "s1"] }));
    assert_eq!(pairs(&s1), vec!["(x,x)", "(x,y)", "(y,x)", "(y,y)"]);
}

#[test]
fn non_distinct_keeps_paths_while_distinct_uses_key_and_cover_and_retracts_last() {
    let torrent = Torrent::new("distinct");
    let mut e = open_at(&torrent.0, COMPOSED.as_bytes());
    let a1 = item(&mut e, "same", "g", "s1");
    let b1 = item(&mut e, "other", "g", "s1");
    let a2 = item(&mut e, "same", "g", "s2");

    assert_eq!(values(&e, "test.comp/plain_left", json!({})).len(), 9);
    let distinct = values(&e, "test.comp/distinct_left", json!({}));
    assert_eq!(distinct.len(), 3, "{distinct:?}");
    assert_eq!(col(&distinct, "name"), vec!["other", "same", "same"]);

    e.delete(b1).expect("delete other");
    assert_eq!(values(&e, "test.comp/plain_left", json!({})).len(), 4);
    let distinct = values(&e, "test.comp/distinct_left", json!({}));
    assert_eq!(col(&distinct, "name"), vec!["same", "same"]);

    e.delete(a1).expect("delete first same");
    assert_eq!(values(&e, "test.comp/plain_left", json!({})).len(), 1);
    let distinct = values(&e, "test.comp/distinct_left", json!({}));
    assert_eq!(distinct.len(), 1, "{distinct:?}");
    assert_eq!(distinct[0]["name"], json!("same"));

    e.delete(a2).expect("delete last same");
    assert!(values(&e, "test.comp/distinct_left", json!({})).is_empty());
    assert!(values(&e, "test.comp/plain_left", json!({})).is_empty());
}

#[test]
fn join_handles_both_sides_changing_in_one_commit() {
    let torrent = Torrent::new("both-sides");
    let mut e = open_at(&torrent.0, COMPOSED.as_bytes());
    item(&mut e, "a", "g2", "s1");
    let b = item(&mut e, "b", "g1", "s1");
    assert_eq!(
        pairs(&values(&e, "test.comp/by_group", json!({}))),
        vec!["(a,a)", "(b,b)"]
    );

    e.write(
        b,
        &trait_id("test.comp/Item"),
        "set_place",
        &from_json(&json!({"group":"g2","sub":"s1"})).unwrap(),
    )
    .expect("move b");
    let after = values(&e, "test.comp/by_group", json!({}));
    assert_eq!(pairs(&after), vec!["(a,a)", "(a,b)", "(b,a)", "(b,b)"]);
    assert!(after.iter().all(|row| row["group"] == json!("g2")));
}

#[test]
fn same_plugin_cycles_and_missing_dependencies_are_rejected() {
    Registry::load([STDLIB.as_bytes(), COMPOSED.as_bytes()]).expect("valid composition loads");
    for (source, plugin) in [
        (CYCLE, "test.cycle"),
        (MISSING, "test.missing"),
        (MISSING_JOIN, "test.missingjoin"),
    ] {
        let err = Registry::load([STDLIB.as_bytes(), source.as_bytes()])
            .expect_err("bad dependency must fail registration");
        assert!(err.to_string().contains(plugin), "{err}");
    }
}

#[test]
fn private_projection_cannot_be_referenced_from_another_plugin() {
    let public = CONSUMER.replace("UPSTREAM", "open");
    Registry::load([STDLIB.as_bytes(), PROVIDER.as_bytes(), public.as_bytes()])
        .expect("public upstream crosses plugins");

    let private = CONSUMER.replace("UPSTREAM", "secret");
    let err = Registry::load([STDLIB.as_bytes(), PROVIDER.as_bytes(), private.as_bytes()])
        .expect_err("private projection must stay inside its plugin");
    assert!(
        err.to_string().contains("test.provider") || err.to_string().contains("test.consumer"),
        "{err}"
    );
}

#[test]
fn installing_a_consumer_backfills_an_existing_index_then_retracts_its_last_contribution() {
    let torrent = Torrent::new("late-consumer");
    let mut e = open_at(&torrent.0, PROVIDER.as_bytes());
    let new = |e: &mut Engine| {
        e.create(
            &name("std/context@1"),
            &from_json(&json!({"title":"same"})).unwrap(),
        )
        .unwrap()
    };
    let first = new(&mut e);
    let second = new(&mut e);
    let consumer = CONSUMER
        .replace("UPSTREAM", "open")
        .replace("index = true", "distinct = true, index = true");
    e.plugin_via_draft(consumer.as_bytes(), true).unwrap();
    let labels = |e: &Engine| col(&values(e, "test.consumer/use", json!({})), "title");
    assert_eq!(labels(&e), ["same"]);
    e.delete(first).unwrap();
    assert_eq!(labels(&e), ["same"]);
    e.delete(second).unwrap();
    assert!(labels(&e).is_empty());
}

#[test]
fn a_new_join_keeps_each_input_occurrence_and_distinguishes_refs_from_text() {
    let vault = Torrent::new("typed-paths");
    let mut e = open_at(&vault.0, PROVIDER.as_bytes());
    let id = e
        .create(
            &name("std/context@1"),
            &from_json(&json!({"title":"K"})).unwrap(),
        )
        .unwrap();
    e.install_plugin_on(MAIN_ROOT, br#"
plugin "test.typed" { api = 1 }
projection "test.typed/paths" {
  from = "std/Context@1",
  flat_map = function(t)
    return { {key = {t.id}, value = "first"}, {key = {t.id}, value = "second"}, {key = {t.id.id}, value = "text"} }
  end,
  index = false,
}
projection "test.typed/refs" {
  from = "std/Context@1",
  map = function(t) return {t.id}, t.id end,
  index = false,
}
projection "test.typed/result" {
  from = { projection = "test.typed/paths" },
  join = { projection = "test.typed/refs", on = 1 },
  map = function(t) return t.left.key, { path = t.left.value, id = t.right.value } end,
  index = true,
}
"#).unwrap();
    let rows = |e: &Engine| values(e, "test.typed/result", json!({}));
    let paths = rows(&e);
    assert_eq!(col(&paths, "path"), ["first", "second"]);
    assert!(paths
        .iter()
        .all(|r| r["id"] == json!({"$ref":id.to_string()})));
    e.delete(id).unwrap();
    assert!(rows(&e).is_empty());
}

#[test]
fn excessive_join_fanout_rolls_back_instead_of_publishing_a_partial_result() {
    let torrent = Torrent::new("fanout");
    let mut e = open_at(
        &torrent.0,
        br#"
plugin "test.limit" { api = 1 }
projection "test.limit/input" {
  from = "std/Titled@1",
  flat_map = function(t)
    local rows = {}
    for i = 1, 257 do rows[i] = { key = { t.Titled.title, i }, value = i } end
    return rows
  end,
  index = false,
}
projection "test.limit/pairs" {
  from = { projection = "test.limit/input" },
  join = { projection = "test.limit/input", on = 1 },
  map = function(t) return t.left.key, t.right.value end,
  index = true,
}
"#,
    );
    let before = e.volume().root(MAIN_ROOT).unwrap();
    let result = e.create(
        &name("std/context@1"),
        &from_json(&json!({"title":"many"})).unwrap(),
    );
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("test.limit/pairs") && error.contains("257 × 257"),
        "{error}"
    );
    assert_eq!(e.volume().root(MAIN_ROOT).unwrap(), before);
    assert!(values(&e, "test.limit/pairs", json!({})).is_empty());
}

#[test]
fn transitive_upstream_redefinition_retires_downstream_cursor_and_rebuilds_rows() {
    let torrent = Torrent::new("revision");
    let mut e = open_at(&torrent.0, REV_V1.as_bytes());
    for label in ["a", "b"] {
        let args = from_json(&json!({ "label": label })).expect("args");
        e.create(&name("test.rev/tag@1"), &args)
            .expect("create tag");
    }
    let page = |engine: &Engine| {
        read(
            engine,
            REV_FINAL,
            json!({"window":{"kind":"page","limit":1}}),
        )
        .expect("page")
    };
    let first = page(&e);
    let def1 = first["definition"].as_str().expect("definition").to_owned();
    let cursor = first["next"].as_str().expect("next cursor").to_owned();
    assert_eq!(
        col(&values(&e, REV_FINAL, json!({})), "label"),
        vec!["final:mid:base:a", "final:mid:base:b"]
    );

    let v2 = REV_V1.replace("base:", "base2:");
    e.plugin_via_draft(v2.as_bytes(), true)
        .expect("reinstall with changed base");
    let second = page(&e);
    assert_ne!(
        def1,
        second["definition"].as_str().expect("definition"),
        "transitive upstream change must bump fingerprint"
    );
    let stale = read(
        &e,
        REV_FINAL,
        json!({ "window": { "kind": "page", "limit": 1, "after": cursor } }),
    )
    .expect_err("old downstream cursor is stale");
    assert_eq!((stale.status, stale.code), (409, "stale_cursor"), "{stale}");
    assert_eq!(
        col(&values(&e, REV_FINAL, json!({})), "label"),
        vec!["final:mid:base2:a", "final:mid:base2:b"]
    );
}

#[test]
fn composition_survives_reopen_rebuild_and_export_import() {
    let torrent = Torrent::new("persist");
    let mut e = open_at(&torrent.0, COMPOSED.as_bytes());
    item(&mut e, "a", "g", "s1");
    item(&mut e, "b", "g", "s2");

    let projections = [
        "test.comp/labels",
        "test.comp/by_group",
        "test.comp/by_place",
        "test.comp/plain_left",
        "test.comp/distinct_left",
    ];
    let snapshot = |engine: &Engine| -> Vec<Vec<String>> {
        projections
            .iter()
            .map(|projection| {
                let mut rows: Vec<String> = values(engine, projection, json!({}))
                    .iter()
                    .map(|row| row.to_string())
                    .collect();
                rows.sort();
                rows
            })
            .collect()
    };
    let before = snapshot(&e);
    assert!(before.iter().all(|rows| !rows.is_empty()), "{before:?}");
    drop(e);

    let reopened = reopen_at(&torrent.0);
    assert_eq!(snapshot(&reopened), before);
    reopened.rebuild_projections(MAIN_ROOT).expect("rebuild");
    assert_eq!(snapshot(&reopened), before);

    let dir = std::env::temp_dir().join(format!("synap-compose-export-{}", EntityId::new()));
    assert_eq!(reopened.export_text(&dir).expect("export").entities, 2);
    let source = std::fs::read(dir.join("plugins").join("test.comp.lua")).expect("exported plugin");
    let fresh = Torrent::new("import");
    let mut imported = open_at(&fresh.0, &source);
    let report = imported
        .import_text(&dir, ImportOptions::default())
        .expect("import");
    assert_eq!(report.created, 2, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(snapshot(&imported), before);
    let _ = std::fs::remove_dir_all(&dir);
}
