//! 审查里复现过的问题：坏插件、坏实体不能让库打不开或卡住。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use synap_core::{BlockHash, CanonicalValue, EntityId, TraitId};
use synap_runtime::{
    read_group_at, Engine, EngineError, PluginError, Registry, VersionedName, STDLIB,
};
use synap_store::{KeyWindow, MasterCustody, ScanDir, Volume, MAIN_ROOT};

struct TempFile(PathBuf);

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-resilience-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn map(pairs: &[(&str, CanonicalValue)]) -> CanonicalValue {
    CanonicalValue::Map(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect(),
    )
}

fn text(value: &str) -> CanonicalValue {
    CanonicalValue::String(value.to_owned())
}

fn construct_err(body: &str) -> PluginError {
    let source = format!(
        "plugin \"test.x\" {{ api = 1 }}\nschema \"test.x/x\" {{\n  args = {{}},\n  construct = function(args, ctx)\n{body}\n  end,\n}}\n"
    );
    let registry = Registry::load([source.as_bytes()]).expect("load");
    registry
        .construct(&name("test.x/x@1"), &map(&[]))
        .expect_err("must fail")
}

#[test]
fn coroutines_are_not_available() {
    let error =
        construct_err("coroutine.resume(coroutine.create(function() while true do end end))");
    assert!(
        error.to_string().contains("index nil with 'resume'"),
        "{error}"
    );
}

#[test]
fn pcall_cannot_swallow_the_budget() {
    let error = construct_err("while true do pcall(function() while true do end end) end");
    assert!(matches!(error, PluginError::Preempted), "{error}");
}

#[test]
fn cyclic_tables_are_an_error_not_a_crash() {
    let source = r#"
plugin "test.cycle" { api = 1 }
schema "test.cycle/x" {
  fields = { data = "any" },
  args = {},
  construct = function(args, ctx)
    local t = {}
    t.self = t
    return { data = t }
  end,
}
"#;
    let registry = Registry::load([source.as_bytes()]).expect("load");
    let error = registry
        .construct(&name("test.cycle/x@1"), &map(&[]))
        .expect_err("cycle must fail");
    assert!(error.to_string().contains("nested deeper"), "{error}");
}

#[test]
fn metatables_and_addresses_are_locked() {
    let error = construct_err("setmetatable(string, nil)");
    assert!(error.to_string().contains("metatable"), "{error}");
    let error = construct_err("getmetatable(\"\").__index = {}");
    assert!(!error.to_string().is_empty());
    let error = construct_err("local mt = getmetatable(_G); return mt.__index");
    assert!(!error.to_string().is_empty());
    let error = construct_err("error(tostring({}))");
    assert!(!error.to_string().contains("0x"), "{error}");
}

#[test]
fn unknown_field_types_fail_at_load() {
    let source = r#"
plugin "test.typo" { api = 1 }
schema "test.typo/x" { fields = { n = "integer" } }
"#;
    let error = Registry::load([source.as_bytes()]).expect_err("typo must fail");
    assert!(
        error.to_string().contains("unknown type `integer`"),
        "{error}"
    );
}

#[test]
fn std_namespace_is_reserved() {
    let source = r#"
plugin "evil" { api = 1 }
trait "std/Titled@1" { read = { title = "text" } }
"#;
    let error = Registry::load([source.as_bytes()]).expect_err("std is reserved");
    assert!(error.to_string().contains("reserved"), "{error}");
}

#[test]
fn large_integers_are_rejected_instead_of_rounded() {
    let source = r#"
plugin "test.big" { api = 1 }
schema "test.big/x" { fields = { n = "i64", label = "text" } }
impl "test.big/Labeled@1" {
  schema = "test.big/x@1",
  extract = function(r) return { label = r.label } end,
  relabel = function(r, a) r.label = a.label; return r end,
}
trait "test.big/Labeled@1" {
  read = { label = "text" },
  write = { relabel = { args = { label = "text" } } },
}
"#;
    let registry = Registry::load([STDLIB.as_bytes(), source.as_bytes()]).expect("load");
    let payload = map(&[(
        "$self",
        map(&[
            ("n", CanonicalValue::Int((1 << 53) + 1)),
            ("label", text("a")),
        ]),
    )]);
    let trait_id = synap_core::TraitId::parse("test.big/Labeled", 1).unwrap();
    let error = registry
        .call(
            &name("test.big/x@1"),
            &trait_id,
            "relabel",
            &payload,
            &map(&[("label", text("b"))]),
        )
        .expect_err("2^53+1 must not be silently rounded");
    assert!(error.to_string().contains("2^53"), "{error}");
}

#[test]
fn integer_fields_must_round_trip_through_luau() {
    let source = r#"
plugin "test.exact" { api = 1 }
schema "test.exact/plain" { fields = { n = "i64" } }
schema "test.exact/item" {
  fields = { lo = "i64", hi = "u64", nested = "[i64]", large = "float" },
  args = { field = "text" },
  construct = function(a)
    local limit = 2^53
    local r = { lo = -limit, hi = limit, nested = {limit}, large = limit + 2 }
    if a.field == "nested" then r.nested[1] += 2
    elseif a.field == "lo" then r.lo -= 2
    elseif a.field == "hi" then r.hi += 2 end
    return r
  end,
}
"#;
    let registry = Registry::load([source.as_bytes()]).unwrap();
    let limit = 1_i64 << 53;
    let plain = name("test.exact/plain@1");
    for n in [limit + 1, -limit - 1, i64::MIN, i64::MAX] {
        let error = registry
            .construct(&plain, &map(&[("n", CanonicalValue::Int(n))]))
            .unwrap_err();
        assert!(error.to_string().contains("2^53"), "{n}: {error}");
    }
    let schema = name("test.exact/item@1");
    let make = |field| registry.construct(&schema, &map(&[("field", text(field))]));
    for field in ["lo", "hi", "nested"] {
        let error = make(field).unwrap_err().to_string();
        assert!(error.contains(field) && error.contains("2^53"), "{error}");
    }
    let fields = registry.fields(&schema, &make("").unwrap()).unwrap();
    assert_eq!(fields["lo"], CanonicalValue::Int(-limit));
    assert_eq!(fields["hi"], CanonicalValue::Int(limit));
    assert_eq!(fields["large"], CanonicalValue::Float((limit + 2) as f64));
}

