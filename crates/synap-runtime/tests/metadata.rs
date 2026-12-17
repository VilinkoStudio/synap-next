//! 自举验收：只靠草稿的元数据就能装插件、构造、调用、查回。
//!
//! `describe_at(draft)` 必须自足（签名、Trait、投影都在），
//! App 的 `catalog` / 单项详情必须是同一份根的薄封装，
//! 未发布的定义不对 main 可见，不存在的草稿明确报错而不是空目录。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use synap_core::TraitId;
use synap_runtime::{Engine, VersionedName, AUTHORING_GUIDE, STDLIB};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-metadata-{}-{}",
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
    Engine::open_with_workers(created.volume, &[STDLIB.as_bytes()], 7, 1).expect("open engine")
}

fn entries<'a>(value: &'a Value, key: &str) -> &'a Vec<Value> {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("{key} must be an array: {value}"))
}

fn find_schema<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
    entries(value, "schemas")
        .iter()
        .find(|schema| schema["id"] == id)
}

fn find_plugin<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
    entries(value, "plugins")
        .iter()
        .find(|plugin| plugin["id"] == id)
}

/// 详情、目录与 `describe` 必须说的是同一份根上的同一批事实。
fn assert_details_match_describe(engine: &Engine, root: &str) {
    let described = engine.describe_at(root).expect("describe");
    for schema in entries(&described, "schemas") {
        let id = schema["id"].as_str().expect("schema id");
        assert_eq!(
            &engine.schema_info_at(root, id).expect("schema detail"),
            schema,
            "schema {id} at {root}"
        );
    }
    for trait_ in entries(&described, "traits") {
        let id = trait_["id"].as_str().expect("trait id");
        assert_eq!(
            &engine.trait_info_at(root, id).expect("trait detail"),
            trait_,
            "trait {id} at {root}"
        );
    }
    for projection in entries(&described, "projections") {
        let name = projection["name"].as_str().expect("projection name");
        assert_eq!(
            &engine
                .projection_info_at(root, name)
                .expect("projection detail"),
            projection,
            "projection {name} at {root}"
        );
    }
    // 目录不是第二份词典：插件行（指纹 + 版本统计）与 describe 原文相同。
    let catalog = engine.catalog_at(root).expect("catalog");
    assert_eq!(
        entries(&catalog, "plugins"),
        entries(&described, "plugins"),
        "plugin rows at {root}"
    );
    assert_eq!(
        entries(&catalog, "schemas").len(),
        entries(&described, "schemas").len(),
        "every schema is listed at {root}"
    );
    assert_eq!(
        entries(&catalog, "projections"),
        entries(&described, "projections")
    );
    assert!(catalog.get("authoring_guide").is_none());
    assert!(catalog["schemas"]
        .as_array()
        .unwrap()
        .iter()
        .all(|schema| schema.get("fields").is_none()));
}

