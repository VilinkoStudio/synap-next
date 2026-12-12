//! 投影的两种源形态：一个实体产出多行（`flat_map`）、多个数据源 Trait（`from = { ... }`）。
//!
//! `flat_map` 的行随实体更新增删：重打标签后旧标签的行必须消失，不留残影；
//! `from` 数组是 OR 并集；`text_prefix` / `prefix` 两种窗口互斥；
//! 导出再导入一份新库，投影定义（基数与数据源）原样回来且照常建树。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use synap_core::{EntityId, TraitId};
use synap_runtime::{
    from_json, read_group, Engine, ImportOptions, VersionedName, STDLIB,
};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const NOTES: &str = r#"
plugin "test.notes" { api = 1 }

schema "test.notes/note" {
  compose = {
    title = "std/Title@1",
    tags  = "std/Tags@1",
  },
}

trait "test.notes/Leaf@1" {
  read = { label = "text" },
}

trait "test.notes/Root@1" {
  read = { label = "text" },
}

schema "test.notes/leaf" {
  fields = { label = "text" },
  args = { label = "text" },
  construct = function(args) return { label = args.label } end,
}

schema "test.notes/root" {
  fields = { label = "text" },
  args = { label = "text" },
  construct = function(args) return { label = args.label } end,
}

impl "test.notes/Leaf@1" {
  schema = "test.notes/leaf@1",
  extract = function(r) return { label = r.label } end,
}

impl "test.notes/Root@1" {
  schema = "test.notes/root@1",
  extract = function(r) return { label = r.label } end,
}