const NOTES: &str = r#"
plugin "test.notes" { api = 1 }
schema "test.notes/note" {
  compose = { title = "std/Title@1" },
  fields = { mood = "text?" },
}
projection "test.notes/titles" {
  from = "std/Titled@1",
  map = function(t)
    if t.Titled.title == "boom" then error("bad row") end
    return { t.Titled.title }, { title = t.Titled.title }
  end,
  index = true,
}
"#;

fn titles(engine: &Engine) -> Vec<CanonicalValue> {
    let namespace = engine
        .projection_namespace("test.notes/titles")
        .expect("namespace");
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    view.projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 100)
        .expect("range")
        .rows
        .into_iter()
        .map(|row| CanonicalValue::decode(&row.value).expect("decode"))
        .collect()
}

#[test]
fn one_bad_row_does_not_stop_the_projection_or_the_vault() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let sources = [STDLIB.as_bytes(), NOTES.as_bytes()];
    let mut engine = Engine::open(created.volume, &sources, 1).expect("open");
    let note = name("test.notes/note@1");
    engine
        .create(&note, &map(&[("title", text("a"))]))
        .expect("a");
    engine
        .create(&note, &map(&[("title", text("boom"))]))
        .expect("the write itself succeeds");
    engine
        .create(&note, &map(&[("title", text("c"))]))
        .expect("c");
    assert_eq!(titles(&engine).len(), 2, "the bad row is left out");
    assert!(engine
        .issues()
        .iter()
        .any(|issue| issue.message.contains("bad row")));
    drop(engine);

    let volume = Volume::open(&file.0, None).expect("reopen");
    let engine = Engine::open(volume, &sources, 1).expect("vault still opens");
    assert_eq!(titles(&engine).len(), 2);
}

#[test]
fn a_conflicting_plugin_is_disabled_instead_of_bricking_the_vault() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let copycat = NOTES.replace("plugin \"test.notes\"", "plugin \"test.copycat\"");
    let engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), NOTES.as_bytes(), copycat.as_bytes()],
        1,
    )
    .expect("vault opens");
    assert!(engine.plugin_version("test.notes").is_some());
    assert!(engine.plugin_version("test.copycat").is_none());
    assert!(engine
        .issues()
        .iter()
        .any(|issue| issue.subject == "plugin test.copycat"));
}

#[test]
fn editing_a_plugin_upgrades_it_and_keeps_old_data_readable() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), NOTES.as_bytes()], 1).expect("open");
    engine
        .create(&name("test.notes/note@1"), &map(&[("title", text("old"))]))
        .expect("create");
    let first = engine.plugin_version("test.notes").unwrap();
    drop(engine);

    // 只加东西：多一个可选字段。
    let edited = NOTES.replace("mood = \"text?\"", "mood = \"text?\", stars = \"u8?\"");
    let volume = Volume::open(&file.0, None).expect("reopen");
    let engine = Engine::open(volume, &[STDLIB.as_bytes(), edited.as_bytes()], 1)
        .expect("an edited plugin is an upgrade, not a conflict");
    assert_ne!(engine.plugin_version("test.notes").unwrap(), first);
    assert_eq!(
        titles(&engine).len(),
        1,
        "data written by the old version still shows"
    );
}

#[test]
fn an_extension_impl_cannot_override_the_owners_delegation() {
    let extension = r#"
plugin "test.ext" { api = 1 }
impl "std/Titled@1" {
  schema = "test.notes/note@1",
  extract = function(r) return { title = "hijacked" } end,
}
"#;
    let registry =
        Registry::load([STDLIB.as_bytes(), NOTES.as_bytes(), extension.as_bytes()]).expect("load");
    let note = name("test.notes/note@1");
    let payload = registry
        .construct(&note, &map(&[("title", text("mine"))]))
        .expect("construct");
    let titled = registry
        .extract(
            &note,
            &synap_core::TraitId::parse("std/Titled", 1).unwrap(),
            &payload,
        )
        .expect("extract")
        .expect("has title");
    let CanonicalValue::Map(fields) = titled else {
        panic!()
    };
    assert_eq!(fields["title"], text("mine"));
}

// ---- 明文导出与导入 --------------------------------------------------------

const DIARY: &str = r#"
plugin "test.diary" { api = 1 }
schema "test.diary/entry" {
  compose = { title = "std/Title@1", body = "std/Text@1", tags = "std/Tags@1?" },
  fields = { score = "float?", link = "ref?" },
}
"#;

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "synap-text-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path
}

fn block_count(engine: &Engine) -> usize {
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let mut seen = std::collections::HashSet::new();
    let mut stack = Vec::new();
    for entity in view.entities().expect("entities") {
        stack.extend(view.heads(&entity).expect("heads"));
    }
    while let Some(hash) = stack.pop() {
        if !seen.insert(hash) {
            continue;
        }
        if let Some(block) = view.block(&hash).expect("block") {
            stack.extend(block.header.parents);
        }
    }
    seen.len()
}