#[test]
fn draft_metadata_is_root_bound_and_enough_to_bootstrap() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine
        .stage_plugin(&draft, AUTHORING_GUIDE.as_bytes())
        .expect("stage the guide plugin");

    // 草稿里能看见暂存的定义与版本，main 看不见。
    let scoped = engine.describe_at(&root).unwrap();
    let schema = find_schema(&scoped, "me.course/grade@1").expect("draft-only schema");
    assert_eq!(schema["construct"]["args"]["score"], json!("float"));
    assert_eq!(schema["entities"], json!(0));
    let plugin = find_plugin(&scoped, "me.course").expect("draft-only plugin");
    assert!(plugin["version"].is_string());
    assert!(
        entries(plugin, "versions")
            .iter()
            .all(|version| version["current"] == json!(true)
                && version["deprecated"] == json!(false)),
        "{plugin}"
    );
    let main = engine.describe().unwrap();
    assert!(find_schema(&main, "me.course/grade@1").is_none());
    assert!(find_plugin(&main, "me.course").is_none());

    // App 目录与详情就是同一份根的同一份形状。
    assert_details_match_describe(&engine, &root);
    assert_details_match_describe(&engine, MAIN_ROOT);
    let projection = engine
        .projection_info_at(&root, "me.course/failing")
        .unwrap();
    assert_eq!(projection["from"], json!("me.course/Graded@1"));
    assert_eq!(projection["plugin"], json!("me.course"));

    // 只按发现的签名构造与调用，不写死参数表以外的东西。
    let args = synap_runtime::from_json(&json!({
        "title": "probe",
        "score": 42.0,
        "credits": 3.0,
    }))
    .unwrap();
    let name = VersionedName::parse("me.course/grade@1").unwrap();
    let id = engine.create_in_draft(&draft, &name, &args).unwrap();
    let trait_id = TraitId::parse("me.course/Graded", 1).unwrap();
    let call_args = synap_runtime::from_json(&json!({ "score": 90.0 })).unwrap();
    engine
        .write_in_draft(&draft, id, &trait_id, "rescore", &call_args)
        .unwrap();
    let got = engine.get_entity_at(&root, id).unwrap();
    assert_eq!(got["schema"], json!("me.course/grade@1"));
    assert_eq!(got["traits"]["me.course/Graded@1"]["score"], json!(90.0));

    // 暂存的投影真的按草稿定义建了树，也只对草稿可见。
    let query = json!({ "queries": { "failing": { "projection": "me.course/failing" } } });
    let rows = synap_runtime::read_group_at(&engine, &query, &root).unwrap();
    assert!(
        rows["results"]["failing"]["rows"]
            .as_array()
            .unwrap()
            .is_empty(),
        "rescore to 90 leaves the failing projection: {rows}"
    );
    assert!(synap_runtime::read_group_at(&engine, &query, MAIN_ROOT).is_err());
    assert!(engine.get_entity_at(MAIN_ROOT, id).is_err());
    // 草稿的实体数随写入更新，main 的目录还是空的。
    assert_eq!(
        find_schema(&engine.describe_at(&root).unwrap(), "me.course/grade@1").unwrap()["entities"],
        json!(1)
    );
    assert!(find_schema(&engine.catalog().unwrap(), "me.course/grade@1").is_none());
    assert_eq!(
        engine.changeset(&draft, 20).unwrap()["entities"]["created"],
        json!(1)
    );

    // 发布后 main 才可见；不存在的草稿是明确的错，不是空目录。
    engine.apply_draft(&draft, true).unwrap();
    assert!(find_schema(&engine.describe().unwrap(), "me.course/grade@1").is_some());
    let rows = synap_runtime::read_group_at(&engine, &query, MAIN_ROOT).unwrap();
    assert_eq!(
        rows["results"]["failing"]["rows"].as_array().unwrap().len(),
        0,
        "{rows}"
    );
    assert_details_match_describe(&engine, MAIN_ROOT);

    for missing in [root.as_str(), "draft/does-not-exist"] {
        assert!(engine.describe_at(missing).is_err());
        assert!(engine.catalog_at(missing).is_err());
        assert!(engine.schema_info_at(missing, "me.course/grade@1").is_err());
        assert!(engine.trait_info_at(missing, "me.course/Graded@1").is_err());
        assert!(engine
            .projection_info_at(missing, "me.course/failing")
            .is_err());
        assert!(engine.get_entity_at(missing, id).is_err());
        assert!(engine.version_facts_at(missing).is_err());
    }
}

const MEMO_V1: &str = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" {
  fields = { note = "text" },
}
schema "test.memo/plain" {
  fields = { note = "text" },
}
"#;

const MEMO_V2: &str = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note@2" {
  fields = { title = "text", body = "text?" },
  upgrade = function(r)
    if r.note == "skip" then return nil end
    return { title = r.note, body = "upgraded" }
  end,
}
schema "test.memo/plain" {
  fields = { note = "text" },
}
"#;

const LATER: &str = r#"
plugin "test.later" { api = 1 }
schema "test.later/note" {
  fields = { note = "text" },
}
"#;

