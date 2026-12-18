//! `aggregate = "sum"`：按完整逻辑键把有符号整数贡献折成一行 `{ count, sum }`。
//! 空组不留行；和为零仍留行。坏贡献与溢出让这次提交整体回滚。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use synap_core::EntityId;
use synap_runtime::{from_json, read_group, read_group_at, Engine, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const PLUGIN: &str = r#"
plugin "test.sum" { api = 1 }
trait "test.sum/Item@1" {
  read = { bucket = "text", sub = "text", n = "int" },
  write = { set = { args = { bucket = "text", sub = "text", n = "int" } } },
}
schema "test.sum/item" {
  fields = { bucket = "text", sub = "text", n = "int" },
  merge = { bucket = "lww", sub = "lww", n = "lww" },
  args = { bucket = "text", sub = "text", n = "int" },
  construct = function(a) return { bucket = a.bucket, sub = a.sub, n = a.n } end,
}
impl "test.sum/Item@1" {
  schema = "test.sum/item@1",
  extract = function(r) return { bucket = r.bucket, sub = r.sub, n = r.n } end,
  set = function(r, a) r.bucket = a.bucket; r.sub = a.sub; r.n = a.n; return r end,
}
projection "test.sum/raw" {
  from = "test.sum/Item@1",
  map = function(t) return { t.Item.bucket }, { n = t.Item.n } end,
  index = true,
}
projection "test.sum/folded" {
  from = "test.sum/Item@1",
  map = function(t) return { t.Item.bucket, t.Item.sub }, t.Item.n end,
  aggregate = "sum",
  index = true,
}
projection "test.sum/fan" {
  from = "test.sum/Item@1",
  flat_map = function(t)
    local n, bucket = t.Item.n, t.Item.bucket
    return {
      { key = { bucket, "a" }, value = n },
      { key = { bucket, "a" }, value = n },
      { key = { bucket, "b" }, value = 0 },
    }
  end,
  aggregate = "sum",
  index = true,
}
projection "test.sum/pieces" {
  from = "test.sum/Item@1",
  map = function(t) return { t.Item.bucket }, { length = #t.Item.bucket } end,
  index = false,
}
projection "test.sum/lengths" {
  from = { projection = "test.sum/pieces" },
  map = function(row) return { 0 }, row.value.length end,
  aggregate = "sum",
  index = true,
}
projection "test.sum/counted" {
  from = { projection = "test.sum/pieces" },
  map = function(row) return { row.key[1] }, 1 end,
  aggregate = "sum",
  index = true,
}
projection "test.sum/hidden" {
  from = "test.sum/Item@1",
  map = function(t) return { t.Item.bucket }, t.Item.n end,
  aggregate = "sum",
  index = false,
}
projection "test.sum/report" {
  from = { projection = "test.sum/hidden" },
  map = function(t) return { t.key[1] }, { count = t.value.count, total = t.value.sum } end,
  index = true,
}
"#;

struct Vault(PathBuf);

impl Vault {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!("synap-sum-{tag}-{}.redb", EntityId::new())))
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn open_at(path: &Path, plugin: &str) -> Engine {
    let volume = Volume::create(path, MasterCustody::Embedded)
        .expect("create")
        .volume;
    let engine = Engine::open_with_workers(volume, &[STDLIB.as_bytes(), plugin.as_bytes()], 1, 1)
        .expect("open engine");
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

fn trait_id() -> synap_core::TraitId {
    synap_core::TraitId::parse("test.sum/Item", 1).expect("trait")
}

fn read_at(engine: &Engine, root: &str, projection: &str, extra: Value) -> Value {
    let mut spec = json!({ "projection": projection });
    if let Some(fields) = extra.as_object() {
        for (key, value) in fields {
            spec[key] = value.clone();
        }
    }
    read_group_at(engine, &json!({ "queries": { "q": spec } }), root).expect("read")["results"]["q"]
        .clone()
}

fn rows(engine: &Engine, projection: &str, extra: Value) -> Vec<Value> {
    read_at(engine, MAIN_ROOT, projection, extra)["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn cover(row: &Value) -> (i64, i64) {
    let value = &row["value"];
    let object = value.as_object().expect("cover object");
    assert_eq!(object.len(), 2, "{value}");
    (
        value["count"].as_i64().expect("count"),
        value["sum"].as_i64().expect("sum"),
    )
}

fn only(engine: &Engine, projection: &str, prefix: Value) -> (i64, i64) {
    let found = rows(engine, projection, json!({ "prefix": prefix }));
    assert_eq!(found.len(), 1, "{projection} {found:?}");
    cover(&found[0])
}

fn none(engine: &Engine, projection: &str, prefix: Value) {
    assert!(
        rows(engine, projection, json!({ "prefix": prefix })).is_empty(),
        "{projection} {prefix}"
    );
}

fn item(engine: &mut Engine, bucket: &str, sub: &str, n: i64) -> EntityId {
    engine
        .create(
            &name("test.sum/item@1"),
            &from_json(&json!({ "bucket": bucket, "sub": sub, "n": n })).unwrap(),
        )
        .expect("create item")
}

fn set(engine: &mut Engine, id: EntityId, bucket: &str, sub: &str, n: i64) {
    engine
        .write(
            id,
            &trait_id(),
            "set",
            &from_json(&json!({ "bucket": bucket, "sub": sub, "n": n })).unwrap(),
        )
        .expect("set item");
}

fn raw_ns(engine: &Engine, bucket: &str) -> Vec<i64> {
    let mut values: Vec<i64> = rows(engine, "test.sum/raw", json!({ "prefix": [bucket] }))
        .iter()
        .map(|row| {
            let value = &row["value"];
            assert!(value.get("count").is_none() && value.get("sum").is_none());
            value["n"].as_i64().expect("raw n")
        })
        .collect();
    values.sort();
    values
}

fn report(engine: &Engine, bucket: &str) -> (i64, i64) {
    let found = rows(engine, "test.sum/report", json!({ "prefix": [bucket] }));
    assert_eq!(found.len(), 1, "{bucket} {found:?}");
    let value = &found[0]["value"];
    (
        value["count"].as_i64().expect("count"),
        value["total"].as_i64().expect("total"),
    )
}

#[test]
fn sums_group_the_full_key_and_keep_a_zero_total() {
    let vault = Vault::new("groups");
    let mut engine = open_at(&vault.0, PLUGIN);
    let first = item(&mut engine, "aa", "x", 3);
    let second = item(&mut engine, "aa", "y", 4);
    item(&mut engine, "aa", "y", -4);
    let fourth = item(&mut engine, "b", "x", 0);

    assert_eq!(raw_ns(&engine, "aa"), vec![-4, 3, 4]);
    assert_eq!(rows(&engine, "test.sum/folded", json!({})).len(), 3);
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "x"])), (1, 3));
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "y"])), (2, 0));
    assert_eq!(only(&engine, "test.sum/folded", json!(["b", "x"])), (1, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["aa", "a"])), (6, 6));
    assert_eq!(only(&engine, "test.sum/fan", json!(["aa", "b"])), (3, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["b", "a"])), (2, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["b", "b"])), (1, 0));
    assert_eq!(only(&engine, "test.sum/lengths", json!([0])), (4, 7));
    assert_eq!(only(&engine, "test.sum/counted", json!(["aa"])), (3, 3));
    assert_eq!(only(&engine, "test.sum/counted", json!(["b"])), (1, 1));
    assert_eq!(report(&engine, "aa"), (3, 3));
    assert_eq!(report(&engine, "b"), (1, 0));
    let hidden = read_group(
        &engine,
        &json!({ "queries": { "q": { "projection": "test.sum/hidden" } } }),
    );
    assert!(hidden.is_err(), "private sum is not a query source");

    drop(engine);
    let mut engine = reopen_at(&vault.0);
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "y"])), (2, 0));
    assert_eq!(report(&engine, "aa"), (3, 3));

    set(&mut engine, first, "c", "x", 3);
    none(&engine, "test.sum/folded", json!(["aa", "x"]));
    assert_eq!(only(&engine, "test.sum/folded", json!(["c", "x"])), (1, 3));
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "y"])), (2, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["aa", "a"])), (4, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["aa", "b"])), (2, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["c", "a"])), (2, 6));
    assert_eq!(only(&engine, "test.sum/fan", json!(["c", "b"])), (1, 0));
    assert_eq!(only(&engine, "test.sum/lengths", json!([0])), (4, 6));
    assert_eq!(only(&engine, "test.sum/counted", json!(["aa"])), (2, 2));
    assert_eq!(only(&engine, "test.sum/counted", json!(["c"])), (1, 1));
    assert_eq!(report(&engine, "aa"), (2, 0));
    assert_eq!(report(&engine, "c"), (1, 3));

    engine
        .rebuild_projections(MAIN_ROOT)
        .expect("rebuild projections");
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "y"])), (2, 0));
    assert_eq!(only(&engine, "test.sum/fan", json!(["c", "a"])), (2, 6));
    assert_eq!(report(&engine, "aa"), (2, 0));

    engine.delete(second).expect("delete +4");
    assert_eq!(
        only(&engine, "test.sum/folded", json!(["aa", "y"])),
        (1, -4)
    );
    assert_eq!(only(&engine, "test.sum/fan", json!(["aa", "a"])), (2, -8));
    assert_eq!(only(&engine, "test.sum/fan", json!(["aa", "b"])), (1, 0));
    assert_eq!(only(&engine, "test.sum/lengths", json!([0])), (3, 4));
    assert_eq!(only(&engine, "test.sum/counted", json!(["aa"])), (1, 1));
    assert_eq!(report(&engine, "aa"), (1, -4));

    engine.delete(fourth).expect("delete zero");
    none(&engine, "test.sum/folded", json!(["b", "x"]));
    none(&engine, "test.sum/fan", json!(["b", "a"]));
    none(&engine, "test.sum/fan", json!(["b", "b"]));
    none(&engine, "test.sum/counted", json!(["b"]));
    none(&engine, "test.sum/report", json!(["b"]));
    assert_eq!(only(&engine, "test.sum/lengths", json!([0])), (2, 3));
    assert!(engine.issues().is_empty(), "{:?}", engine.issues());
}