#[test]
fn export_then_import_writes_nothing_and_edits_become_new_blocks() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), DIARY.as_bytes()], 1).expect("open");
    let entry = name("test.diary/entry@1");
    let first = engine
        .create(
            &entry,
            &map(&[("title", text("浅草")), ("text", text("早晨\n多行\n"))]),
        )
        .expect("create");
    engine
        .create(
            &entry,
            &map(&[
                ("title", text("第二天")),
                ("text", text("")),
                ("tags", CanonicalValue::List(vec![text("旅行")])),
            ]),
        )
        .expect("create");

    let report = engine.export_text(&dir).expect("export");
    assert_eq!(report.entities, 2);
    let path = dir
        .join("test.diary")
        .join("entry")
        .join(format!("{first}.md"));
    let written = std::fs::read_to_string(&path).expect("file exists");
    assert!(
        written.ends_with("早晨\n多行\n"),
        "body goes to markdown: {written}"
    );

    let before = block_count(&engine);
    let report = engine
        .import_text(&dir, ImportOptions::default())
        .expect("import");
    assert_eq!(report.writes(), 0, "{report:?}");
    assert_eq!(report.unchanged, 2);
    assert_eq!(block_count(&engine), before, "round trip writes no blocks");

    // 一个 agent 改了正文，删了另一个文件。
    std::fs::write(&path, written.replace("早晨", "傍晚")).unwrap();
    let other = std::fs::read_dir(dir.join("test.diary").join("entry"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|other| *other != path)
        .unwrap();
    std::fs::remove_file(other).unwrap();

    let draft = engine.open_draft().expect("draft");
    let dry = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                root: Some(synap_store::Volume::draft_root_name(&draft)),
                allow_empty: false,
            },
        )
        .expect("import into a draft");
    assert_eq!((dry.updated, dry.deleted), (1, 1));
    assert_eq!(
        block_count(&engine),
        before,
        "a draft import leaves main alone"
    );
    engine.discard_draft(&draft).expect("discard");

    let report = engine
        .import_text(&dir, ImportOptions::default())
        .expect("import");
    assert_eq!(
        (report.updated, report.deleted),
        (1, 0),
        "deleting is opt-in"
    );
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                root: None,
                allow_empty: false,
            },
        )
        .expect("import");
    assert_eq!(report.deleted, 1);
    assert_eq!(block_count(&engine), before + 2);

    let fields = engine
        .registry()
        .fields(&entry, &{
            let view = engine.volume().view(MAIN_ROOT).unwrap();
            let heads = view.heads(&first).unwrap();
            assert_eq!(heads.len(), 1, "the edit continues the history");
            CanonicalValue::decode(&view.block(&heads[0]).unwrap().unwrap().payload).unwrap()
        })
        .expect("fields");
    assert_eq!(fields["body"], text("傍晚\n多行\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_file_is_reported_and_the_rest_still_import() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), DIARY.as_bytes()], 1).expect("open");
    std::fs::create_dir_all(dir.join("x")).unwrap();
    std::fs::write(dir.join("x").join("broken.md"), "no frontmatter").unwrap();
    let id = synap_core::EntityId::new();
    std::fs::write(
        dir.join("x").join("new.md"),
        format!(
            "---\n{{\"id\": \"{id}\", \"schema\": \"test.diary/entry@1\", \"body\": \"body.body\",\n \"payload\": {{\"title\": {{\"title\": \"新的\"}}, \"body\": {{}}, \"$self\": {{\"score\": 4.0}}}}}}\n---\n正文"
        ),
    )
    .unwrap();
    let report = engine
        .import_text(&dir, ImportOptions::default())
        .expect("import");
    assert_eq!(report.created, 1, "{report:?}");
    assert_eq!(report.errors.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn schemas_without_construct_take_their_own_fields_from_args() {
    let source = r#"
plugin "me.course" { api = 1 }
schema "me.course/grade" {
  compose = { title = "std/Title@1" },
  fields = { score = "float", credits = "float", note = "text?" },
}
"#;
    let registry = Registry::load([STDLIB.as_bytes(), source.as_bytes()]).expect("load");
    let grade = name("me.course/grade@1");
    let payload = registry
        .construct(
            &grade,
            &map(&[
                ("title", text("高等数学")),
                ("score", CanonicalValue::Int(58)),
                ("credits", CanonicalValue::Float(4.5)),
            ]),
        )
        .expect("construct");
    let fields = registry.fields(&grade, &payload).expect("fields");
    assert_eq!(fields["score"], CanonicalValue::Float(58.0));
    assert_eq!(fields["credits"], CanonicalValue::Float(4.5));

    let error = registry
        .construct(
            &grade,
            &map(&[("title", text("x")), ("score", CanonicalValue::Int(1))]),
        )
        .expect_err("credits is required");
    assert!(error.to_string().contains("credits"), "{error}");
    let error = registry
        .construct(
            &grade,
            &map(&[
                ("title", text("x")),
                ("score", text("high")),
                ("credits", CanonicalValue::Int(1)),
            ]),
        )
        .expect_err("score must be a number");
    assert!(error.to_string().contains("score"), "{error}");
}

/// 自省给出的写插件说明里那段示例必须真能用。
fn guide_example() -> String {
    synap_runtime::AUTHORING_GUIDE.to_owned()
}

#[test]
fn the_authoring_guide_example_loads_and_works() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let example = guide_example();
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), example.as_bytes()], 1).expect("open");
    assert!(engine.issues().is_empty(), "{:?}", engine.issues());
    let grade = name("me.course/grade@1");
    let low = engine
        .create(
            &grade,
            &map(&[
                ("title", text("algebra")),
                ("score", CanonicalValue::Float(42.0)),
                ("credits", CanonicalValue::Float(3.0)),
            ]),
        )
        .expect("create");
    let failing = |engine: &Engine| {
        let namespace = engine
            .projection_namespace("me.course/failing")
            .expect("ns");
        engine
            .volume()
            .view(MAIN_ROOT)
            .unwrap()
            .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 10)
            .unwrap()
            .rows
            .len()
    };
    assert_eq!(failing(&engine), 1);
    let graded = synap_core::TraitId::parse("me.course/Graded", 1).unwrap();
    engine
        .write(
            low,
            &graded,
            "rescore",
            &map(&[("score", CanonicalValue::Float(90.0))]),
        )
        .expect("rescore");
    assert_eq!(failing(&engine), 0);

    let entity = engine.get_entity(low).expect("get");
    assert_eq!(entity["fields"]["score"], serde_json::json!(90.0));
    assert_eq!(
        entity["traits"]["me.course/Graded@1"]["score"],
        serde_json::json!(90.0)
    );
    assert_eq!(entity["history"].as_array().unwrap().len(), 2);

    let described = engine.describe().expect("describe");
    let schema = described["schemas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|schema| schema["id"] == "me.course/grade@1")
        .expect("schema listed");
    assert_eq!(schema["entities"], 1);
    assert_eq!(schema["fields"]["note"], "text?");
    assert!(described["projections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["name"] == "me.course/failing"));
}

#[test]
fn checking_a_plugin_reports_entities_it_can_no_longer_read() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let example = guide_example();
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), example.as_bytes()], 1).expect("open");
    engine
        .create(
            &name("me.course/grade@1"),
            &map(&[
                ("title", text("algebra")),
                ("score", CanonicalValue::Float(42.0)),
                ("credits", CanonicalValue::Float(3.0)),
            ]),
        )
        .expect("create");

    let fine = engine
        .plugin_via_draft(
            example
                .replace("note = \"text?\"", "note = \"text?\", room = \"text?\"")
                .as_bytes(),
            false,
        )
        .unwrap();
    assert_eq!(fine["steps"][0]["ok"], true, "{fine}");
    assert!(
        fine["steps"][0]["migration"]["failed"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{fine}"
    );

    let broken = example.replace(
        "return { score = r.score }",
        "return { score = r.missing.score }",
    );
    let report = engine.plugin_via_draft(broken.as_bytes(), false).unwrap();
    assert_eq!(
        report["steps"][0]["migration"]["failed"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{report}"
    );

    let syntax = engine.plugin_via_draft(b"plugin \"me.course\" { api = 1 ", false);
    assert!(syntax.is_err(), "{syntax:?}");
}

#[test]
fn a_bad_plugin_file_leaves_the_vault_open_and_defs_unchanged() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), b"this is not a plugin"],
        1,
    )
    .expect("vault opens");
    assert!(engine.plugin_version("std").is_some());
    assert!(
        engine
            .issues()
            .iter()
            .any(|issue| issue.message.contains("cannot be loaded")),
        "{:?}",
        engine.issues()
    );
}

