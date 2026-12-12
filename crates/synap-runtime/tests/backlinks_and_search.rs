use serde_json::{json, Value};
use std::path::PathBuf;
use synap_core::{CanonicalValue, EntityId, KeyComponent, KeyScalar, TraitId};
use synap_runtime::{
    from_json, sys_backlinks_namespace, to_json, Engine, VersionedName, SEARCH_PLUGIN, STDLIB,
    SYS_BACKLINKS,
};
use synap_store::{KeyWindow, MasterCustody, ScanDir, Volume, MAIN_ROOT};

struct Vault(PathBuf);
impl Vault {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-search-{}.redb", EntityId::new())))
    }
    fn create(&self, extra: &[&[u8]]) -> Engine {
        let mut plugins = vec![STDLIB.as_bytes()];
        plugins.extend_from_slice(extra);
        Engine::open_with_workers(
            Volume::create(&self.0, MasterCustody::Embedded)
                .unwrap()
                .volume,
            &plugins,
            1,
            1,
        )
        .unwrap()
    }
}
impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn context() -> VersionedName {
    VersionedName::parse("std/context@1").unwrap()
}

/// 旧的宿主内置全文索引投影名。搜索已经搬成插件，目录里不该再有这一条。
const REMOVED_FTS: &str = "sys/fts";

/// 普通笔记：标题 + 正文 + 标签，全部走标准库组件，不写 `std/Searchable`。
const NOTES: &str = r#"
plugin "test.notes" { api = 1 }
schema "test.notes/note" {
  compose = {
    title = "std/Title@1",
    body  = "std/Text@1",
    tags  = "std/Tags@1",
  },
}
"#;

/// 显式 `std/Searchable@1`：`corpus` 里是豆子名，标题故意留着不被召回。
/// 另一个 Schema 返回空 `corpus`，表示作者声明“不参与搜索”。
const BEANS: &str = r#"
plugin "test.coffee" { api = 1 }

schema "test.coffee/bean" {
  compose = { title = "std/Title@1" },
  fields = { bean = "text" },
  args = { title = "text?", bean = "text" },
  construct = function(args) return { title = args.title, bean = args.bean } end,
}

schema "test.coffee/private" {
  fields = { title = "text" },
  args = { title = "text" },
  construct = function(args) return { title = args.title } end,
}

impl "std/Searchable@1" {
  schema = "test.coffee/bean@1",
  extract = function(r) return { corpus = r.bean } end,
}

impl "std/Searchable@1" {
  schema = "test.coffee/private@1",
  extract = function(r) return {} end,
}
"#;
fn create(e: &mut Engine, title: &str, body: &str) -> EntityId {
    e.create(
        &context(),
        &from_json(&json!({"title":title,"body":body})).unwrap(),
    )
    .unwrap()
}
fn tombstone(e: &Engine, entity: EntityId) {
    let view = e.volume().view(MAIN_ROOT).unwrap();
    let parent = view.heads(&entity).unwrap()[0];
    let mut block = view.block(&parent).unwrap().unwrap();
    block.header.parents = vec![parent];
    block.header.hlc.physical_ms += 1;
    block.header.is_tombstone = true;
    block.payload.clear();
    e.volume()
        .commit(
            MAIN_ROOT,
            None,
            synap_store::CommitBatch::of_blocks(vec![block]),
        )
        .unwrap();
}

fn links(e: &Engine, root: &str, target: EntityId) -> Vec<Value> {
    e.volume()
        .view(root)
        .unwrap()
        .projection_range(
            &sys_backlinks_namespace(),
            &KeyWindow::Prefix(vec![KeyComponent::asc(KeyScalar::Text(target.to_string()))]),
            ScanDir::Forward,
            None,
            20,
        )
        .unwrap()
        .rows
        .into_iter()
        .map(|row| to_json(&CanonicalValue::decode(&row.value).unwrap()))
        .collect()
}
#[test]
fn backlinks_follow_members_and_survive_reopen() {
    let vault = Vault::new();
    let mut e = vault.create(&[]);
    let a = create(&mut e, "A", "");
    let b = create(&mut e, "B", "");
    let args = from_json(
        &json!({"title":"旅行","members":[{"$ref":a.to_string()},{"$ref":b.to_string()}]}),
    )
    .unwrap();
    let id = e.create(&context(), &args).unwrap();
    let projections = e.catalog().unwrap()["projections"]
        .as_array()
        .unwrap()
        .clone();
    assert!(projections.iter().any(|p| p["name"] == SYS_BACKLINKS));
    assert!(
        !projections.iter().any(|p| p["name"] == REMOVED_FTS),
        "full-text search is a plugin now, not a built-in projection: {projections:?}"
    );
    let root = e.volume().root(MAIN_ROOT).unwrap();
    drop(e);
    let mut e =
        Engine::open_with_workers(Volume::open(&vault.0, None).unwrap(), &[], 1, 1).unwrap();
    assert_eq!(e.volume().root(MAIN_ROOT).unwrap(), root);
    for target in [a, b] {
        let rows = links(&e, MAIN_ROOT, target);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["target"]["$ref"], target.to_string());
        assert_eq!(rows[0]["id"]["$ref"], id.to_string());
        assert_eq!(rows[0]["field"], "members");
        assert_eq!(rows[0]["title"], "旅行");
    }
    e.write(
        id,
        &TraitId::parse("std/Context", 1).unwrap(),
        "remove_member",
        &from_json(&json!({"member":{"$ref":a.to_string()}})).unwrap(),
    )
    .unwrap();
    assert!(links(&e, MAIN_ROOT, a).is_empty());
    assert_eq!(links(&e, MAIN_ROOT, b).len(), 1);
    tombstone(&e, id);
    assert!(links(&e, MAIN_ROOT, b).is_empty());
}

