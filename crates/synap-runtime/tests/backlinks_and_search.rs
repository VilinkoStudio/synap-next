use serde_json::{json, Value};
use std::path::PathBuf;
use synap_core::{CanonicalValue, EntityId, KeyComponent, KeyScalar, TraitId};
use synap_runtime::{
    from_json, sys_backlinks_namespace, to_json, Engine, VersionedName, SEARCH_PLUGIN,
    SEARCH_PROJECTION, STDLIB, SYS_BACKLINKS,
};
use synap_store::{KeyWindow, MasterCustody, ScanDir, Volume, MAIN_HISTORY, MAIN_ROOT};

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

/// 系统对象的 `Searchable` 里三个字段全空就是“不参与搜索”。
const SYSTEM_OBJECT: &str = r#"
plugin "synap.terminal" { api = 1 }
schema "synap.terminal/entry" {
  compose = { title = "std/Title@1" },
}
impl "std/Searchable@1" {
  schema = "synap.terminal/entry@1",
  extract = function(r) return {} end,
}
"#;

/// 同一个语料里的业务对象：没有写 `Searchable`，按 `Titled` 回落参与搜索。
/// 第二个 Schema 故意借用 `synap.settings/`：命名空间前缀既不保护也不隐藏。
const BUSINESS_OBJECTS: &str = r#"
plugin "test.pages" { api = 1 }
schema "test.pages/page" {
  compose = { title = "std/Title@1" },
}
schema "synap.settings/borrowed" {
  compose = { title = "std/Title@1" },
}
"#;

#[test]
fn search_visibility_follows_declarations_not_namespace_prefixes() {
    let vault = Vault::new();
    let sources = [
        SYSTEM_OBJECT.as_bytes(),
        BUSINESS_OBJECTS.as_bytes(),
        SEARCH_PLUGIN.as_bytes(),
    ];
    let mut e = vault.create(&sources);
    let make = |e: &mut Engine, schema: &str, title: &str| {
        e.create(
            &VersionedName::parse(schema).unwrap(),
            &from_json(&json!({ "title": title })).unwrap(),
        )
        .unwrap()
    };
    let hidden = make(&mut e, "synap.terminal/entry@1", "coffee private");
    let page = make(&mut e, "test.pages/page@1", "coffee page");
    let borrowed = make(&mut e, "synap.settings/borrowed@1", "coffee borrowed");

    // 空 `Searchable` 是作者声明：这条 Schema 的实体不进搜索语料。
    assert!(e.search("private", 20).unwrap().is_empty());
    // 改名到系统命名空间也不会被藏起来，业务对象照常可检索。
    let mut expected = [page, borrowed];
    expected.sort();
    assert_eq!(
        e.search("coff", 20)
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>(),
        expected
            .iter()
            .map(|id| json!(id.to_string()))
            .collect::<Vec<_>>()
    );
    assert!(
        !e.search("coff", 20)
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(hidden.to_string())),
        "the declared opt-out must keep the system object out of every term"
    );
}