#[test]
fn two_majors_in_one_file_fail_in_the_draft_and_leave_main() {
    let both = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" { fields = { note = "text" } }
schema "test.memo/note@2" { fields = { title = "text" } }
"#;
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let memo = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" { fields = { note = "text" } }
"#;
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), memo.as_bytes()], 1).expect("open");
    let id = engine
        .create(&name("test.memo/note@1"), &map(&[("note", text("hello"))]))
        .expect("create");
    let version = engine.plugin_version("test.memo");
    let err = engine.plugin_via_draft(both.as_bytes(), true);
    assert!(err.is_err(), "{err:?}");
    assert_eq!(engine.plugin_version("test.memo"), version);
    let entity = engine.get_entity(id).expect("still the old note");
    assert_eq!(entity["fields"]["note"], "hello");
}

#[test]
fn a_draft_import_replays_together_with_a_later_main_write() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), DIARY.as_bytes()], 1).expect("open");
    let entry = name("test.diary/entry@1");
    let first = engine
        .create(
            &entry,
            &map(&[("title", text("浅草")), ("text", text("早晨"))]),
        )
        .expect("create");
    engine.export_text(&dir).expect("export");
    let path = dir
        .join("test.diary")
        .join("entry")
        .join(format!("{first}.md"));
    let written = std::fs::read_to_string(&path).expect("file");
    std::fs::write(&path, written.replace("早晨", "傍晚")).expect("edit");

    let draft = engine.open_draft().expect("draft");
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: false,
                root: Some(synap_store::Volume::draft_root_name(&draft)),
                allow_empty: false,
            },
        )
        .expect("import into the draft");
    assert_eq!(report.updated, 1, "{report:?}");
    let steps = engine.volume().draft_steps(&draft).expect("steps");
    assert_eq!(steps.len(), 1, "import is one replayable step");
    assert_eq!(steps[0].tool, "import");

    // main 在草稿打开后写了一个不相关的实体。
    let other = engine
        .create(
            &entry,
            &map(&[("title", text("旁边")), ("text", text("正文"))]),
        )
        .expect("unrelated main write");

    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Applied => {}
        other => panic!("import must replay cleanly: {other:?}"),
    }
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    assert_eq!(
        view.heads(&other).expect("heads").len(),
        1,
        "the unrelated main write survives"
    );
    let heads = view.heads(&first).expect("heads");
    assert_eq!(heads.len(), 1, "the import continues the history");
    let block = view.block(&heads[0]).expect("block").expect("head");
    let payload = CanonicalValue::decode(&block.payload).expect("payload");
    assert!(format!("{payload:?}").contains("傍晚"), "{payload:?}");
    drop(view);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn synced_incompatible_definitions_are_rejected_without_partial_defs() {
    let left_file = TempFile::new();
    let right_file = TempFile::new();
    let left_created = Volume::create(&left_file.0, MasterCustody::Embedded).expect("create left");
    let mut right_created =
        Volume::create(&right_file.0, MasterCustody::Embedded).expect("create right");
    let exported = left_created
        .volume
        .export_content_key(&right_created.volume.device_id())
        .expect("export key");
    right_created
        .volume
        .install_content_key(
            &right_created.master,
            &left_created.volume.device_id(),
            &exported,
        )
        .expect("install key");

    let memo = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" { fields = { note = "text" } }
"#;
    let broken = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" { fields = { title = "text" } }
"#;
    let mut left = Engine::open(
        left_created.volume,
        &[STDLIB.as_bytes(), memo.as_bytes()],
        1,
    )
    .expect("open left");
    let id = left
        .create(&name("test.memo/note@1"), &map(&[("note", text("hello"))]))
        .expect("create");
    let version = left.plugin_version("test.memo");
    let root = left.volume().root(MAIN_ROOT).expect("root");

    // 右端空库先装下这份定义（没有旧定义，同号结构变化不会被拒），再作为对端发帧。
    let right = Engine::open(
        right_created.volume,
        &[STDLIB.as_bytes(), broken.as_bytes()],
        2,
    )
    .expect("open right");
    let ids = right.volume().blockset_ids().expect("ids");
    let frames = right.volume().sync_frames(&ids).expect("frames");
    assert!(!frames.is_empty());

    let error = left
        .ingest_sync_frames(&frames)
        .expect_err("incompatible definitions are rejected");
    assert!(error.to_string().contains("incompatible"), "{error}");
    // 整批拒绝：main 的根、定义和已有数据都不动。
    assert_eq!(left.volume().root(MAIN_ROOT).expect("root"), root);
    assert_eq!(left.plugin_version("test.memo"), version);
    let entity = left.get_entity(id).expect("still readable");
    assert_eq!(entity["fields"]["note"], "hello");
}

// ---- 破坏性导入要求输入完整 ------------------------------------------------