-- 一条实体一行一个标签。
projection "test.notes/by_tag" {
  from = "std/Tagged@1",
  flat_map = function(t)
    local rows = {}
    for _, tag in ipairs(t.Tagged.tags) do
      rows[#rows + 1] = { key = { tag }, value = { id = t.id, tag = tag } }
    end
    return rows
  end,
  index = true,
}

-- 两个互不相干的 Trait：命中任意一个就进来。
projection "test.notes/by_source" {
  from = { "test.notes/Leaf@1", "test.notes/Root@1" },
  map = function(t)
    local source, label
    if t.Leaf then
      source, label = "leaf", t.Leaf.label
    else
      source, label = "root", t.Root.label
    end
    return { source .. "/" .. label }, { id = t.id, source = source, label = label }
  end,
  index = true,
}
"#;

struct Torrent(PathBuf);

impl Torrent {
    fn new(tag: &str) -> Self {
        Self(
            std::env::temp_dir()
                .join(format!("synap-flatmap-{tag}-{}.redb", EntityId::new())),
        )
    }

    fn open(&self, extra: &[&[u8]]) -> Engine {
        open_at(&self.0, extra)
    }
}

impl Drop for Torrent {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn open_at(path: &Path, extra: &[&[u8]]) -> Engine {
    let mut sources = vec![STDLIB.as_bytes()];
    sources.extend_from_slice(extra);
    Engine::open_with_workers(
        Volume::create(path, MasterCustody::Embedded)
            .expect("create volume")
            .volume,
        &sources,
        1,
        1,
    )
    .expect("open engine")
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn trait_id(text: &str) -> TraitId {
    TraitId::parse(text, 1).expect("trait id")
}

fn rows(e: &Engine, projection: &str, extra: Value) -> Vec<Value> {
    let mut spec = json!({ "projection": projection });
    if let Some(fields) = extra.as_object() {
        for (key, value) in fields {
            spec[key] = value.clone();
        }
    }
    let body = json!({ "queries": { "q": spec } });
    read_group(e, &body).expect("read_group")["results"]["q"]["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn values(e: &Engine, projection: &str, extra: Value) -> Vec<Value> {
    rows(e, projection, extra)
        .into_iter()
        .map(|row| row["value"].clone())
        .collect()
}

fn note(e: &mut Engine, title: &str, tags: &[&str]) -> EntityId {
    e.create(
        &name("test.notes/note@1"),
        &from_json(&json!({ "title": title, "tags": tags })).unwrap(),
    )
    .expect("create note")
}

fn tag(tags: &[&str]) -> Vec<String> {
    tags.iter().map(|tag| (*tag).to_owned()).collect()
}

#[test]
fn flat_map_emits_one_row_per_tag_and_retagging_leaves_no_residue() {
    let torrent = Torrent::new("retag");
    let mut e = torrent.open(&[NOTES.as_bytes()]);
    let id = note(&mut e, "旅行", &["work", "travel", "food"]);
    let all: Vec<String> = values(&e, "test.notes/by_tag", json!({}))
        .iter()
        .map(|value| value["tag"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(all, tag(&["food", "travel", "work"]));
    assert!(values(&e, "test.notes/by_tag", json!({}))
        .iter()
        .all(|value| value["id"] == json!({ "$ref": id.to_string() })));

    e.write(
        id,
        &trait_id("std/Tagged"),
        "set_tags",
        &from_json(&json!({ "tags": ["work", "later"] })).unwrap(),
    )
    .expect("retag");

    let all: Vec<String> = values(&e, "test.notes/by_tag", json!({}))
        .iter()
        .map(|value| value["tag"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(all, tag(&["later", "work"]), "old tag rows must be gone");
    assert!(values(&e, "test.notes/by_tag", json!({ "text_prefix": "tra" })).is_empty());
    assert!(values(&e, "test.notes/by_tag", json!({ "text_prefix": "foo" })).is_empty());
    assert_eq!(
        values(&e, "test.notes/by_tag", json!({ "text_prefix": "wor" })).len(),
        1
    );

    e.write(
        id,
        &trait_id("std/Tagged"),
        "set_tags",
        &from_json(&json!({ "tags": [] })).unwrap(),
    )
    .expect("clear tags");
    assert!(values(&e, "test.notes/by_tag", json!({})).is_empty());
}

#[test]
fn from_array_is_an_or_union_of_every_source_trait() {
    let torrent = Torrent::new("union");
    let mut e = torrent.open(&[NOTES.as_bytes()]);
    let leaf = e
        .create(
            &name("test.notes/leaf@1"),
            &from_json(&json!({ "label": "alpha" })).unwrap(),
        )
        .expect("leaf");
    let root = e
        .create(
            &name("test.notes/root@1"),
            &from_json(&json!({ "label": "beta" })).unwrap(),
        )
        .expect("root");
    // 只有 Title 的实体不属于这两个 Trait，不该出现在并集里。
    e.create(
        &name("std/context@1"),
        &from_json(&json!({ "title": "outsider", "body": "" })).unwrap(),
    )
    .expect("outsider");

    let rows = values(&e, "test.notes/by_source", json!({}));
    let pairs: Vec<(String, String)> = rows
        .iter()
        .map(|value| {
            (
                value["source"].as_str().unwrap().to_owned(),
                value["label"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("leaf".to_owned(), "alpha".to_owned()),
            ("root".to_owned(), "beta".to_owned()),
        ]
    );
    let ids: Vec<String> = rows
        .iter()
        .map(|value| value["id"]["$ref"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec![leaf.to_string(), root.to_string()]);

    // 单数据源写回字符串，多数据源写回数组：和声明同形。
    let single = e
        .projection_info_at(MAIN_ROOT, "test.notes/by_tag")
        .expect("by_tag info");
    assert_eq!(single["from"], json!("std/Tagged@1"));
    let multi = e
        .projection_info_at(MAIN_ROOT, "test.notes/by_source")
        .expect("by_source info");
    assert_eq!(
        multi["from"],
        json!(["test.notes/Leaf@1", "test.notes/Root@1"])
    );
}

#[test]
fn text_prefix_windows_and_prefix_is_mutually_exclusive() {
    let torrent = Torrent::new("window");
    let mut e = torrent.open(&[NOTES.as_bytes()]);
    note(&mut e, "一", &["home", "work"]);
    note(&mut e, "二", &["garden"]);

    let home = values(&e, "test.notes/by_tag", json!({ "text_prefix": "hom" }));
    assert_eq!(home.len(), 1);
    assert_eq!(home[0]["tag"], json!("home"));
    let empty = values(&e, "test.notes/by_tag", json!({ "text_prefix": "zzz" }));
    assert!(empty.is_empty());
    // 整棵扫时按标签字节序。
    let tags: Vec<String> = values(&e, "test.notes/by_tag", json!({}))
        .iter()
        .map(|value| value["tag"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(tags, tag(&["garden", "home", "work"]));

    let body = json!({
        "queries": {
            "q": {
                "projection": "test.notes/by_tag",
                "prefix": ["home"],
                "text_prefix": "hom",
            }
        }
    });
    let error = read_group(&e, &body).expect_err("prefix and text_prefix must not combine");
    assert_eq!(error.code, "invalid_query");
    assert!(
        error.message.contains("mutually exclusive"),
        "{}",
        error.message
    );
}

#[test]
fn export_and_import_carry_flat_map_and_multi_from_definitions() {
    let torrent = Torrent::new("source");
    let mut e = torrent.open(&[NOTES.as_bytes()]);
    note(&mut e, "旅行", &["work", "travel"]);
    e.create(
        &name("test.notes/leaf@1"),
        &from_json(&json!({ "label": "alpha" })).unwrap(),
    )
    .expect("leaf");

    let dir = std::env::temp_dir().join(format!("synap-flatmap-export-{}", EntityId::new()));
    let report = e.export_text(&dir).expect("export");
    assert!(report.plugins > 0);
    assert_eq!(report.entities, 2);
    let exported =
        std::fs::read_to_string(dir.join("plugins").join("test.notes.lua")).expect("plugin file");
    assert!(exported.contains("flat_map = function(t)"), "{exported}");
    assert!(
        exported.contains("from = { \"test.notes/Leaf@1\", \"test.notes/Root@1\" }"),
        "{exported}"
    );

    // 新的空库里先装导出源码，再导入实体：两条投影都应照常建树。
    let fresh = Torrent::new("fresh");
    let mut empty = open_at(&fresh.0, &[exported.as_bytes()]);
    let imported = empty
        .import_text(&dir, ImportOptions::default())
        .expect("import");
    assert_eq!(imported.created, 2, "{imported:?}");
    assert!(imported.errors.is_empty(), "{imported:?}");

    let by_tag = empty
        .projection_info_at(MAIN_ROOT, "test.notes/by_tag")
        .expect("by_tag definition");
    assert_eq!(by_tag["from"], json!("std/Tagged@1"));
    let by_source = empty
        .projection_info_at(MAIN_ROOT, "test.notes/by_source")
        .expect("by_source definition");
    assert_eq!(
        by_source["from"],
        json!(["test.notes/Leaf@1", "test.notes/Root@1"])
    );

    let tags: Vec<String> = values(&empty, "test.notes/by_tag", json!({}))
        .iter()
        .map(|value| value["tag"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(tags, tag(&["travel", "work"]));
    let sources: Vec<String> = values(&empty, "test.notes/by_source", json!({}))
        .iter()
        .map(|value| value["source"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(sources, vec!["leaf".to_owned()]);

    let _ = std::fs::remove_dir_all(&dir);
}

/// `from` 只写了 `Item`，算子却读得到辅助的 `Stamp`。辅助实现换了，行就换了，
/// 命名空间的修订也必须跟着换：否则索引留旧行、旧游标也还能继续用。
const AUX_V1: &str = r#"
plugin "test.aux" { api = 1 }

trait "test.aux/Item@1" { read = { label = "text" } }
trait "test.aux/Stamp@1" { read = { stamp = "text" } }

schema "test.aux/item" {
  fields = { label = "text", stamp = "text" },
  args = { label = "text", stamp = "text" },
  construct = function(a) return { label = a.label, stamp = a.stamp } end,
}

schema "test.aux/stamp_only" {
  fields = { stamp = "text" },
  args = { stamp = "text" },
  construct = function(a) return { stamp = a.stamp } end,
}

impl "test.aux/Item@1" {
  schema = "test.aux/item@1",
  extract = function(r) return { label = r.label } end,
}

impl "test.aux/Stamp@1" {
  schema = "test.aux/item@1",
  extract = function(r) return { stamp = r.stamp } end,
}

impl "test.aux/Stamp@1" {
  schema = "test.aux/stamp_only@1",
  extract = function(r) return { stamp = r.stamp } end,
}

projection "test.aux/by_stamp" {
  from = "test.aux/Item@1",
  map = function(t)
    local stamp = t.Stamp and t.Stamp.stamp or "?"
    return { stamp, t.id }, { id = t.id, label = t.Item.label, stamp = stamp }
  end,
  index = true,
}
"#;

/// 只改辅助 Trait 的实现体：`from`、投影体和 Schema 都没动。
const AUX_V2: &str = r#"
plugin "test.aux" { api = 1 }

trait "test.aux/Item@1" { read = { label = "text" } }
trait "test.aux/Stamp@1" { read = { stamp = "text" } }

schema "test.aux/item" {
  fields = { label = "text", stamp = "text" },
  args = { label = "text", stamp = "text" },
  construct = function(a) return { label = a.label, stamp = a.stamp } end,
}

schema "test.aux/stamp_only" {
  fields = { stamp = "text" },
  args = { stamp = "text" },
  construct = function(a) return { stamp = a.stamp } end,
}

impl "test.aux/Item@1" {
  schema = "test.aux/item@1",
  extract = function(r) return { label = r.label } end,
}

impl "test.aux/Stamp@1" {
  schema = "test.aux/item@1",
  extract = function(r) return { stamp = r.stamp .. "-v2" } end,
}

impl "test.aux/Stamp@1" {
  schema = "test.aux/stamp_only@1",
  extract = function(r) return { stamp = r.stamp } end,
}

projection "test.aux/by_stamp" {
  from = "test.aux/Item@1",
  map = function(t)
    local stamp = t.Stamp and t.Stamp.stamp or "?"
    return { stamp, t.id }, { id = t.id, label = t.Item.label, stamp = stamp }
  end,
  index = true,
}
"#;

const AUX_PROJ: &str = "test.aux/by_stamp";

fn aux_read(e: &Engine, window: Value) -> Result<Value, synap_runtime::QueryError> {
    let body = json!({ "queries": { "q": { "projection": AUX_PROJ, "window": window } } });
    read_group(e, &body)
}

#[test]
fn an_auxiliary_trait_impl_change_rebuilds_the_index_and_retires_the_cursor() {
    let torrent = Torrent::new("aux");
    let mut e = torrent.open(&[AUX_V1.as_bytes()]);
    let item = e
        .create(
            &name("test.aux/item@1"),
            &from_json(&json!({ "label": "标签", "stamp": "old" })).unwrap(),
        )
        .expect("create item");
    let later = e
        .create(
            &name("test.aux/item@1"),
            &from_json(&json!({ "label": "另一个", "stamp": "later" })).unwrap(),
        )
        .expect("create second item");
    e.create(
        &name("test.aux/stamp_only@1"),
        &from_json(&json!({ "stamp": "only" })).unwrap(),
    )
    .expect("create stamp-only entity");

    let page = json!({ "kind": "page", "limit": 1 });
    let first = aux_read(&e, page.clone()).expect("first page");
    let def1 = first["results"]["q"]["definition"]
        .as_str()
        .unwrap()
        .to_owned();
    let cursor = first["results"]["q"]["next"].as_str().unwrap().to_owned();
    let all = json!({ "kind": "page", "limit": 10 });
    let before = aux_read(&e, all.clone()).expect("rows before");
    let rows_before = before["results"]["q"]["rows"].as_array().cloned().unwrap();
    // `from` 只有 Item：只有辅助 Trait 的实体本来就不在索引里。
    let stamps = |rows: &[Value]| -> Vec<String> {
        rows.iter()
            .map(|row| row["value"]["stamp"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        stamps(&rows_before),
        vec!["later", "old"],
        "{rows_before:?}"
    );

    e.plugin_via_draft(AUX_V2.as_bytes(), true)
        .expect("reinstall with the new auxiliary impl");

    let second = aux_read(&e, page).expect("page after redefinition");
    let def2 = second["results"]["q"]["definition"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(
        def1, def2,
        "an auxiliary impl change must change the fingerprint"
    );

    // 旧游标属于旧命名空间，重建后明确失效。
    let stale = aux_read(&e, json!({ "kind": "page", "limit": 1, "after": cursor }))
        .expect_err("the old cursor must be rejected");
    assert_eq!((stale.status, stale.code), (409, "stale_cursor"), "{stale}");

    // 行按新实现重算：旧值不残留。
    let after = aux_read(&e, all).expect("rows after");
    let rows_after = after["results"]["q"]["rows"].as_array().cloned().unwrap();
    assert_eq!(
        stamps(&rows_after),
        vec!["later-v2", "old-v2"],
        "{rows_after:?}"
    );
    let mut ids = rows_after
        .iter()
        .map(|row| row["value"]["id"]["$ref"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    ids.sort();
    let mut expected = vec![item.to_string(), later.to_string()];
    expected.sort();
    assert_eq!(ids, expected, "`from` is unchanged: still one row per Item");
}
