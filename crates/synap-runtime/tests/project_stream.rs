//! 项目情景流：只装 std、mem、project，不依赖 workspace。
//! 用真实 Registry / Engine 核对自动主题、成员、去重、排序、完成与重建。

use serde_json::{Value, json};
use std::path::PathBuf;
use synap_core::{EntityId, KeyScalar, TraitId};
use synap_runtime::{Engine, Registry, STDLIB, VersionedName, from_json, read_group_at};
use synap_store::{MAIN_ROOT, MasterCustody, Volume};

const MEM: &[u8] = include_bytes!("../../../evals/plugins/mem.lua");
const PROJECT: &[u8] = include_bytes!("../../../evals/plugins/project.lua");

struct Vault(PathBuf);

impl Vault {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-project-stream-{}.redb", EntityId::new())))
    }
    fn create(&self) -> Engine {
        self.create_with_mem(MEM)
    }
    fn create_with_mem(&self, mem: &[u8]) -> Engine {
        let plugins = [STDLIB.as_bytes(), mem, PROJECT];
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
    fn reopen(&self) -> Engine {
        Engine::open_with_workers(Volume::open(&self.0, None).unwrap(), &[], 1, 1).unwrap()
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}
fn trait_id(text: &str) -> TraitId {
    TraitId::parse(text, 1).expect("trait id")
}
fn canon(value: Value) -> synap_core::CanonicalValue {
    from_json(&value).expect("canonical args")
}
fn create(e: &mut Engine, schema: &str, v: Value) -> EntityId {
    e.create(&name(schema), &canon(v)).expect("create")
}
fn write(e: &mut Engine, id: EntityId, tr: &str, m: &str, v: Value) {
    e.write(id, &trait_id(tr), m, &canon(v)).expect("write");
}
fn rid(id: EntityId) -> Value {
    json!({ "$ref": id.to_string() })
}
fn id_of(v: &Value) -> String {
    v.get("$ref")
        .and_then(Value::as_str)
        .or(v.as_str())
        .expect("entity id")
        .to_owned()
}
fn ordered_ids(rows: &[Value]) -> Vec<String> {
    rows.iter().map(|r| id_of(&r["id"])).collect()
}
fn has_id(rows: &[Value], id: EntityId) -> bool {
    let id = id.to_string();
    rows.iter().any(|r| id_of(&r["id"]) == id)
}
fn row_of(rows: &[Value], id: EntityId) -> &Value {
    let id = id.to_string();
    rows.iter()
        .find(|r| id_of(&r["id"]) == id)
        .expect("row by id")
}
fn values_at(e: &Engine, projection: &str, prefix: Value) -> Vec<Value> {
    let body = json!({ "queries": { "q": { "projection": projection, "prefix": prefix } } });
    read_group_at(e, &body, MAIN_ROOT).expect("read_group")["results"]["q"]["rows"]
        .as_array()
        .expect("projection rows")
        .iter()
        .map(|r| r["value"].clone())
        .collect()
}
fn feed(e: &Engine, space: EntityId) -> Vec<Value> {
    values_at(e, "project/feed", json!([rid(space)]))
}
fn open_rows(e: &Engine, space: EntityId) -> Vec<Value> {
    values_at(e, "project/open", json!([rid(space)]))
}
fn decisions(e: &Engine, space: EntityId) -> Vec<Value> {
    values_at(e, "project/decisions", json!([rid(space)]))
}
fn space(e: &mut Engine, title: &str, subject: &str, members: &[EntityId]) -> EntityId {
    let mut args = json!({ "title": title, "subject": subject });
    if !members.is_empty() {
        args["members"] = json!(members.iter().copied().map(rid).collect::<Vec<_>>());
    }
    create(e, "project/space@1", args)
}
fn mem_note(e: &mut Engine, title: &str, text: &str, kind: &str, subject: &str) -> EntityId {
    create(
        e,
        "mem/note@1",
        json!({ "title": title, "text": text, "kind": kind, "subject": subject }),
    )
}
fn record(e: &mut Engine, body: &str, attributes: Value) -> EntityId {
    create(
        e,
        "std/record@1",
        json!({ "body": body, "attributes": attributes }),
    )
}
fn add_member(e: &mut Engine, ctx: EntityId, member: EntityId) {
    write(
        e,
        ctx,
        "std/Context",
        "add_member",
        json!({ "member": rid(member) }),
    );
}
fn remove_member(e: &mut Engine, ctx: EntityId, member: EntityId) {
    write(
        e,
        ctx,
        "std/Context",
        "remove_member",
        json!({ "member": rid(member) }),
    );
}
fn done(e: &mut Engine, id: EntityId, v: bool) {
    write(e, id, "std/Checkable", "set_done", json!({ "done": v }));
}
fn check_on(e: &mut Engine, source: EntityId) -> EntityId {
    e.attach_in(
        source,
        &trait_id("std/Checkable"),
        None,
        synap_core::CanonicalValue::map(),
        None,
    )
    .unwrap()
}
fn assert_stream_row(row: &Value, space: EntityId) {
    assert_eq!(row["context"], rid(space), "{row}");
    assert!(row["id"].get("$ref").is_some(), "{row}");
    assert!(row["at_ms"].as_i64().is_some(), "{row}");
    assert!(row["schema"].as_str().is_some(), "{row}");
    assert!(row["traits"].is_object(), "{row}");
}
fn assert_newest_first(rows: &[Value]) {
    for pair in rows.windows(2) {
        let left = pair[0]["at_ms"].as_i64().expect("at_ms");
        let right = pair[1]["at_ms"].as_i64().expect("at_ms");
        assert!(left >= right, "feed must be newest first: {rows:?}");
        if left == right {
            assert_ne!(id_of(&pair[0]["id"]), id_of(&pair[1]["id"]));
        }
    }
}
fn catalog_view<'a>(catalog: &'a Value, id: &str) -> &'a Value {
    catalog["views"]
        .as_array()
        .expect("catalog views")
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing from catalog: {catalog}"))
}
fn assert_entity_key_prefix(prefix: &Value) {
    if prefix["$node"] == "param" {
        assert_eq!(prefix["name"], "entity_ref", "{prefix}");
        return;
    }
    assert_eq!(prefix["$node"], "coalesce", "{prefix}");
    let items = prefix["items"].as_array().expect("coalesce items");
    assert!(
        items
            .iter()
            .any(|item| item["$node"] == "param" && item["name"] == "entity_ref"),
        "{prefix}"
    );
}