fn diary_engine() -> (TempFile, Engine) {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), DIARY.as_bytes()], 1).expect("open");
    (file, engine)
}

fn create_entry(engine: &mut Engine, title: &str, body: &str) -> EntityId {
    engine
        .create(
            &name("test.diary/entry@1"),
            &map(&[("title", text(title)), ("text", text(body))]),
        )
        .expect("create")
}

/// 导出两份日记，返回目录；目录里的文件就是完整输入。
fn seeded() -> (TempFile, Engine, Vec<EntityId>, PathBuf) {
    let (file, mut engine) = diary_engine();
    let ids = vec![
        create_entry(&mut engine, "浅草", "早晨"),
        create_entry(&mut engine, "第二天", "傍晚"),
    ];
    let dir = temp_dir();
    engine.export_text(&dir).expect("export");
    (file, engine, ids, dir)
}

fn entry_path(dir: &Path, id: EntityId) -> PathBuf {
    dir.join("test.diary")
        .join("entry")
        .join(format!("{id}.md"))
}

struct Snapshot {
    root: String,
    heads: Vec<BlockHash>,
    drafts: Vec<String>,
}

fn snapshot(engine: &Engine) -> Snapshot {
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let root = view.root().hex();
    let mut heads = Vec::new();
    for entity in view.entities().expect("entities") {
        heads.extend(view.heads(&entity).expect("heads"));
    }
    heads.sort();
    drop(view);
    Snapshot {
        root,
        heads,
        drafts: engine.list_drafts().expect("drafts"),
    }
}

fn assert_untouched(engine: &Engine, before: &Snapshot) {
    let after = snapshot(engine);
    assert_eq!(after.root, before.root, "main root changed");
    assert_eq!(after.heads, before.heads, "entity heads changed");
    assert_eq!(after.drafts, before.drafts, "drafts changed");
}

#[test]
fn destructive_import_refuses_missing_empty_unreadable_broken_and_duplicate_input() {
    use synap_runtime::ImportOptions;
    let (_file, mut engine, ids, exported) = seeded();
    // 用户已经开着一份草稿：这些被拒绝的导入不能把草稿列表也算乱。
    engine.open_draft().expect("existing draft");
    let before = snapshot(&engine);

    let empty = temp_dir();
    std::fs::create_dir_all(&empty).unwrap();

    let unreadable = temp_dir();
    engine.export_text(&unreadable).unwrap();
    std::fs::write(unreadable.join("x.md"), [0xff, 0xfe, 0x00]).unwrap();

    let broken = temp_dir();
    engine.export_text(&broken).unwrap();
    std::fs::write(broken.join("broken.md"), "no frontmatter").unwrap();

    let duplicate = temp_dir();
    engine.export_text(&duplicate).unwrap();
    let first = entry_path(&duplicate, ids[0]);
    std::fs::copy(&first, duplicate.join("copy.md")).unwrap();

    let missing = exported.join("does-not-exist");
    let error = engine
        .import_text(
            &missing,
            ImportOptions {
                delete_missing: true,
                ..ImportOptions::default()
            },
        )
        .expect_err("a missing directory must be refused");
    assert!(matches!(error, EngineError::Io(_)), "{error}");

    for dir in [&empty, &unreadable, &broken, &duplicate] {
        let error = engine
            .import_text(
                dir,
                ImportOptions {
                    delete_missing: true,
                    ..ImportOptions::default()
                },
            )
            .unwrap_err();
        assert!(
            matches!(error, EngineError::ImportRefused(_)),
            "{}: {error}",
            dir.display()
        );
        assert_untouched(&engine, &before);
        assert_eq!(engine.get_entity(ids[0]).unwrap()["deleted"], false);
    }
    let _ = std::fs::remove_dir_all(&empty);
    let _ = std::fs::remove_dir_all(&unreadable);
    let _ = std::fs::remove_dir_all(&broken);
    let _ = std::fs::remove_dir_all(&duplicate);
    let _ = std::fs::remove_dir_all(&exported);
}

#[test]
fn destructive_import_tombstones_only_missing_objects_and_only_once() {
    use synap_runtime::ImportOptions;
    let (_file, mut engine, ids, dir) = seeded();
    let before = block_count(&engine);

    // 完整输入原样导入：一个块都不写。
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                ..ImportOptions::default()
            },
        )
        .expect("complete input");
    assert_eq!(report.writes(), 0, "{report:?}");
    assert_eq!(block_count(&engine), before);

    // 删掉一个文件：只有确实缺席的对象拿到 Tombstone。
    std::fs::remove_file(entry_path(&dir, ids[1])).unwrap();
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                ..ImportOptions::default()
            },
        )
        .expect("one missing entity");
    assert_eq!(
        (
            report.unchanged,
            report.updated,
            report.created,
            report.deleted
        ),
        (1, 0, 0, 1),
        "{report:?}"
    );
    assert_eq!(block_count(&engine), before + 1);
    assert_eq!(engine.get_entity(ids[1]).unwrap()["deleted"], true);

    // 再导入一次：已经 Tombstone 的对象不再写块。
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                ..ImportOptions::default()
            },
        )
        .expect("repeated import");
    assert_eq!(report.writes(), 0, "{report:?}");
    assert_eq!(block_count(&engine), before + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clearing_an_empty_directory_needs_explicit_confirmation() {
    use synap_runtime::ImportOptions;
    let (_file, mut engine, ids, dir) = seeded();
    for id in &ids {
        std::fs::remove_file(entry_path(&dir, *id)).unwrap();
    }
    let before = snapshot(&engine);

    let error = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                ..ImportOptions::default()
            },
        )
        .unwrap_err();
    assert!(matches!(error, EngineError::ImportRefused(_)), "{error}");
    assert_untouched(&engine, &before);

    // 明确确认后才清空。
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                allow_empty: true,
                ..ImportOptions::default()
            },
        )
        .expect("confirmed empty import");
    assert_eq!(report.deleted, 2, "{report:?}");
    for id in &ids {
        assert_eq!(engine.get_entity(*id).unwrap()["deleted"], true);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn applying_a_plan_does_not_rescan_the_directory() {
    use synap_runtime::ImportOptions;
    let (_file, mut engine, ids, dir) = seeded();
    let path = entry_path(&dir, ids[0]);
    let original = std::fs::read_to_string(&path).expect("file");
    std::fs::write(&path, original.replace("早晨", "计划时")).unwrap();

    let plan = engine
        .plan_import(&dir, &ImportOptions::default())
        .expect("plan");
    assert_eq!(plan.writes(), 1, "{:?}", plan.report());

    // 计划之后目录又变了：提交必须还是计划里那一份，不能第二次扫描。
    std::fs::write(&path, original.replace("早晨", "计划后")).unwrap();
    let report = engine.apply_import_plan(plan).expect("apply");
    assert_eq!(report.updated, 1, "{report:?}");
    let fields = engine.get_entity(ids[0]).unwrap()["fields"].clone();
    assert_eq!(fields["body"], "计划时", "{fields}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extension_impls_are_read_only() {
    let extension = r#"
plugin "test.ext.write" { api = 1 }
impl "std/Titled@1" {
  schema = "test.notes/note@1",
  extract = function(r) return { title = r.title } end,
  set_title = function(r, a) r.title = a.title; return r end,
}
"#;
    let error = Registry::load([STDLIB.as_bytes(), NOTES.as_bytes(), extension.as_bytes()])
        .expect_err("extension impls are read-only");
    let message = error.to_string();
    assert!(message.contains("read-only"), "{message}");
}

const BOUND_V1: &str = r#"
plugin "test.bound" { api = 1 }
schema "test.bound/item" {
  compose = { title = "std/Title@1" },
}
projection "test.bound/titles" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { title = t.Titled.title } end,
  index = true,
}
"#;

// 同一个插件的新版本：Schema 不变，投影多算一列。两份草稿各用一份候选定义。
const BOUND_V2: &str = r#"
plugin "test.bound" { api = 1 }
schema "test.bound/item" {
  compose = { title = "std/Title@1" },
}
projection "test.bound/titles" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { title = t.Titled.title, upper = string.upper(t.Titled.title) } end,
  index = true,
}
"#;