#[test]
fn an_open_draft_keeps_its_own_definitions_while_main_advances() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open_with_workers(
        created.volume,
        &[STDLIB.as_bytes(), MEMO_V1.as_bytes()],
        7,
        1,
    )
    .expect("open v1");
    let note = VersionedName::parse("test.memo/note@1").unwrap();
    let good = engine
        .create(
            &note,
            &synap_runtime::from_json(&json!({ "note": "hello" })).unwrap(),
        )
        .unwrap();
    engine
        .create(
            &note,
            &synap_runtime::from_json(&json!({ "note": "skip" })).unwrap(),
        )
        .unwrap();
    let v1_fingerprint = find_plugin(&engine.catalog().unwrap(), "test.memo").unwrap()["version"]
        .as_str()
        .unwrap()
        .to_owned();

    // 草稿在 v1 上开出来，随后 main 自己升到 v2，并新装一个插件。
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine
        .plugin_via_draft(MEMO_V2.as_bytes(), true)
        .expect("main advances to v2");
    engine
        .plugin_via_draft(LATER.as_bytes(), true)
        .expect("main gains another plugin");
    engine
        .create(
            &VersionedName::parse("test.memo/note@2").unwrap(),
            &synap_runtime::from_json(&json!({ "title": "later", "body": "in main" })).unwrap(),
        )
        .unwrap();

    // main：@2 当前（新记录 + 迁过来的），@1 只剩迁不动的实体。
    let main = engine.catalog().unwrap();
    let plugin = find_plugin(&main, "test.memo").unwrap();
    assert_eq!(
        plugin["version"],
        json!(engine.plugin_version("test.memo").unwrap().to_string())
    );
    let facts = entries(plugin, "versions");
    let current = facts
        .iter()
        .find(|fact| fact["current"] == json!(true))
        .expect("current version");
    assert_eq!(current["entities"], json!(2), "{plugin}");
    let deprecated = facts
        .iter()
        .find(|fact| fact["deprecated"] == json!(true))
        .expect("deprecated version");
    assert_eq!(deprecated["entities"], json!(1), "{plugin}");
    assert!(find_plugin(&main, "test.later").is_some());
    assert!(find_schema(&main, "test.memo/note@2").is_some());
    assert!(find_schema(&main, "test.memo/note@1").is_none());

    // 草稿还是它打开时的 v1：没有 @2，没有新插件，数目停在 2，
    // 而且插件指纹仍是 v1 的哈希（不是缓存的 main、也不是未来的 main）。
    let scoped = engine.describe_at(&root).unwrap();
    let plugin = find_plugin(&scoped, "test.memo").expect("draft plugin");
    assert_eq!(plugin["version"], json!(v1_fingerprint));
    let facts = entries(plugin, "versions");
    assert_eq!(facts.len(), 1, "{plugin}");
    assert_eq!(facts[0]["current"], json!(true));
    assert_eq!(facts[0]["entities"], json!(2));
    assert!(find_plugin(&scoped, "test.later").is_none());
    assert!(find_schema(&scoped, "test.memo/note@2").is_none());
    let v1_schema = find_schema(&scoped, "test.memo/note@1").expect("v1 schema");
    assert_eq!(v1_schema["entities"], json!(2));
    assert!(engine.schema_info_at(&root, "test.memo/note@2").is_err());
    // 版本统计与 describe 用的是同一份根的事实。
    assert_eq!(
        engine.version_facts_at(&root).unwrap(),
        entries(plugin, "versions").clone()
    );
    assert_ne!(
        engine.version_facts_at(&root).unwrap(),
        engine.version_facts().unwrap()
    );
    // 草稿里的新实体数不会因为 main 上后来新建的记录而变。
    assert_eq!(
        find_schema(&scoped, "test.memo/note@1").unwrap()["entities"],
        json!(2)
    );
    assert_details_match_describe(&engine, &root);
    assert_details_match_describe(&engine, MAIN_ROOT);

    // 草稿自己的数据仍按旧定义读得出来（main 已经迁走了 good）。
    let got = engine.get_entity_at(&root, good).unwrap();
    assert_eq!(got["schema"], json!("test.memo/note@1"));
    assert_eq!(got["fields"]["note"], json!("hello"));

    // 没有 `construct` 的 Schema：详情里是 null，不是空参数表。
    for (scope, summary) in [(root.as_str(), &scoped), (MAIN_ROOT, &main)] {
        let detail = engine
            .schema_info_at(scope, "test.memo/plain@1")
            .unwrap_or_else(|error| panic!("plain schema at {scope}: {error}"));
        assert_eq!(detail["construct"], Value::Null, "{detail}");
        assert_eq!(
            find_schema(summary, "test.memo/plain@1").unwrap()["construct"],
            Value::Null
        );
    }
}