#[test]
fn draft_sums_stay_on_the_draft_root_until_apply() {
    let vault = Vault::new("draft");
    let mut engine = open_at(&vault.0, PLUGIN);
    let id = item(&mut engine, "aa", "x", 5);
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "x"])), (1, 5));

    let draft = engine.open_draft().expect("draft");
    let root = Volume::draft_root_name(&draft);
    let draft_rows = read_at(
        &engine,
        &root,
        "test.sum/folded",
        json!({ "prefix": ["aa", "x"] }),
    )["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(draft_rows.len(), 1);
    assert_eq!(cover(&draft_rows[0]), (1, 5));

    engine
        .create_in_draft(
            &draft,
            &name("test.sum/item@1"),
            &from_json(&json!({ "bucket": "aa", "sub": "x", "n": -5 })).unwrap(),
        )
        .expect("draft create");
    let drafted = read_at(
        &engine,
        &root,
        "test.sum/folded",
        json!({ "prefix": ["aa", "x"] }),
    )["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(cover(&drafted[0]), (2, 0));
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "x"])), (1, 5));
    engine.discard_draft(&draft).expect("discard");
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "x"])), (1, 5));

    let draft = engine.open_draft().expect("second draft");
    let root = Volume::draft_root_name(&draft);
    engine
        .write_in_draft(
            &draft,
            id,
            &trait_id(),
            "set",
            &from_json(&json!({ "bucket": "bb", "sub": "x", "n": 5 })).unwrap(),
        )
        .expect("draft move");
    let moved = read_at(
        &engine,
        &root,
        "test.sum/folded",
        json!({ "prefix": ["bb", "x"] }),
    )["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(cover(&moved[0]), (1, 5));
    assert!(read_at(
        &engine,
        &root,
        "test.sum/folded",
        json!({ "prefix": ["aa", "x"] }),
    )["rows"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(only(&engine, "test.sum/folded", json!(["aa", "x"])), (1, 5));
    engine.apply_draft(&draft, true).expect("apply");
    none(&engine, "test.sum/folded", json!(["aa", "x"]));
    assert_eq!(only(&engine, "test.sum/folded", json!(["bb", "x"])), (1, 5));
    assert_eq!(report(&engine, "bb"), (1, 5));
}

#[test]
fn malformed_contributions_and_overflow_roll_back() {
    let bad = r#"
plugin "test.bad" { api = 1 }
projection "test.bad/sum" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, t.Titled.title end,
  aggregate = "sum",
  index = true,
}
"#;
    let vault = Vault::new("bad");
    let mut engine = open_at(&vault.0, bad);
    let before = engine.volume().root(MAIN_ROOT).unwrap();
    let error = engine
        .create(
            &name("std/context@1"),
            &from_json(&json!({ "title": "nope" })).unwrap(),
        )
        .expect_err("string contribution")
        .to_string();
    assert!(error.contains("contribution must be an integer"), "{error}");
    assert_eq!(engine.volume().root(MAIN_ROOT).unwrap(), before);
    assert!(rows(&engine, "test.bad/sum", json!({})).is_empty());

    // 输入不跨过 LuaJIT 的精确整数边界。先累计 1023 份 2^53，离 i64 溢出只差一份。
    let wide = r#"
plugin "test.wide" { api = 1 }
projection "test.wide/sum" {
  from = "std/Titled@1",
  flat_map = function(t)
    local rows = {}
    local n = tonumber(t.Titled.title)
    for i = 1, math.abs(n) do
      rows[i] = { key = { "all" }, value = (n < 0 and i % 2 == 0) and -(2^53) or 2^53 }
    end
    return rows
  end,
  aggregate = "sum",
  index = true,
}
"#;
    let wide_vault = Vault::new("wide");
    let mut engine = open_at(&wide_vault.0, wide);
    let add = |e: &mut Engine, n: i32| {
        e.create(
            &name("std/context@1"),
            &from_json(&json!({"title": n.to_string()})).unwrap(),
        )
    };
    add(&mut engine, 512).unwrap();
    add(&mut engine, 511).unwrap();
    add(&mut engine, -2).expect("opposite contributions must cancel before narrowing");
    let before = engine.volume().root(MAIN_ROOT).unwrap();
    let error = add(&mut engine, 1)
        .expect_err("i64 sum overflow")
        .to_string();
    assert!(error.contains("aggregate sum overflow"), "{error}");
    assert_eq!(engine.volume().root(MAIN_ROOT).unwrap(), before);
    assert_eq!(
        only(&engine, "test.wide/sum", json!(["all"])),
        (1025, 1023_i64 << 53)
    );
}

#[test]
fn describe_exposes_only_public_aggregates() {
    let vault = Vault::new("describe");
    let engine = open_at(&vault.0, PLUGIN);
    let described = engine.describe().expect("describe");
    let projections = described["projections"].as_array().expect("projections");
    let find = |name: &str| {
        projections
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    assert_eq!(find("test.sum/folded")["aggregate"], json!("sum"));
    assert_eq!(find("test.sum/lengths")["aggregate"], json!("sum"));
    assert_eq!(find("test.sum/counted")["aggregate"], json!("sum"));
    assert!(find("test.sum/raw").get("aggregate").is_none());
    assert!(find("test.sum/report").get("aggregate").is_none());
    assert!(projections
        .iter()
        .all(|entry| entry["name"] != "test.sum/hidden"));
    assert!(projections
        .iter()
        .all(|entry| entry["name"] != "test.sum/pieces"));
}