#[test]
fn both_indices_follow_draft_discard_and_apply() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    let target = create(&mut e, "target", "");
    for apply in [false, true] {
        let draft = e.open_draft().unwrap();
        let root = Volume::draft_root_name(&draft);
        let args = from_json(&json!({"title":"日本旅行","members":[{"$ref":target.to_string()}]}))
            .unwrap();
        let id = e.create_in_draft(&draft, &context(), &args).unwrap();
        assert!(links(&e, MAIN_ROOT, target).is_empty());
        assert_eq!(links(&e, &root, target)[0]["id"]["$ref"], id.to_string());
        assert!(e.search("日本旅行", 20).unwrap().is_empty());
        assert_eq!(
            e.search_at(&root, "日本旅行", 20).unwrap()[0]["id"],
            id.to_string()
        );
        if apply {
            e.apply_draft(&draft, false).unwrap();
        } else {
            e.discard_draft(&draft).unwrap();
        }
        assert_eq!(links(&e, MAIN_ROOT, target).len(), usize::from(apply));
        assert_eq!(e.search("日本旅行", 20).unwrap().len(), usize::from(apply));
    }
}

#[test]
fn search_intersects_terms_ranks_titles_and_retracts_old_tokens() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    let first = create(&mut e, "Coffee 京都 咖啡", "耶加雪菲");
    let second = create(&mut e, "京都", "COFFEEPOT 耶加雪菲");
    assert_eq!(
        e.search("coF", 20)
            .unwrap()
            .iter()
            .map(|r| r["id"].clone())
            .collect::<Vec<_>>(),
        [json!(first.to_string()), json!(second.to_string())]
    );
    assert_eq!(e.search("京都 咖啡", 20).unwrap().len(), 1);
    assert_eq!(e.search("都", 20).unwrap().len(), 2);
    assert_eq!(e.search("耶加雪菲", 20).unwrap().len(), 2);
    assert_eq!(e.search("cof", 0).unwrap().len(), 1);
    e.write(
        second,
        &TraitId::parse("std/HasText", 1).unwrap(),
        "set_body",
        &from_json(&json!({"body":"替换后"})).unwrap(),
    )
    .unwrap();
    assert_eq!(e.search("cof", 20).unwrap().len(), 1);
    assert_eq!(e.search("替换", 20).unwrap()[0]["id"], second.to_string());
    tombstone(&e, first);
    assert!(e.search("耶加雪菲", 20).unwrap().is_empty());
}

#[test]
fn search_skips_internal_entities() {
    let vault = Vault::new();
    let plugins = ["synap.terminal", "synap.settings", "synap.workspace"].map(|ns| {
        format!(
            r#"plugin "{ns}" {{ api = 1 }}
schema "{ns}/page" {{ fields = {{ title = "text" }} }}"#
        )
    });
    let mut sources: Vec<&[u8]> = plugins.iter().map(String::as_bytes).collect();
    sources.push(SEARCH_PLUGIN.as_bytes());
    let mut e = vault.create(&sources);
    for ns in ["synap.terminal", "synap.settings", "synap.workspace"] {
        e.create(
            &VersionedName::parse(&format!("{ns}/page@1")).unwrap(),
            &from_json(&json!({"title":"private"})).unwrap(),
        )
        .unwrap();
    }
    assert!(e.search("pri", 20).unwrap().is_empty());
}

#[test]
fn prefix_intersection_scans_all_posting_pages_before_applying_limit() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    let words = (0..200)
        .map(|i| format!("coffee{i:03}"))
        .collect::<Vec<_>>()
        .join(" ");
    create(&mut e, "one", &words);
    create(&mut e, "two", &words);
    let last = create(&mut e, "Coffeezzz 京都", "");
    assert_eq!(e.search("cof 京都", 1).unwrap()[0]["id"], last.to_string());
}