#[test]
fn a_draft_staged_plugin_reads_back_through_its_own_metadata() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine
        .stage_plugin(&draft, AUTHORING_GUIDE.as_bytes())
        .expect("stage");

    let schema = engine.schema_info_at(&root, "me.course/grade@1").unwrap();
    assert_eq!(schema["plugin"], json!("me.course"));
    assert_eq!(
        schema["components"]["title"]["component"],
        json!("std/Title@1")
    );
    assert_eq!(schema["entities"], json!(0));

    let trait_ = engine.trait_info_at(&root, "me.course/Graded@1").unwrap();
    assert_eq!(trait_["read"]["score"], json!("float"));
    assert_eq!(trait_["write"]["rescore"]["args"]["score"], json!("float"));
    // std 的 Trait 没有文档：省略/空都一样，但没有写方法时不伪造。
    let std_trait = engine.trait_info_at(&root, "std/Titled@1").unwrap();
    assert_eq!(std_trait["read"]["title"], json!("text"));

    let args = synap_runtime::from_json(&json!({
        "title": "staged",
        "score": 80.0,
        "credits": 4.0,
    }))
    .unwrap();
    let id = engine
        .create_in_draft(
            &draft,
            &VersionedName::parse("me.course/grade@1").unwrap(),
            &args,
        )
        .unwrap();
    let got = engine.get_entity_at(&root, id).unwrap();
    assert_eq!(got["traits"]["me.course/Graded@1"]["score"], json!(80.0));

    let query = json!({ "queries": { "failing": { "projection": "me.course/failing" } } });
    let rows = synap_runtime::read_group_at(&engine, &query, &root).unwrap();
    assert!(
        rows["results"]["failing"]["rows"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{rows}"
    );
    let trait_id = TraitId::parse("me.course/Graded", 1).unwrap();
    engine
        .write_in_draft(
            &draft,
            id,
            &trait_id,
            "rescore",
            &synap_runtime::from_json(&json!({ "score": 10.0 })).unwrap(),
        )
        .unwrap();
    let rows = synap_runtime::read_group_at(&engine, &query, &root).unwrap();
    assert_eq!(
        rows["results"]["failing"]["rows"].as_array().unwrap().len(),
        1,
        "{rows}"
    );
    assert_eq!(
        find_schema(&engine.describe_at(&root).unwrap(), "me.course/grade@1").unwrap()["entities"],
        json!(1)
    );
    assert!(find_schema(&engine.catalog().unwrap(), "me.course/grade@1").is_none());
    assert_details_match_describe(&engine, &root);
    assert_details_match_describe(&engine, MAIN_ROOT);
}

const REVIEW: &str = r#"
plugin "test.review" { api = 1 }
schema "test.review/card" {
  fields = { source = "ref?", question = "text" },
  args = { source = "ref?", question = "text" },
  entry = { label = "创建复习卡", subject = "source", prefill = "question", requires = "std/HasText@1" },
  construct = function(a) return { source = a.source, question = a.question } end,
}
impl "std/AttachedTo@1" {
  schema = "test.review/card@1",
  extract = function(r)
    if r.source then return { subject = r.source } end
  end,
  set_subject = function(r, a) r.source = a.subject; return r end,
  detach = function(r) r.source = nil; return r end,
}
projection "test.review/scores" {
  from = { "std/AttachedTo@1", "std/Attributes@1" },
  map = function(t)
    if t.AttachedTo then return { "card" }, { id = t.id } end
    local n = t.Attributes.attributes.score
    if type(n) == "number" and n >= 8 then return { "record" }, { id = t.id } end
  end,
  index = true,
}
"#;

