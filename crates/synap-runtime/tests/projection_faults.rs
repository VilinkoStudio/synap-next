//! 投影算子出错时索引里不能留下旧行。
//!
//! 一条实体已经在索引里有行，更新后的 `map`/`flat_map` 报错——这时旧行必须撤销，
//! 实体只算“投影里缺席”，其他实体照常；恢复后不再有残影。
//! 同时区分“正常空结果”（过滤掉全部实体）与“算不出来”：前者不报 Issue。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use synap_core::{EntityId, TraitId};
use synap_runtime::{from_json, read_group_at, Engine, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const FAULTS: &str = r#"
plugin "test.fault" { api = 1 }

schema "test.fault/doc" {
  compose = {
    title = "std/Title@1",
    tags  = "std/Tags@1",
  },
}

-- 一条实体一行：标题为 `boom` 时算子报错。
projection "test.fault/by_title" {
  from = "std/Titled@1",
  map = function(t)
    local title = t.Titled.title
    if title == "boom" then error("cannot index `boom`") end
    return { title }, { id = t.id, title = title }
  end,
  index = true,
}

-- 一条实体多行：任一标签为 `boom` 时算子报错。
projection "test.fault/by_tag" {
  from = "std/Tagged@1",
  flat_map = function(t)
    local tags = t.Tagged.tags
    for _, tag in ipairs(tags) do
      if tag == "boom" then error("cannot index `boom`") end
    end
    local rows = {}
    for _, tag in ipairs(tags) do
      rows[#rows + 1] = { key = { tag }, value = { id = t.id, tag = tag } }
    end
    return rows
  end,
  index = true,
}

-- 正常空结果：全部实体都被过滤掉，不是错误。
projection "test.fault/none" {
  from = "std/Titled@1",
  filter = function(t) return false end,
  map = function(t) return { t.Titled.title }, { id = t.id } end,
  index = true,
}
"#;

struct Library(PathBuf);

impl Library {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!("synap-fault-{tag}-{}.redb", EntityId::new())))
    }

    fn open(&self) -> Engine {
        open_at(&self.0)
    }

    fn reopen(&self) -> Engine {
        Engine::open_with_workers(
            Volume::open(&self.0, None).expect("reopen volume"),
            &[STDLIB.as_bytes(), FAULTS.as_bytes()],
            1,
            1,
        )
        .expect("reopen engine")
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("redb.lock"));
    }
}