#[test]
fn registry_loads_project_stream_without_workspace() {
    let registry = Registry::load([STDLIB.as_bytes(), MEM, PROJECT]).expect("std+mem+project");
    let plugins: Vec<_> = registry
        .definitions()
        .plugins()
        .iter()
        .map(|plugin| plugin.id().to_owned())
        .collect();
    assert!(plugins.iter().any(|id| id == "project"), "{plugins:?}");
    assert!(plugins.iter().any(|id| id == "mem"), "{plugins:?}");
    assert!(
        !plugins.iter().any(|id| id == "synap.workspace"),
        "{plugins:?}"
    );

    let vault = Vault::new();
    let mut e = vault.create();
    assert!(e.issues().is_empty(), "{:?}", e.issues());
    let schema = e.schema_info("project/space@1").unwrap();
    assert_eq!(schema["plugin"], "project");
    assert_eq!(schema["construct"]["args"]["title"], "text");
    assert_eq!(schema["construct"]["args"]["subject"], "text");
    assert_eq!(schema["construct"]["args"]["members"], "[ref]?");
    let traits: Vec<_> = schema["traits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect();
    for needed in ["std/Context@1", "std/Titled@1", "project/Stream@1"] {
        assert!(traits.iter().any(|t| t == needed), "{traits:?}");
    }
    let stream = e.trait_info("project/Stream@1").unwrap();
    assert_eq!(stream["read"]["subject"], "text");
    assert_eq!(stream["read"]["tabs"], "[map]?");
    assert_eq!(stream["read"]["actions"], "[map]?");

    let catalog = e.catalog().unwrap();
    let catalog_book = catalog_view(&catalog, "project/book@1");
    let book_view = e
        .view_info("project/book@1")
        .expect("installed project/book@1");
    assert_eq!(book_view["revision"], catalog_book["revision"]);
    assert_eq!(book_view["slot"], "root");
    assert_eq!(book_view["density"], json!(["page"]));
    assert_eq!(
        book_view["match"],
        json!({
            "schema": "project/space@1",
            "projection": null,
            "traits": ["std/Titled@1", "std/Context@1", "project/Stream@1"],
        })
    );

    let book = space(&mut e, "项目", "alpha", &[]);
    let extracted = e.get_entity(book).unwrap();
    let stream_value = &extracted["traits"]["project/Stream@1"];
    assert_eq!(stream_value["subject"], "alpha");
    assert!(stream_value["tabs"].is_null() && stream_value["actions"].is_null());

    mem_note(&mut e, "已定", "采用方案", "decision", "alpha");
    mem_note(&mut e, "待定", "跟进", "todo", "alpha");
    mem_note(&mut e, "其他项目", "不收录", "decision", "beta");
    assert_eq!(book_view["render"]["$node"], "col");
    let children = book_view["render"]["children"]
        .as_array()
        .expect("book children");
    assert_eq!(children.len(), 6, "{children:?}");

    let expected_tabs = [
        ("记录", "project/feed"),
        ("未解决", "project/open"),
        ("决策", "project/decisions"),
    ];
    for (index, (title, projection)) in expected_tabs.iter().enumerate() {
        let section = &children[index];
        assert_eq!(section["$node"], "section", "{section}");
        assert_eq!(section["title"], *title, "{section}");
        let container = &section["child"];
        assert_eq!(container["$node"], "container", "{container}");
        assert_eq!(container["projection"], *projection, "{container}");
        assert_eq!(container["lens"], "tab", "{container}");
        assert_eq!(container["item_density"], "row", "{container}");
        assert_entity_key_prefix(&container["key_prefix"]);
        let resolved = container["projection"].as_str().expect("projection name");
        assert_eq!(e.projection_info(resolved).unwrap()["plugin"], "project");
        let rows = values_at(&e, resolved, json!([rid(book)]));
        assert!(!rows.is_empty(), "missing scoped rows for {resolved}");
        assert!(
            rows.iter().all(|row| row["context"] == rid(book)),
            "{resolved} rows must stay on this space: {rows:?}"
        );
    }

    let expected_creates = [("决策", "decision"), ("摩擦", "friction"), ("待办", "todo")];
    let subject = stream_value["subject"].as_str().expect("stream subject");
    for (offset, (label, kind)) in expected_creates.iter().enumerate() {
        let button = &children[3 + offset];
        assert_eq!(button["$node"], "button", "{button}");
        assert_eq!(button["label"], *label, "{button}");
        let construct = &button["on_tap"];
        assert_eq!(construct["$node"], "construct", "{construct}");
        let schema = construct["schema"].as_str().expect("construct schema");
        let schema_info = e.schema_info(schema).expect("construct schema installed");
        let args = construct["args"].as_object().expect("construct args");
        for name in args.keys() {
            assert!(
                schema_info["construct"]["args"].get(name).is_some(),
                "preset `{name}` missing on {schema}: {schema_info}"
            );
        }
        assert_eq!(args["text"], json!({ "$node": "param", "name": "input" }));
        assert_eq!(args["kind"], json!(*kind));
        assert_eq!(
            args["subject"],
            json!({ "$node": "get", "path": "Stream.subject" })
        );
        let created = mem_note(&mut e, label, "预填正文", kind, subject);
        assert!(has_id(&feed(&e, book), created), "{kind} must enter feed");
        match *kind {
            "decision" => assert!(has_id(&decisions(&e, book), created)),
            "todo" | "friction" => assert!(has_id(&open_rows(&e, book), created)),
            other => panic!("unexpected create kind {other}"),
        }
    }
}

#[test]
fn auto_subject_manual_members_and_unrelated_stay_apart() {
    let vault = Vault::new();
    let mut e = vault.create();
    let alpha = space(&mut e, "Alpha", "alpha", &[]);
    let beta = space(&mut e, "Beta", "beta", &[]);
    let auto = mem_note(&mut e, "自动", "主题命中", "fact", "alpha");
    let other = mem_note(&mut e, "无关", "别的主题", "fact", "beta");
    let stray = mem_note(&mut e, "散记", "没有主题", "log", "gamma");
    let manual = record(&mut e, "手工加入的记录", json!({}));
    add_member(&mut e, alpha, manual);

    let alpha_feed = feed(&e, alpha);
    assert!(has_id(&alpha_feed, auto));
    assert!(has_id(&alpha_feed, manual));
    assert!(!has_id(&alpha_feed, other));
    assert!(!has_id(&alpha_feed, stray));
    assert!(!has_id(&alpha_feed, alpha));
    for row in &alpha_feed {
        assert_stream_row(row, alpha);
    }
    assert_eq!(row_of(&alpha_feed, auto)["kind"], "fact");
    assert_eq!(row_of(&alpha_feed, auto)["schema"], "mem/note@1");
    assert!(row_of(&alpha_feed, manual).get("kind").is_none());
    assert_eq!(row_of(&alpha_feed, manual)["schema"], "std/record@1");

    let beta_feed = feed(&e, beta);
    assert_eq!(ordered_ids(&beta_feed), vec![other.to_string()]);
    assert!(
        values_at(&e, "project/feed", json!([alpha.to_string()])).is_empty(),
        "text uuid prefix must not match typed ref keys"
    );
    let typed = e
        .rows_at(
            MAIN_ROOT,
            "project/feed",
            Some(&[KeyScalar::Ref(alpha)]),
            20,
        )
        .unwrap();
    assert_eq!(ordered_ids(&typed), ordered_ids(&alpha_feed));
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn two_sources_keep_one_row_until_the_last_path_retracts() {
    let vault = Vault::new();
    let mut e = vault.create();
    let book = space(&mut e, "项目", "alpha", &[]);
    let note = mem_note(&mut e, "双路径", "主题也会进情景", "log", "alpha");
    assert_eq!(ordered_ids(&feed(&e, book)), vec![note.to_string()]);
    add_member(&mut e, book, note);
    assert_eq!(
        ordered_ids(&feed(&e, book)),
        vec![note.to_string()],
        "subject and member must collapse to one row"
    );
    remove_member(&mut e, book, note);
    assert_eq!(ordered_ids(&feed(&e, book)), vec![note.to_string()]);
    add_member(&mut e, book, note);
    write(
        &mut e,
        note,
        "mem/Recall",
        "set_subject",
        json!({ "subject": "elsewhere" }),
    );
    assert_eq!(
        ordered_ids(&feed(&e, book)),
        vec![note.to_string()],
        "member path remains after subject change"
    );
    remove_member(&mut e, book, note);
    assert!(feed(&e, book).is_empty());
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn same_timestamp_ties_keep_a_stable_id_order() {
    let vault = Vault::new();
    // 固定构造时间，避免依赖宿主能否在 1 ms 内完成两笔写入。
    let fixture = std::str::from_utf8(MEM)
        .unwrap()
        .replace("ctx.now.physical_ms", "1700000000000");
    let mut e = vault.create_with_mem(fixture.as_bytes());
    let book = space(&mut e, "项目", "alpha", &[]);
    let mut ids: Vec<_> = ["甲", "乙", "丙"]
        .into_iter()
        .map(|title| mem_note(&mut e, title, "同一毫秒", "fact", "alpha").to_string())
        .collect();
    ids.sort();
    let rows = feed(&e, book);
    assert!(rows.iter().all(|r| r["at_ms"] == 1_700_000_000_000_i64));
    assert_eq!(ordered_ids(&rows), ids);
    let before = rows;
    e.rebuild_projections(MAIN_ROOT).unwrap();
    assert_eq!(feed(&e, book), before);
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn completion_keeps_feed_order_and_decisions_stay_kind_scoped() {
    let vault = Vault::new();
    let mut e = vault.create();
    let book = space(&mut e, "项目", "alpha", &[]);
    let fact = mem_note(&mut e, "事实", "只进记录", "fact", "alpha");
    let decision = mem_note(&mut e, "决定", "采用这条", "decision", "alpha");
    let todo = mem_note(&mut e, "待办", "还开着", "todo", "alpha");
    let friction = mem_note(&mut e, "摩擦", "不趁手", "friction", "alpha");

    let feed_before = feed(&e, book);
    assert!(has_id(&feed_before, fact));
    assert!(has_id(&feed_before, decision));
    assert!(has_id(&feed_before, todo));
    assert!(has_id(&feed_before, friction));
    assert_eq!(
        row_of(&feed_before, todo)["traits"]["std/Checkable@1"]["done"],
        false
    );
    assert_eq!(
        ordered_ids(&decisions(&e, book)),
        vec![decision.to_string()]
    );
    let open_before = open_rows(&e, book);
    assert!(has_id(&open_before, todo));
    assert!(has_id(&open_before, friction));
    assert!(!has_id(&open_before, fact));
    assert!(!has_id(&open_before, decision));

    let todo_at = row_of(&feed_before, todo)["at_ms"].clone();
    done(&mut e, todo, true);
    let feed_done = feed(&e, book);
    assert!(has_id(&feed_done, todo));
    assert_eq!(row_of(&feed_done, todo)["at_ms"], todo_at);
    assert_eq!(
        row_of(&feed_done, todo)["traits"]["std/Checkable@1"]["done"],
        true
    );
    assert_eq!(ordered_ids(&feed_done), ordered_ids(&feed_before));
    assert!(!has_id(&open_rows(&e, book), todo));
    assert!(has_id(&open_rows(&e, book), friction));
    done(&mut e, todo, false);
    assert!(has_id(&open_rows(&e, book), todo));
    assert_eq!(row_of(&feed(&e, book), todo)["at_ms"], todo_at);
    assert_eq!(
        ordered_ids(&decisions(&e, book)),
        vec![decision.to_string()]
    );
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn attachment_only_checks_enter_open_but_not_standalone_feed() {
    let vault = Vault::new();
    let mut e = vault.create();
    let book = space(&mut e, "项目", "alpha", &[]);
    let source = mem_note(&mut e, "来源", "被挂载", "fact", "alpha");
    let check = check_on(&mut e, source);
    let nested = check_on(&mut e, check);
    let feed_rows = feed(&e, book);
    assert_eq!(ordered_ids(&feed_rows), vec![source.to_string()]);
    assert!(!has_id(&feed_rows, check));
    assert!(!has_id(&feed_rows, nested));
    let open = open_rows(&e, book);
    assert!(has_id(&open, check));
    assert!(!has_id(&open, nested), "open is one hop from feed items");
    assert!(!has_id(&open, source));
    let check_row = row_of(&open, check);
    assert_stream_row(check_row, book);
    assert_eq!(check_row["schema"], "std/check@1");
    assert_eq!(check_row["subject"], rid(source));
    assert_eq!(check_row["traits"]["std/Checkable@1"]["done"], false);
    done(&mut e, check, true);
    assert!(!has_id(&open_rows(&e, book), check));
    done(&mut e, check, false);
    write(&mut e, check, "std/AttachedTo", "detach", json!({}));
    assert!(!has_id(&open_rows(&e, book), check));
    assert_eq!(ordered_ids(&feed(&e, book)), vec![source.to_string()]);
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn previous_ref_excerpt_rebuild_and_reopen_stay_closed() {
    let vault = Vault::new();
    let (book, first, next, long, before_feed, before_open, before_decisions) = {
        let mut e = vault.create();
        let first = record(&mut e, "先写下的一段", json!({}));
        let next = record(
            &mut e,
            "接着写",
            json!({ "previous": rid(first), "source": rid(first) }),
        );
        let long_body = "鸟".repeat(200);
        let long = record(&mut e, &long_body, json!({}));
        let book = space(&mut e, "项目", "alpha", &[first, next, long]);
        let decision = mem_note(&mut e, "决定", "记下", "decision", "alpha");
        let todo = mem_note(&mut e, "待办", "未完成", "todo", "alpha");
        let check = check_on(&mut e, first);
        let feed_rows = feed(&e, book);
        assert!(has_id(&feed_rows, first));
        assert!(has_id(&feed_rows, next));
        assert!(has_id(&feed_rows, long));
        assert!(has_id(&feed_rows, decision));
        assert!(has_id(&feed_rows, todo));
        assert!(!has_id(&feed_rows, check));
        assert_eq!(row_of(&feed_rows, next)["previous"], rid(first));
        assert_eq!(row_of(&feed_rows, next)["source"], rid(first));
        let long_row = row_of(&feed_rows, long);
        let excerpt = long_row["excerpt"].as_str().expect("excerpt");
        assert!(excerpt.len() < long_body.len(), "{long_row}");
        if let Some(body) = long_row["traits"]
            .get("std/HasText@1")
            .and_then(|t| t.get("body"))
            .and_then(Value::as_str)
        {
            assert_ne!(body, long_body, "long body must not be copied in full");
        }
        let open = open_rows(&e, book);
        assert!(has_id(&open, todo));
        assert!(has_id(&open, check));
        let decided = decisions(&e, book);
        assert_eq!(ordered_ids(&decided), vec![decision.to_string()]);
        (book, first, next, long, feed_rows, open, decided)
    };
    let mut e = vault.reopen();
    assert_eq!(feed(&e, book), before_feed, "reopen keeps feed");
    assert_eq!(open_rows(&e, book), before_open, "reopen keeps open");
    assert_eq!(
        decisions(&e, book),
        before_decisions,
        "reopen keeps decisions"
    );
    e.rebuild_projections(MAIN_ROOT).unwrap();
    assert_eq!(feed(&e, book), before_feed, "rebuild matches source");
    assert_eq!(open_rows(&e, book), before_open);
    assert_eq!(decisions(&e, book), before_decisions);
    assert!(has_id(&feed(&e, book), first));
    assert!(has_id(&feed(&e, book), next));
    assert!(has_id(&feed(&e, book), long));
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}