#[test]
fn later_plugin_can_attach_to_an_existing_record_without_rewriting_it() {
    let file = TempFile::new();
    let mut e = open_engine(&file.path);
    let source = e
        .create(
            &VersionedName::parse("std/record@1").unwrap(),
            &synap_runtime::from_json(&json!({"body":"先记下来", "attributes":{"score":8.0}}))
                .unwrap(),
        )
        .unwrap();
    let before = e.get_entity(source).unwrap();
    let draft = e.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    e.stage_plugin(&draft, REVIEW.as_bytes()).unwrap();
    let card = "test.review/card@1";
    assert!(find_schema(&e.catalog().unwrap(), card).is_none());
    let catalog = e.catalog_at(&root).unwrap();
    let entry = &find_schema(&catalog, card).unwrap()["entry"];
    assert_eq!(
        entry,
        &json!({"label":"创建复习卡", "subject":"source", "prefill":"question", "requires":"std/HasText@1"})
    );
    assert_eq!(
        e.schema_info_at(&root, card).unwrap()["construct"]["entry"],
        *entry
    );
    assert_details_match_describe(&e, &root);
    e.apply_draft(&draft, false).unwrap();
    drop(e);
    let mut e =
        Engine::open_with_workers(Volume::open(&file.path, None).unwrap(), &[], 7, 1).unwrap();
    let info = e.schema_info(card).unwrap();
    assert_eq!(info["construct"]["entry"], *entry);
    let mut args = json!({});
    args[entry["subject"].as_str().unwrap()] = json!({"$ref":source.to_string()});
    args[entry["prefill"].as_str().unwrap()] = json!("什么时候复习？");
    let id = e
        .create(
            &VersionedName::parse(card).unwrap(),
            &synap_runtime::from_json(&args).unwrap(),
        )
        .unwrap();
    let body = json!({"queries":{
        "attached":{"projection":"std/attachments", "prefix":[{"$ref":source.to_string()}]},
        "scores":{"projection":"test.review/scores"}
    }});
    let out = synap_runtime::read_group(&e, &body).unwrap();
    let row = &out["results"]["attached"]["rows"][0]["value"];
    assert_eq!(row["id"]["$ref"], id.to_string());
    assert!(row.get("done").is_none() && row.get("title").is_none());
    let rows = out["results"]["scores"]["rows"].as_array().unwrap();
    assert_eq!(rows[0]["value"]["id"]["$ref"], id.to_string());
    assert_eq!(rows[1]["value"]["id"]["$ref"], source.to_string());
    e.write(
        id,
        &TraitId::parse("std/AttachedTo", 1).unwrap(),
        "detach",
        &synap_runtime::from_json(&json!({})).unwrap(),
    )
    .unwrap();
    let out = synap_runtime::read_group(&e, &body).unwrap();
    assert_eq!(out["results"]["attached"]["rows"], json!([]));
    assert_eq!(out["results"]["scores"]["rows"], json!([rows[1]]));
    assert!(e.issues().is_empty(), "{:?}", e.issues());
    assert_eq!(e.get_entity(source).unwrap(), before);
}

#[test]
fn invalid_entry_does_not_publish_a_constructor_in_the_draft() {
    let file = TempFile::new();
    let mut e = open_engine(&file.path);
    let draft = e.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    for (field, replacement) in [
        ("subject = \"source\"", "subject = \"question\""),
        ("prefill = \"question\"", "prefill = \"source\""),
        ("std/HasText@1", "std/Unknown@1"),
        ("创建复习卡", "   "),
        ("requires =", "unknown ="),
    ] {
        let bad = REVIEW.replace(field, replacement);
        assert!(
            e.stage_plugin(&draft, bad.as_bytes()).is_err(),
            "{replacement}"
        );
        assert!(find_schema(&e.catalog_at(&root).unwrap(), "test.review/card@1").is_none());
    }
}
#[test]
fn a_discarded_draft_reports_not_found_for_every_metadata_read() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine
        .stage_plugin(&draft, AUTHORING_GUIDE.as_bytes())
        .unwrap();
    assert!(engine.catalog_at(&root).is_ok());
    engine.discard_draft(&draft).unwrap();
    for missing in [root.as_str(), "draft/does-not-exist", "not-a-draft"] {
        assert!(engine.catalog_at(missing).is_err(), "{missing}");
        assert!(engine.schema_info_at(missing, "me.course/grade@1").is_err());
        assert!(engine.trait_info_at(missing, "me.course/Graded@1").is_err());
        assert!(engine
            .projection_info_at(missing, "me.course/failing")
            .is_err());
        assert!(engine.describe_at(missing).is_err());
        assert!(engine.version_facts_at(missing).is_err());
    }
    let _ = MAIN_ROOT;
}

const VIEW_PLUGIN: &str = r#"
plugin "test.coffee" { api = 1 }

trait "test.coffee/Brew@1" {
  read = { ratio = "float" },
  write = { set_ratio = { args = { ratio = "float" } } },
}

schema "test.coffee/brew" {
  fields = { ratio = "float" },
}

impl "test.coffee/Brew@1" {
  schema = "test.coffee/brew@1",
  extract = function(r) return { ratio = r.ratio } end,
  set_ratio = function(r, a) r.ratio = a.ratio; return r end,
}