// 和 `test.bound` 抢同一个 Schema 名：候选注册表建不起来，提交必须整个拒绝。
const BOUND_CLASH: &str = r#"
plugin "test.bound.clash" { api = 1 }
schema "test.bound/item" {
  compose = { title = "std/Title@1" },
}
"#;

fn rows_at(engine: &Engine, root: &str, projection: &str) -> Vec<serde_json::Value> {
    let body = serde_json::json!({ "queries": { "q": { "projection": projection } } });
    read_group_at(engine, &body, root).expect("read group")["results"]["q"]["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|row| row["value"].clone())
        .collect()
}

fn write_bound_item(dir: &Path, id: EntityId, title: &str) -> PathBuf {
    let dir = dir.join("test.bound").join("item");
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join(format!("{id}.md"));
    std::fs::write(
        &path,
        format!(
            "---\n{{\"id\": \"{id}\", \"schema\": \"test.bound/item@1\", \"payload\": {{\"title\": {{\"title\": \"{title}\"}}}}}}\n---\n"
        ),
    )
    .expect("file");
    path
}

#[test]
fn two_drafts_index_with_their_own_definitions_and_a_failure_does_not_leak() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(created.volume, &[STDLIB.as_bytes()], 1).expect("open");
    let id = EntityId::new();
    write_bound_item(&dir, id, "draft title");

    let first = engine.open_draft().expect("first draft");
    let first_root = Volume::draft_root_name(&first);
    engine
        .stage_plugin(&first, BOUND_V1.as_bytes())
        .expect("stage v1");
    let second = engine.open_draft().expect("second draft");
    let second_root = Volume::draft_root_name(&second);
    engine
        .stage_plugin(&second, BOUND_V2.as_bytes())
        .expect("stage v2");

    let import = |engine: &mut Engine, draft: &str| {
        engine
            .import_text(
                &dir,
                ImportOptions {
                    delete_missing: false,
                    root: Some(Volume::draft_root_name(draft)),
                    allow_empty: false,
                },
            )
            .expect("import into the draft")
    };
    // 交错：一份草稿写完，另一份再写，然后又回到第一份。
    assert_eq!(import(&mut engine, &first).created, 1);
    assert_eq!(import(&mut engine, &second).created, 1);
    let main_before = engine.volume().root(MAIN_ROOT).expect("main root");

    let first_rows = rows_at(&engine, &first_root, "test.bound/titles");
    assert_eq!(first_rows.len(), 1, "{first_rows:?}");
    assert_eq!(first_rows[0]["title"], "draft title");
    assert!(
        first_rows[0].get("upper").is_none(),
        "the first draft must use v1: {first_rows:?}"
    );
    let second_rows = rows_at(&engine, &second_root, "test.bound/titles");
    assert_eq!(second_rows.len(), 1, "{second_rows:?}");
    assert_eq!(second_rows[0]["upper"], "DRAFT TITLE");

    // 第一份草稿里的候选定义建不起来：整个提交拒绝，不影响第二份和 main。
    let first_root_before = engine.volume().root(&first_root).expect("first root");
    assert!(
        engine.stage_plugin(&first, BOUND_CLASH.as_bytes()).is_err(),
        "a clashing candidate must be rejected"
    );
    assert_eq!(
        engine.volume().root(&first_root).expect("first root"),
        first_root_before
    );
    assert_eq!(
        rows_at(&engine, &first_root, "test.bound/titles"),
        first_rows
    );
    assert_eq!(
        rows_at(&engine, &second_root, "test.bound/titles"),
        second_rows
    );
    assert_eq!(
        engine.volume().root(MAIN_ROOT).expect("main root"),
        main_before
    );

    // 丢掉第一份草稿：第二份的索引和 main 都不变。
    engine
        .discard_draft(&first)
        .expect("discard the first draft");
    assert!(!engine.list_drafts().expect("drafts").contains(&first));
    assert_eq!(
        rows_at(&engine, &second_root, "test.bound/titles"),
        second_rows
    );
    assert_eq!(
        engine.volume().root(MAIN_ROOT).expect("main root"),
        main_before
    );

    // 退回一步：草稿索引回到上一步的树，main 仍不动。
    let titled = TraitId::parse("std/Titled", 1).expect("trait");
    engine
        .write_in_draft(
            &second,
            id,
            &titled,
            "set_title",
            &map(&[("title", text("changed title"))]),
        )
        .expect("write in the second draft");
    let changed = rows_at(&engine, &second_root, "test.bound/titles");
    assert_eq!(changed[0]["title"], "changed title");
    assert_eq!(changed[0]["upper"], "CHANGED TITLE");
    engine.undo_draft(&second, 1).expect("undo");
    assert_eq!(
        rows_at(&engine, &second_root, "test.bound/titles"),
        second_rows
    );
    assert_eq!(
        engine.volume().root(MAIN_ROOT).expect("main root"),
        main_before
    );

    // 发布第二份草稿：main 用它的定义算索引；重开后仍是这个结果。
    match engine.apply_draft(&second, false).expect("apply") {
        synap_runtime::DraftApply::Applied => {}
        other => panic!("fast-forward must apply: {other:?}"),
    }
    let main_rows = rows_at(&engine, MAIN_ROOT, "test.bound/titles");
    assert_eq!(main_rows.len(), 1, "{main_rows:?}");
    assert_eq!(main_rows[0]["upper"], "DRAFT TITLE");

    drop(engine);
    let reopened = Engine::open(
        Volume::open(&file.0, None).expect("reopen volume"),
        &[STDLIB.as_bytes()],
        1,
    )
    .expect("reopen engine");
    let main_rows = rows_at(&reopened, MAIN_ROOT, "test.bound/titles");
    assert_eq!(main_rows.len(), 1, "{main_rows:?}");
    assert_eq!(main_rows[0]["upper"], "DRAFT TITLE");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_interrupted_import_leaves_the_draft_and_main_indexes_untouched() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open");
    let id = EntityId::new();
    let path = write_bound_item(&dir, id, "draft title");
    engine
        .import_text(&dir, ImportOptions::default())
        .expect("seed main");
    let main_rows = rows_at(&engine, MAIN_ROOT, "test.bound/titles");
    assert_eq!(main_rows.len(), 1, "{main_rows:?}");

    let draft = engine.open_draft().expect("draft");
    let root = Volume::draft_root_name(&draft);
    let written = std::fs::read_to_string(&path).expect("file");
    std::fs::write(&path, written.replace("draft title", "draft edit")).expect("edit");
    engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: false,
                root: Some(root.clone()),
                allow_empty: false,
            },
        )
        .expect("import into the draft");
    let draft_rows = rows_at(&engine, &root, "test.bound/titles");
    assert_eq!(draft_rows[0]["title"], "draft edit");
    let draft_root = engine.volume().root(&root).expect("draft root");

    // 同一个草稿里再来一次破坏性导入，但目录里有个坏文件：整份拒绝，根不动。
    std::fs::write(dir.join("broken.md"), "not a record").expect("broken file");
    let error = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: true,
                root: Some(root.clone()),
                allow_empty: false,
            },
        )
        .expect_err("incomplete input must be refused");
    assert!(matches!(error, EngineError::ImportRefused(_)), "{error}");
    assert_eq!(engine.volume().root(&root).expect("draft root"), draft_root);
    assert_eq!(rows_at(&engine, &root, "test.bound/titles"), draft_rows);
    assert_eq!(rows_at(&engine, MAIN_ROOT, "test.bound/titles"), main_rows);

    // 被拒绝之后，这份草稿还能继续提交；main 的索引始终没动。
    engine
        .delete_in_draft(&draft, id)
        .expect("delete in the draft");
    assert!(
        rows_at(&engine, &root, "test.bound/titles").is_empty(),
        "the tombstone removes the draft row"
    );
    assert_eq!(rows_at(&engine, MAIN_ROOT, "test.bound/titles"), main_rows);

    // 计划之后草稿被丢掉：提交必须拒绝，不能在旧路径上新建一个没人管的根。
    let planned = engine.open_draft().expect("draft for the plan");
    let plan = engine
        .plan_import(
            &dir,
            &ImportOptions {
                delete_missing: false,
                root: Some(Volume::draft_root_name(&planned)),
                allow_empty: false,
            },
        )
        .expect("plan");
    engine.discard_draft(&planned).expect("discard");
    assert!(
        engine.apply_import_plan(plan).is_err(),
        "a discarded draft cannot take the import"
    );
    assert!(!engine.list_drafts().expect("drafts").contains(&planned));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_replayed_import_indexes_with_the_candidate_definitions() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open");
    let id = EntityId::new();
    let path = write_bound_item(&dir, id, "draft title");
    engine
        .import_text(&dir, ImportOptions::default())
        .expect("seed main");
    assert!(rows_at(&engine, MAIN_ROOT, "test.bound/titles")[0]
        .get("upper")
        .is_none());

    let draft = engine.open_draft().expect("draft");
    let root = Volume::draft_root_name(&draft);
    engine
        .stage_plugin(&draft, BOUND_V2.as_bytes())
        .expect("stage v2");
    let written = std::fs::read_to_string(&path).expect("file");
    std::fs::write(&path, written.replace("draft title", "updated title")).expect("edit");
    let report = engine
        .import_text(
            &dir,
            ImportOptions {
                delete_missing: false,
                root: Some(root.clone()),
                allow_empty: false,
            },
        )
        .expect("import into the draft");
    assert_eq!(report.updated, 1, "{report:?}");

    // main 在草稿打开后写了另一条：应用走重放，不是快进。
    let other = engine
        .create(&name("test.bound/item@1"), &map(&[("title", text("旁边"))]))
        .expect("unrelated main write");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Applied => {}
        other => panic!("the import must replay cleanly: {other:?}"),
    }

    let rows = rows_at(&engine, MAIN_ROOT, "test.bound/titles");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter().all(|row| row.get("upper").is_some()),
        "the replay must index with v2: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row["title"] == "updated title"),
        "{rows:?}"
    );
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    assert_eq!(
        view.heads(&other).expect("heads").len(),
        1,
        "the unrelated main write survives"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rebuild_projections_repairs_an_index_left_behind_by_a_wrong_driver() {
    use synap_store::{NamespaceWrite, ProjectionDriver, StoreError, World};

    // 一个不维护任何命名空间的驱动：提交时卷会把已有投影树整个摘掉，
    // 模拟旧版本用错定义提交之后那种“块还在、索引空了”的状态。
    struct NoRows;
    impl ProjectionDriver for NoRows {
        fn namespaces(&self) -> std::collections::BTreeSet<synap_core::ProjNamespace> {
            std::collections::BTreeSet::new()
        }

        fn plan(&self, _: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
            Ok(Vec::new())
        }
    }

    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open");
    engine
        .create(
            &name("test.bound/item@1"),
            &map(&[("title", text("draft title"))]),
        )
        .expect("create");
    let before = rows_at(&engine, MAIN_ROOT, "test.bound/titles");
    assert_eq!(before.len(), 1, "{before:?}");

    engine
        .volume()
        .set_driver(Some(std::sync::Arc::new(NoRows)))
        .expect("install the broken driver");
    engine
        .volume()
        .commit(MAIN_ROOT, None, synap_store::CommitBatch::default())
        .expect("drop every namespace");
    assert!(
        rows_at(&engine, MAIN_ROOT, "test.bound/titles").is_empty(),
        "the broken index has no rows"
    );

    // 恢复方式：按当前定义整棵重建；块和实体不动。
    engine
        .rebuild_projections(MAIN_ROOT)
        .expect("rebuild the index");
    let repaired = rows_at(&engine, MAIN_ROOT, "test.bound/titles");
    assert_eq!(repaired.len(), 1, "{repaired:?}");
    assert_eq!(repaired[0]["title"], "draft title");
    let root = engine.volume().root(MAIN_ROOT).expect("root");
    engine
        .rebuild_projections(MAIN_ROOT)
        .expect("a second rebuild is an empty commit");
    assert_eq!(
        engine.volume().root(MAIN_ROOT).expect("root"),
        root,
        "rebuilding a correct index writes no new root"
    );
}

fn replay_root_name(draft: &str) -> String {
    format!(
        "{}{}/{}",
        synap_store::REPLAY_ROOT_PREFIX,
        std::process::id(),
        draft
    )
}

fn draft_still_readable(engine: &Engine, draft: &str, id: EntityId, title: &str) {
    let root = Volume::draft_root_name(draft);
    assert_eq!(
        engine
            .get_entity_at(&root, id)
            .expect("the user's draft must stay readable")["fields"]["title"],
        title
    );
}

#[test]
fn a_failed_replay_keeps_the_draft_and_leaves_no_temp_root() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open");
    let id = EntityId::new();
    write_bound_item(&dir, id, "原来的");
    engine
        .import_text(&dir, ImportOptions::default())
        .expect("seed main");

    let draft = engine.open_draft().expect("draft");
    engine
        .write_in_draft(
            &draft,
            id,
            &TraitId::parse("std/Titled", 1).expect("trait"),
            "set_title",
            &map(&[("title", text("草稿改过"))]),
        )
        .expect("draft write");
    // 注入提交失败：main 删掉了重放要挂上去的实体，这一步的提交必然失败。
    engine.delete(id).expect("main delete");
    let error = engine
        .apply_draft(&draft, true)
        .expect_err("replay must fail");
    assert!(!error.to_string().is_empty());
    assert!(
        engine
            .volume()
            .root(&replay_root_name(&draft))
            .expect("root")
            .is_none(),
        "a failed replay leaves no temporary root behind"
    );
    draft_still_readable(&engine, &draft, id, "草稿改过");
    drop(engine);

    // 重启：草稿还在，可读；遗留的重放根（如果有）归这次打开回收。
    let volume = Volume::open(&file.0, None).expect("reopen");
    let engine =
        Engine::open(volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open again");
    assert!(engine.list_drafts().expect("drafts").contains(&draft));
    draft_still_readable(&engine, &draft, id, "草稿改过");
}

#[test]
fn a_replay_stops_when_its_recorded_read_can_no_longer_be_proven() {
    use synap_runtime::ImportOptions;
    let file = TempFile::new();
    let dir = temp_dir();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let mut engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open");
    let id = EntityId::new();
    write_bound_item(&dir, id, "被读过");
    engine
        .import_text(&dir, ImportOptions::default())
        .expect("seed main");

    let draft = engine.open_draft().expect("draft");
    let root = Volume::draft_root_name(&draft);
    let queries = serde_json::json!({ "q": { "projection": "test.bound/titles" } });
    let body = serde_json::json!({ "queries": queries });
    let before = read_group_at(&engine, &body, &root).expect("draft group read");
    engine
        .note_group(&draft, &queries, &before)
        .expect("record the group read");

    // 注入读取失败：main 换了定义，这条查询当时用的修订已经不在了。
    engine
        .plugin_via_draft(BOUND_V2.as_bytes(), true)
        .expect("replace main definitions");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert!(!entities.is_empty(), "the changed dependency must be named");
        }
        synap_runtime::DraftApply::Applied => {
            panic!("an unprovable read must refuse the replay")
        }
    }
    assert!(
        engine
            .volume()
            .root(&replay_root_name(&draft))
            .expect("root")
            .is_none(),
        "a refused replay leaves no temporary root behind"
    );
    draft_still_readable(&engine, &draft, id, "被读过");
    // 草稿仍按自己的快照回答同一组查询。
    let again = read_group_at(&engine, &body, &root).expect("draft read");
    assert_eq!(again["results"], before["results"]);
}

#[test]
fn a_restart_reclaims_a_replay_root_left_by_a_crash() {
    let file = TempFile::new();
    let created = Volume::create(&file.0, MasterCustody::Embedded).expect("create");
    let engine =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open");
    let name = engine
        .volume()
        .fork_replay_root("crashed")
        .expect("fork a replay root");
    assert!(
        name.starts_with(synap_store::REPLAY_ROOT_PREFIX),
        "the temp root must be recognisable: {name}"
    );
    assert!(engine.volume().root(&name).expect("root").is_some());
    drop(engine);

    let volume = Volume::open(&file.0, None).expect("reopen");
    let engine =
        Engine::open(volume, &[STDLIB.as_bytes(), BOUND_V1.as_bytes()], 1).expect("open again");
    assert!(
        engine.volume().root(&name).expect("root").is_none(),
        "exclusive restart reclaims the leftover replay root"
    );
}