#[test]
fn search_order_is_deterministic_across_reopen_and_rebuild() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    // 先写标题命中的一批，再写正文命中的一批：按写入时间排会得到相反的组序，
    // 组内也不是 id 序（每批 8 条，巧合概率 1/8!）。
    let title: Vec<EntityId> = (0..8).map(|_| create(&mut e, "coffee", "正文")).collect();
    let body: Vec<EntityId> = (0..8).map(|_| create(&mut e, "正文", "coffee")).collect();
    let order = |e: &Engine| -> Vec<String> {
        e.search("cof", 20)
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let mut sorted_body = body.clone();
    sorted_body.sort();
    let mut sorted_title = title.clone();
    sorted_title.sort();
    let expected: Vec<String> = sorted_title
        .iter()
        .chain(sorted_body.iter())
        .map(ToString::to_string)
        .collect();
    assert_eq!(order(&e), expected, "title hits first, then entity id");
    // 投影里没有写入时刻，结果就不该带一个恒为 0 的 `at_ms`。
    assert!(
        e.search("cof", 20)
            .unwrap()
            .iter()
            .all(|row| row.get("at_ms").is_none()),
        "the cover carries no timestamp"
    );

    // 重开：同一份覆盖值，同一份顺序。
    drop(e);
    let e = Engine::open_with_workers(
        Volume::open(&vault.0, None).unwrap(),
        &[SEARCH_PLUGIN.as_bytes()],
        1,
        1,
    )
    .unwrap();
    assert_eq!(order(&e), expected);

    // 整棵重建：行从块重新算出来，顺序还是同一份。
    e.rebuild_projections(MAIN_ROOT).unwrap();
    assert_eq!(order(&e), expected);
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
fn segments_keep_late_terms_and_skip_uuid_strings() {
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
    let hits = e.search("titleterm token254 token299", 20).unwrap();
    assert_eq!(hits.len(), 1);
    let tail = &e.search("token299", 20).unwrap()[0];
    assert!(tail["excerpt"].as_str().unwrap().contains("token299"));
    assert!(tail["start"].as_u64().unwrap() > 0);
    assert_eq!(tail["field"], "corpus");
    for absent in ["e8becc98", "!!!"] {
        assert!(e.search(absent, 20).unwrap().is_empty());
    }
}

#[test]
fn lexical_statistics_retract_and_only_the_searchable_corpus_is_exposed() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    let once = create(&mut e, "", "orchid table garden");
    let twice = create(&mut e, "", "orchid orchid garden");
    let rows =
        |e: &Engine, name, key: Option<&[KeyScalar]>| e.rows_at(MAIN_ROOT, name, key, 20).unwrap();
    let df = [KeyScalar::Text("orchid".into())];
    assert_eq!(
        rows(&e, "synap.search/statistics", None),
        [json!({"count":2,"sum":6})]
    );
    assert_eq!(
        rows(&e, "synap.search/df", Some(&df)),
        [json!({"count":2,"sum":2})]
    );
    assert_eq!(e.search("orchid", 1).unwrap()[0]["id"], twice.to_string());
    let old = e.search_snapshot(MAIN_ROOT).unwrap();
    e.write(
        twice,
        &TraitId::parse("std/HasText", 1).unwrap(),
        "set_body",
        &from_json(&json!({"body":"lilac"})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        rows(&e, "synap.search/statistics", None),
        [json!({"count":2,"sum":4})]
    );
    tombstone(&e, once);
    assert!(rows(&e, "synap.search/df", Some(&df)).is_empty());
    assert_eq!(
        rows(&e, "synap.search/statistics", None),
        [json!({"count":1,"sum":1})]
    );
    e.rebuild_projections(MAIN_ROOT).unwrap();
    assert!(e.search("orchid", 5).unwrap().is_empty());
    assert_eq!(
        old.candidates("orchid", &Default::default(), 2).unwrap()[0]
            .0
            .id
            .entity,
        twice
    );
}

#[test]
fn a_failed_segment_budget_retracts_the_whole_old_document_and_recovers() {
    let vault = Vault::new();
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes()]);
    let id = create(&mut e, "tulip", "orchid");
    let text = TraitId::parse("std/HasText", 1).unwrap();
    let oversized = format!("lavender {}", "x".repeat(4097));
    e.write(
        id,
        &text,
        "set_body",
        &from_json(&json!({"body": oversized})).unwrap(),
    )
    .unwrap();
    assert!(e
        .issues()
        .iter()
        .any(|issue| issue.message.contains("synap.search/segments")));
    assert!(e
        .rows_at(MAIN_ROOT, "synap.search/statistics", None, 1)
        .unwrap()
        .is_empty());
    for term in ["tulip", "orchid", "lavender"] {
        assert!(e.search(term, 1).unwrap().is_empty());
    }
    e.write(
        id,
        &text,
        "set_body",
        &from_json(&json!({"body": "lavender"})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        e.search("tulip lavender", 1).unwrap()[0]["id"],
        id.to_string()
    );
    assert_eq!(
        e.rows_at(MAIN_ROOT, "synap.search/statistics", None, 1)
            .unwrap(),
        [json!({"count":2,"sum":2})]
    );
}

#[test]
fn chinese_boundary_bigrams_and_masked_sources_survive_segmentation() {
    let vault = Vault::new();
    let masked = br#"
plugin "test.mask" { api = 1 }
schema "test.mask/note" { compose = { title = "std/Title@1" } }
impl "std/Searchable@1" {
  schema = "test.mask/note@1",
  extract = function(r) return nil end,
}
trait "test.mask/HasText@1" { read = { body = "text" } }
schema "test.mask/other" { compose = { title = "std/Title@1" } }
impl "test.mask/HasText@1" {
  schema = "test.mask/other@1",
  extract = function(r) return { body = "maskedtext" } end,
}
"#;
    let mut e = vault.create(&[SEARCH_PLUGIN.as_bytes(), masked]);
    let body = format!("{}京都{}", "米".repeat(255), "茶".repeat(300));
    create(&mut e, "", &body);
    let hit = &e.search("京都", 1).unwrap()[0];
    let at = hit["start"].as_u64().unwrap() as usize;
    let end = hit["end"].as_u64().unwrap() as usize;
    assert_eq!(hit["excerpt"], &body[at..end]);
    assert!(body[at..end].contains("京都"));
    for (schema, title) in [
        ("test.mask/note@1", "maskedtitle"),
        ("test.mask/other@1", "visible"),
    ] {
        e.create(
            &VersionedName::parse(schema).unwrap(),
            &from_json(&json!({"title":title})).unwrap(),
        )
        .unwrap();
    }
    assert!(e.search("masked", 20).unwrap().is_empty());
    assert_eq!(e.search("visible", 1).unwrap()[0]["title"], "visible");
}