view "test.coffee/brew_card@1" {
  match = { schema = "test.coffee/brew@1", traits = { "test.coffee/Brew@1" } },
  slot = "body",
  density = { "card", "page" },
  label = "萃取参数",
  render = ui.col({ gap = "sm" }, {
    ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
    ui.when(ui.eq(ui.density(), "page"),
      ui.button({
        label = "再冲一杯",
        kind = "ghost",
        on_tap = ui.call("test.coffee/Brew@1", "set_ratio", { ratio = ui.get("Brew.ratio") }),
      })
    ),
  }),
  doc = "卡片正文。",
}

view "test.coffee/brew_rating@1" {
  match = { traits = { "test.coffee/Brew@1" } },
  slot = "trail",
  density = { "row" },
  render = ui.stars({
    value = ui.get("Brew.ratio"),
    max = 5,
    on_change = ui.call("test.coffee/Brew@1", "set_ratio", { ratio = ui.arg("value") }),
  }),
}
"#;

/// 目录只带轻量索引（无 UI 树），详情按同一份键集补上 `render`；两者严格按根隔离。
#[test]
fn views_are_catalogued_lightly_and_fetched_per_root() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine
        .stage_plugin(&draft, VIEW_PLUGIN.as_bytes())
        .expect("stage views");

    let catalog = engine.catalog_at(&root).expect("draft catalog");
    let views = entries(&catalog, "views");
    assert_eq!(views.len(), 2, "{catalog}");
    let card = views
        .iter()
        .find(|view| view["id"] == "test.coffee/brew_card@1")
        .expect("brew_card listed");
    assert_eq!(card["plugin"], json!("test.coffee"));
    assert_eq!(card["revision"].as_str().map(str::len), Some(64));
    assert_eq!(card["slot"], json!("body"));
    assert_eq!(card["density"], json!(["card", "page"]));
    assert_eq!(card["label"], json!("萃取参数"));
    assert_eq!(card["doc"], json!("卡片正文。"));
    assert_eq!(
        card["match"],
        json!({
            "schema": "test.coffee/brew@1",
            "projection": null,
            "traits": ["test.coffee/Brew@1"],
        })
    );
    assert!(card.get("render").is_none(), "catalog stays light: {card}");
    assert_eq!(
        entries(&engine.describe_at(&root).unwrap(), "views"),
        views,
        "describe and catalog agree on the view index"
    );

    // 详情 = 索引的同一份键集 + 规范化 render AST。
    let detail = engine
        .view_info_at(&root, "test.coffee/brew_card@1")
        .expect("view detail");
    for key in [
        "id", "plugin", "revision", "slot", "density", "label", "match", "doc",
    ] {
        assert_eq!(detail[key], card[key], "detail field {key}");
    }
    assert_eq!(detail["render"]["$node"], json!("col"));
    assert_eq!(detail["render"]["gap"], json!("sm"));
    let children = detail["render"]["children"].as_array().expect("children");
    assert_eq!(children[0]["$node"], json!("metric"));
    assert_eq!(
        children[0]["value"],
        json!({ "$node": "get", "path": "Brew.ratio" })
    );
    assert_eq!(children[1]["$node"], json!("when"));
    assert!(entries(&engine.describe().unwrap(), "views").is_empty());

    // 草稿里装的新视图只在那份根上可读；main 是 404，不是空视图。
    let errors = [
        engine
            .view_info_at(MAIN_ROOT, "test.coffee/brew_card@1")
            .unwrap_err(),
        engine.view_info("test.coffee/brew_card@1").unwrap_err(),
    ];
    for error in errors {
        assert!(
            matches!(error, synap_runtime::EngineError::UnknownView(_)),
            "{error}"
        );
        assert!(error.to_string().contains("test.coffee/brew_card@1"));
    }
    assert!(engine
        .view_info_at(&root, "test.coffee/not_there@1")
        .is_err());

    // 应用后 main 可见；撤下后 main 立刻 404，其他视图不受影响。
    engine.apply_draft(&draft, true).unwrap();
    assert_eq!(
        entries(&engine.catalog().unwrap(), "views").len(),
        2,
        "apply moves views to main"
    );
    let id = VersionedName::parse("test.coffee/brew_card@1").unwrap();
    engine.remove_view(&id).unwrap();
    assert!(engine.view_info("test.coffee/brew_card@1").is_err());
    assert!(engine.view_info("test.coffee/brew_rating@1").is_ok());
}