#[test]
fn token_budget_prioritizes_title_and_skips_uuid_strings() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    let words = (0..300)
        .map(|i| format!("token{i:03}"))
        .collect::<Vec<_>>()
        .join(" ");
    create(
        &mut e,
        "e8becc98-a50c-4f37-9384-e0d133d1ec65 titleterm",
        &words,
    );
    assert_eq!(e.search("titleterm token254", 20).unwrap().len(), 1);
    for absent in ["token255", "e8becc98", "!!!"] {
        assert!(e.search(absent, 20).unwrap().is_empty());
    }
}

#[test]
fn search_without_the_plugin_is_empty_not_an_error() {
    let vault = Vault::new();
    let mut e = vault.create(&[]);
    create(&mut e, "coffee 京都", "耶加雪菲");
    assert_eq!(e.search("cof", 20).unwrap(), Vec::<Value>::new());
    assert!(e.search("耶加", 20).unwrap().is_empty());
    assert!(e.projection_namespace("synap.search/terms").is_none());
    let projections = e.catalog().unwrap()["projections"].as_array().unwrap().clone();
    assert!(
        projections
            .iter()
            .all(|row| row["name"] != "synap.search/terms"),
        "{projections:?}"
    );
}

#[test]
fn tagged_notes_are_searchable_without_the_searchable_trait() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes(), NOTES.as_bytes()]);
    let note = VersionedName::parse("test.notes/note@1").unwrap();
    let make = |e: &mut Engine, title: &str, body: &str, tags: &[&str]| {
        e.create(
            &note,
            &from_json(&json!({ "title": title, "body": body, "tags": tags })).unwrap(),
        )
        .unwrap()
    };
    let titled = make(&mut e, "coffee", "", &[]);
    let body_only = make(&mut e, "note", "coffee", &[]);
    let tagged = make(&mut e, "京都咖啡", "", &["work", "travel"]);

    let ids = |value: Vec<Value>| {
        value
            .into_iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>()
    };
    // 英文前缀召回标题与正文，标题命中排在前面。
    assert_eq!(
        ids(e.search("cof", 20).unwrap()),
        [json!(titled.to_string()), json!(body_only.to_string())]
    );
    // 标签也进倒排，即使没写 Searchable。
    assert_eq!(ids(e.search("wor", 20).unwrap()), [json!(tagged.to_string())]);
    // CJK 词组、多词交集。
    assert_eq!(e.search("京都咖啡", 20).unwrap().len(), 1);
    assert_eq!(e.search("京都 咖啡", 20).unwrap().len(), 1);
    assert_eq!(e.search("京都 缺席", 20).unwrap().len(), 0);

    // 改标签：旧词立刻退出，新词进来。
    e.write(
        tagged,
        &TraitId::parse("std/Tagged", 1).unwrap(),
        "set_tags",
        &from_json(&json!({ "tags": ["decaf"] })).unwrap(),
    )
    .unwrap();
    assert!(e.search("work", 20).unwrap().is_empty());
    assert_eq!(ids(e.search("deca", 20).unwrap()), [json!(tagged.to_string())]);

    // 标题命中消失后只剩正文里那条。
    tombstone(&e, titled);
    assert_eq!(ids(e.search("cof", 20).unwrap()), [json!(body_only.to_string())]);

    // 草稿里的文本只对草稿根可见。
    let draft = e.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    let draft_note = e
        .create_in_draft(
            &draft,
            &note,
            &from_json(&json!({ "title": "draft", "body": "隔离", "tags": ["drafttag"] })).unwrap(),
        )
        .unwrap();
    assert!(e.search("draftt", 20).unwrap().is_empty());
    assert_eq!(
        e.search_at(&root, "draftt", 20).unwrap()[0]["id"],
        draft_note.to_string()
    );
    e.discard_draft(&draft).unwrap();
    assert!(e.search("draftt", 20).unwrap().is_empty());
}

#[test]
fn an_explicit_searchable_trait_wins_over_the_titled_fallback() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes(), BEANS.as_bytes()]);
    let bean = e
        .create(
            &VersionedName::parse("test.coffee/bean@1").unwrap(),
            &from_json(&json!({ "title": "Titledword", "bean": "geisha" })).unwrap(),
        )
        .unwrap();
    e.create(
        &VersionedName::parse("test.coffee/private@1").unwrap(),
        &from_json(&json!({ "title": "Secrettitle" })).unwrap(),
    )
    .unwrap();

    // Searchable 只暴露 corpus，标题不再参与召回。
    assert!(e.search("titl", 20).unwrap().is_empty());
    // corpus 里的词可检索。
    assert_eq!(
        e.search("geis", 20).unwrap()[0]["id"],
        bean.to_string()
    );
    // 空 corpus 是作者声明“不参与搜索”，Titled 的标题也不能把它拉回来。
    assert!(e.search("secr", 20).unwrap().is_empty());
}