fn open_at(path: &Path) -> Engine {
    let _ = std::fs::remove_file(path);
    Engine::open_with_workers(
        Volume::create(path, MasterCustody::Embedded)
            .expect("create volume")
            .volume,
        &[STDLIB.as_bytes(), FAULTS.as_bytes()],
        1,
        1,
    )
    .expect("open engine")
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn titled() -> TraitId {
    TraitId::parse("std/Titled", 1).expect("trait id")
}

fn tagged() -> TraitId {
    TraitId::parse("std/Tagged", 1).expect("trait id")
}

fn doc(e: &mut Engine, title: &str, tags: &[&str]) -> EntityId {
    e.create(
        &name("test.fault/doc@1"),
        &from_json(&json!({ "title": title, "tags": tags })).expect("args"),
    )
    .expect("create doc")
}

fn query(e: &Engine, root: &str, projection: &str, extra: Value) -> Value {
    let mut spec = json!({ "projection": projection });
    if let Some(fields) = extra.as_object() {
        for (key, value) in fields {
            spec[key] = value.clone();
        }
    }
    let body = json!({ "queries": { "q": spec } });
    read_group_at(e, &body, root).expect("read_group")["results"]["q"].clone()
}

fn rows(e: &Engine, root: &str, projection: &str, extra: Value) -> Vec<Value> {
    query(e, root, projection, extra)["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn titles(e: &Engine, projection: &str) -> Vec<String> {
    rows(e, MAIN_ROOT, projection, json!({}))
        .into_iter()
        .map(|row| {
            row["value"]["title"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn tags(e: &Engine, projection: &str) -> Vec<String> {
    rows(e, MAIN_ROOT, projection, json!({}))
        .into_iter()
        .map(|row| row["value"]["tag"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn fault_issues(e: &Engine, projection: &str) -> Vec<String> {
    e.issues()
        .into_iter()
        .filter(|issue| issue.message.contains(projection))
        .map(|issue| issue.message)
        .collect()
}

#[test]
fn a_map_error_drops_the_old_row_and_reports_an_issue() {
    let library = Library::new("map-error");
    let mut e = library.open();
    let a = doc(&mut e, "alpha", &["a"]);
    let b = doc(&mut e, "keep", &["b"]);
    assert_eq!(titles(&e, "test.fault/by_title"), vec!["alpha", "keep"]);

    // 翻页游标在故障前取：撤销旧行之后它仍然可用，只是跳过已不存在的键。
    let page = query(
        &e,
        MAIN_ROOT,
        "test.fault/by_title",
        json!({ "window": { "kind": "page", "limit": 1 } }),
    );
    assert_eq!(page["rows"].as_array().unwrap().len(), 1);
    let cursor = page["next"].as_str().expect("next cursor").to_owned();

    e.write(
        a,
        &titled(),
        "set_title",
        &from_json(&json!({ "title": "boom" })).expect("args"),
    )
    .expect("update title");

    assert_eq!(
        titles(&e, "test.fault/by_title"),
        vec!["keep"],
        "the failing entity's old row must be gone"
    );
    let issues = fault_issues(&e, "test.fault/by_title");
    assert_eq!(issues.len(), 1, "{issues:?}");
    let dropped = e.issues().into_iter().any(|issue| {
        issue.subject == format!("entity {a}") && issue.message.contains("dropped 1 index rows")
    });
    assert!(dropped, "{:?}", e.issues());

    // 旧游标仍然只做键比较：跳过的键不在了也不报错。
    let rest = rows(
        &e,
        MAIN_ROOT,
        "test.fault/by_title",
        json!({ "window": { "kind": "page", "limit": 10, "after": cursor } }),
    );
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0]["value"]["title"], json!("keep"));

    // 修好之后行回来，且没有过期行。
    e.write(
        a,
        &titled(),
        "set_title",
        &from_json(&json!({ "title": "alpha2" })).expect("args"),
    )
    .expect("fix title");
    assert_eq!(titles(&e, "test.fault/by_title"), vec!["alpha2", "keep"]);

    // 另有一个实体照常：分组读取也只看到当前的两行。
    assert_eq!(
        rows(
            &e,
            MAIN_ROOT,
            "test.fault/by_title",
            json!({ "text_prefix": "boo" })
        )
        .len(),
        0
    );
    assert_eq!(
        rows(
            &e,
            MAIN_ROOT,
            "test.fault/by_title",
            json!({ "text_prefix": "kee" })
        )
        .len(),
        1
    );
    assert_eq!(b, b);

    // 重开后索引和库一致。
    drop(e);
    let e = library.reopen();
    assert_eq!(titles(&e, "test.fault/by_title"), vec!["alpha2", "keep"]);
    assert_eq!(
        rows(
            &e,
            MAIN_ROOT,
            "test.fault/by_title",
            json!({ "text_prefix": "boo" })
        )
        .len(),
        0,
        "no residue after reopening"
    );
}

#[test]
fn a_flat_map_error_drops_every_row_of_the_entity() {
    let library = Library::new("flat-error");
    let mut e = library.open();
    let a = doc(&mut e, "one", &["x", "y", "z"]);
    let b = doc(&mut e, "two", &["keep"]);
    assert_eq!(tags(&e, "test.fault/by_tag"), vec!["keep", "x", "y", "z"]);

    e.write(
        a,
        &tagged(),
        "set_tags",
        &from_json(&json!({ "tags": ["boom", "y"] })).expect("args"),
    )
    .expect("retag");
    assert_eq!(
        tags(&e, "test.fault/by_tag"),
        vec!["keep"],
        "every row of the failing entity must be gone, including `y`"
    );
    assert_eq!(fault_issues(&e, "test.fault/by_tag").len(), 1);

    // 旧值本身也算不出来：按实体撤销现有行，再把新行放回去。
    e.write(
        a,
        &tagged(),
        "set_tags",
        &from_json(&json!({ "tags": ["y", "w"] })).expect("args"),
    )
    .expect("fix tags");
    assert_eq!(tags(&e, "test.fault/by_tag"), vec!["keep", "w", "y"]);

    // 删除实体：行跟着走。
    e.delete(a).expect("delete");
    assert_eq!(tags(&e, "test.fault/by_tag"), vec!["keep"]);
    assert_eq!(b, b);
}

#[test]
fn a_normal_empty_projection_is_not_a_fault() {
    let library = Library::new("empty");
    let mut e = library.open();
    doc(&mut e, "alpha", &[]);
    assert!(rows(&e, MAIN_ROOT, "test.fault/none", json!({})).is_empty());
    assert!(
        fault_issues(&e, "test.fault/none").is_empty(),
        "a filter that drops everything is a normal empty result"
    );
    doc(&mut e, "beta", &[]);
    assert!(rows(&e, MAIN_ROOT, "test.fault/none", json!({})).is_empty());
    assert!(fault_issues(&e, "test.fault/none").is_empty());
}

#[test]
fn drafts_repair_their_rows_the_same_way_as_main() {
    let library = Library::new("draft");
    let mut e = library.open();
    doc(&mut e, "alpha", &["x"]);
    let draft = e.open_draft().expect("open draft");
    let root = Volume::draft_root_name(&draft);
    let staged = e
        .create_in_draft(
            &draft,
            &name("test.fault/doc@1"),
            &from_json(&json!({ "title": "beta", "tags": ["y"] })).expect("args"),
        )
        .expect("create in draft");
    let draft_titles = |e: &Engine| -> Vec<String> {
        rows(e, &root, "test.fault/by_title", json!({}))
            .into_iter()
            .map(|row| {
                row["value"]["title"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    };
    let draft_tags = |e: &Engine| -> Vec<String> {
        rows(e, &root, "test.fault/by_tag", json!({}))
            .into_iter()
            .map(|row| row["value"]["tag"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert_eq!(draft_titles(&e), vec!["alpha", "beta"]);

    e.write_in_draft(
        &draft,
        staged,
        &titled(),
        "set_title",
        &from_json(&json!({ "title": "boom" })).expect("args"),
    )
    .expect("break the draft map");
    e.write_in_draft(
        &draft,
        staged,
        &tagged(),
        "set_tags",
        &from_json(&json!({ "tags": ["boom"] })).expect("args"),
    )
    .expect("break the draft flat_map");
    assert_eq!(
        draft_titles(&e),
        vec!["alpha"],
        "draft must not keep `beta`"
    );
    assert_eq!(
        draft_tags(&e),
        vec!["x"],
        "only the row inherited from main survives"
    );
    // 主库一点没动。
    assert_eq!(titles(&e, "test.fault/by_title"), vec!["alpha"]);
    assert_eq!(tags(&e, "test.fault/by_tag"), vec!["x"]);

    // 在草稿里修好：行按新值回来，没有残影。
    e.write_in_draft(
        &draft,
        staged,
        &titled(),
        "set_title",
        &from_json(&json!({ "title": "gamma" })).expect("args"),
    )
    .expect("fix the draft map");
    e.write_in_draft(
        &draft,
        staged,
        &tagged(),
        "set_tags",
        &from_json(&json!({ "tags": ["z"] })).expect("args"),
    )
    .expect("fix the draft flat_map");
    assert_eq!(draft_titles(&e), vec!["alpha", "gamma"]);
    assert_eq!(draft_tags(&e), vec!["x", "z"]);

    // 应用到主库后主库也正确。
    e.apply_draft(&draft, true).expect("apply draft");
    assert_eq!(titles(&e, "test.fault/by_title"), vec!["alpha", "gamma"]);
    assert_eq!(tags(&e, "test.fault/by_tag"), vec!["x", "z"]);
}