#[test]
fn search_without_the_plugin_is_empty_not_an_error() {
    let vault = Vault::new();
    let mut e = vault.create(&[]);
    create(&mut e, "coffee 京都", "耶加雪菲");
    assert_eq!(e.search("cof", 20).unwrap(), Vec::<Value>::new());
    assert!(e.search("耶加", 20).unwrap().is_empty());
    assert!(e.projection_namespace("synap.search/terms").is_none());
    let projections = e.catalog().unwrap()["projections"]
        .as_array()
        .unwrap()
        .clone();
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
    assert_eq!(
        ids(e.search("wor", 20).unwrap()),
        [json!(tagged.to_string())]
    );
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
    assert_eq!(
        ids(e.search("deca", 20).unwrap()),
        [json!(tagged.to_string())]
    );

    // 标题命中消失后只剩正文里那条。
    tombstone(&e, titled);
    assert_eq!(
        ids(e.search("cof", 20).unwrap()),
        [json!(body_only.to_string())]
    );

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
    assert_eq!(e.search("geis", 20).unwrap()[0]["id"], bean.to_string());
    // 空 corpus 是作者声明“不参与搜索”，Titled 的标题也不能把它拉回来。
    assert!(e.search("secr", 20).unwrap().is_empty());
}

fn search_ids(e: &Engine, root: &str, query: &str) -> Vec<String> {
    e.search_at(root, query, 200)
        .unwrap()
        .into_iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

/// 先有语料、后装搜索。只有未关闭的草稿仍引用旧倒排时，也不能回收它。
#[test]
fn search_install_on_existing_corpus_collects_bounded_garbage() {
    let vault = Vault::new();
    let mut e = vault.create(&[]);
    let terms = (0..64).map(|i| format!("coffee{i:02}")).collect::<Vec<_>>();
    let body = terms.join(" ");
    let notes: Vec<_> = (0..8)
        .map(|i| create(&mut e, &format!("note{i:02}"), &body))
        .collect();
    assert!(e.search("cof", 20).unwrap().is_empty());
    e.volume().collect_garbage(MAIN_HISTORY).unwrap();
    e.plugin_via_draft(SEARCH_PLUGIN.as_bytes(), true).unwrap();
    e.rebuild_projections(MAIN_ROOT).unwrap();
    let mut ids: Vec<_> = notes.iter().map(ToString::to_string).collect();
    ids.sort();
    assert_eq!(search_ids(&e, MAIN_ROOT, "cof"), ids);
    assert_eq!(search_ids(&e, MAIN_ROOT, "note03"), [notes[3].to_string()]);
    // 逐行写 CoW 树会为每条倒排至少废弃一条路径。
    let first = e.volume().collect_garbage(MAIN_HISTORY).unwrap();
    assert!(first.nodes_removed < notes.len() * terms.len(), "{first:?}");

    let draft = e.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    let draft_note = e
        .create_in_draft(
            &draft,
            &context(),
            &from_json(&json!({"title":"scratch","body":"draftonly 京都"})).unwrap(),
        )
        .unwrap();
    assert!(e.search("draftonly", 20).unwrap().is_empty());
    assert_eq!(search_ids(&e, &root, "draftonly"), [draft_note.to_string()]);

    // main 换成仅按标题建索引的修订。裁掉全部旧 main 根，不让它们替草稿保活。
    let titles_only = br#"
plugin "test.titles" { api = 1 }
impl "std/Searchable@1" {
  schema = "std/context@1",
  extract = function(r) return { title = r.title } end,
}
"#;
    e.plugin_via_draft(titles_only, true).unwrap();
    assert_ne!(
        e.projection_namespace_at(&root, SEARCH_PROJECTION),
        e.projection_namespace(SEARCH_PROJECTION)
    );
    e.volume().collect_garbage(1).unwrap();
    assert!(e.search("cof", 20).unwrap().is_empty());
    assert_eq!(search_ids(&e, &root, "cof"), ids);
    assert_eq!(search_ids(&e, &root, "draftonly"), [draft_note.to_string()]);
    e.discard_draft(&draft).unwrap();
    let report = e.volume().collect_garbage(1).unwrap();
    assert!(report.nodes_removed > 0 && report.blocks_removed > 0);
    drop(e);
    let e = Engine::open_with_workers(Volume::open(&vault.0, None).unwrap(), &[], 1, 1).unwrap();
    assert_eq!(search_ids(&e, MAIN_ROOT, "note03"), [notes[3].to_string()]);
    assert!(e.search("cof", 20).unwrap().is_empty());
}
