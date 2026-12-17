use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use synap_core::{BlockHash, CanonicalValue, TraitId};
use synap_runtime::{DraftApply, Engine, ImportOptions, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const COFFEE: &str = r#"
plugin "coffee" { api = 1 }

trait "coffee/Brew@1" {
  read = { ratio = "float", temp_c = "int", note = "text?" },
  write = {
    set_note = { args = { note = "text" }, doc = "改备注" },
  },
}

schema "coffee/brew" {
  fields = { ratio = "float", temp_c = "int", note = "text?" },
  merge = { ratio = "lww", temp_c = "lww", note = "lww" },
  args = { ratio = "float", temp_c = "int?", note = "text?" },
  construct = function(args)
    return { ratio = args.ratio, temp_c = args.temp_c or 92, note = args.note }
  end,
}

impl "coffee/Brew@1" {
  schema = "coffee/brew@1",
  extract = function(r)
    return { ratio = r.ratio, temp_c = r.temp_c, note = r.note }
  end,
  set_note = function(r, a)
    r.note = a.note
    return r
  end,
}

projection "coffee/by_ratio" {
  from = "coffee/Brew@1",
  map = function(t)
    return { t.Brew.ratio }, { ratio = t.Brew.ratio }
  end,
  index = true,
}

view "coffee/brew_card@1" {
  match = { schema = "coffee/brew@1", traits = { "coffee/Brew@1" } },
  slot = "body",
  density = { "row", "card" },
  label = "萃取参数",
  render = ui.col({ gap = "sm" }, {
    ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
  }),
}

view "coffee/brew_rating@1" {
  match = { traits = { "coffee/Brew@1" } },
  slot = "trail",
  density = { "row" },
  render = ui.stars({
    value = ui.get("Brew.ratio"),
    max = 5,
    on_change = ui.call("coffee/Brew@1", "set_note", { note = ui.arg("value") }),
  }),
}
"#;

const COFFEE_V2: &str = r#"
plugin "coffee" { api = 1 }

trait "coffee/Brew@1" {
  read = { ratio = "float", temp_c = "int", note = "text?" },
  write = {
    set_note = { args = { note = "text" }, doc = "改备注" },
  },
}

schema "coffee/brew" {
  fields = { ratio = "float", temp_c = "int", note = "text?" },
  merge = { ratio = "lww", temp_c = "lww", note = "lww" },
  args = { ratio = "float", temp_c = "int?", note = "text?" },
  construct = function(args)
    return { ratio = args.ratio, temp_c = args.temp_c or 92, note = args.note }
  end,
}

impl "coffee/Brew@1" {
  schema = "coffee/brew@1",
  extract = function(r)
    return { ratio = r.ratio, temp_c = r.temp_c, note = r.note }
  end,
  set_note = function(r, a)
    r.note = a.note
    return r
  end,
}

projection "coffee/by_ratio" {
  from = "coffee/Brew@1",
  map = function(t)
    return { t.Brew.ratio }, { ratio = t.Brew.ratio }
  end,
  index = true,
}

view "coffee/brew_card@1" {
  match = { schema = "coffee/brew@1", traits = { "coffee/Brew@1" } },
  slot = "body",
  density = { "row", "card", "page" },
  label = "萃取参数（新）",
  render = ui.col({ gap = "md" }, {
    ui.row({ gap = "sm" }, {
      ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
      ui.text(ui.fmt("{0} °C", ui.get("Brew.temp_c")), { role = "caption" }),
    }),
  }),
  doc = "布局调整属于同一大版本。",
}

view "coffee/brew_rating@1" {
  match = { traits = { "coffee/Brew@1" } },
  slot = "trail",
  density = { "row" },
  render = ui.stars({
    value = ui.get("Brew.ratio"),
    max = 5,
    on_change = ui.call("coffee/Brew@1", "set_note", { note = ui.arg("value") }),
  }),
}
"#;

fn with_view(field: &str) -> String {
    let replacement = match field {
        "density" => "density = { \"card\" },",
        "slot" => "slot = \"meta\",",
        other => panic!("unknown case {other}"),
    };
    let needle = if field == "density" {
        "density = { \"row\", \"card\" },"
    } else {
        "slot = \"body\","
    };
    COFFEE.replacen(needle, replacement, 1)
}

const DRAFTS: &str = r#"
plugin "drafts" { api = 1 }

trait "drafts/Note@1" {
  read = { title = "text" },
}

schema "drafts/note" {
  fields = { title = "text" },
  args = { title = "text" },
  construct = function(args) return { title = args.title } end,
}

impl "drafts/Note@1" {
  schema = "drafts/note@1",
  extract = function(r) return { title = r.title } end,
}

view "drafts/note_card@1" {
  match = { schema = "drafts/note@1", traits = { "drafts/Note@1" } },
  slot = "body",
  density = { "card" },
  render = ui.text(ui.get("Note.title"), { role = "title" }),
}
"#;

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-view-lifecycle-{}-{}",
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

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "synap-view-text-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path
}

fn create(path: &Path) -> Volume {
    Volume::create(path, MasterCustody::Embedded)
        .expect("create volume")
        .volume
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn trait_id(text: &str) -> TraitId {
    let (name, major) = text.rsplit_once('@').expect("@major");
    TraitId::parse(name, major.parse().expect("major")).expect("trait id")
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

/// 一个根上生效的定义：键是 `DefKey` 的显示形式，值是定义块哈希。
fn defs(engine: &Engine, root: &str) -> BTreeMap<String, BlockHash> {
    engine
        .volume()
        .view(root)
        .expect("view")
        .defs()
        .expect("defs")
        .into_iter()
        .map(|(key, hash)| (String::from_utf8(key).expect("utf8 key"), hash))
        .collect()
}

fn view_key(id: &str) -> String {
    format!("view {id}")
}

#[test]
fn changing_one_view_revision_leaves_every_other_definition_alone() {
    let file = TempFile::new();
    let mut engine = Engine::open(
        create(&file.path),
        &[STDLIB.as_bytes(), COFFEE.as_bytes()],
        7,
    )
    .expect("open engine");
    let before = defs(&engine, MAIN_ROOT);

    engine
        .plugin_via_draft(COFFEE_V2.as_bytes(), true)
        .expect("same-major layout change installs");
    let after = defs(&engine, MAIN_ROOT);

    assert_eq!(
        before.len(),
        after.len(),
        "同一批定义身份不变：{before:?} -> {after:?}"
    );
    for (key, hash) in &before {
        if key == &view_key("coffee/brew_card@1") {
            continue;
        }
        assert_eq!(after.get(key), Some(hash), "`{key}` must keep its revision");
    }
    assert_ne!(
        after.get(&view_key("coffee/brew_card@1")),
        before.get(&view_key("coffee/brew_card@1")),
        "the edited view must get a new revision"
    );
    assert_eq!(
        after.get(&view_key("coffee/brew_rating@1")),
        before.get(&view_key("coffee/brew_rating@1")),
        "a sibling view in the same file must keep its revision"
    );
}

#[test]
fn a_narrowing_change_at_the_same_major_is_rejected_and_names_the_view() {
    for (field, expected) in [
        ("density", "removed density `row`"),
        ("slot", "slot changed from `body` to `meta`"),
    ] {
        let file = TempFile::new();
        let mut engine = Engine::open(
            create(&file.path),
            &[STDLIB.as_bytes(), COFFEE.as_bytes()],
            7,
        )
        .expect("open engine");
        let before = defs(&engine, MAIN_ROOT);
        let error = engine
            .plugin_via_draft(with_view(field).as_bytes(), false)
            .expect_err("narrowing the same major must be rejected");
        let message = error.to_string();
        assert!(
            message.contains("view coffee/brew_card@1"),
            "{field}: error must locate the view, got {message}"
        );
        assert!(
            message.contains(expected),
            "{field}: expected `{expected}` in {message}"
        );
        assert_eq!(
            defs(&engine, MAIN_ROOT),
            before,
            "a rejected install changes nothing"
        );
    }
}

#[test]
fn a_draft_sees_its_new_view_and_discarding_erases_it() {
    let file = TempFile::new();
    let mut engine = Engine::open(
        create(&file.path),
        &[STDLIB.as_bytes(), COFFEE.as_bytes()],
        7,
    )
    .expect("open engine");
    let before = defs(&engine, MAIN_ROOT);

    let draft = engine.open_draft().expect("open draft");
    engine
        .stage_plugin(&draft, DRAFTS.as_bytes())
        .expect("stage the draft plugin");
    let root = Volume::draft_root_name(&draft);

    let staged = defs(&engine, &root);
    assert!(
        staged.contains_key(&view_key("drafts/note_card@1")),
        "{staged:?}"
    );
    assert!(staged.contains_key("schema drafts/note@1"), "{staged:?}");
    assert_eq!(
        defs(&engine, MAIN_ROOT),
        before,
        "main must not see the draft"
    );

    let entity = engine
        .create_in_draft(
            &draft,
            &name("drafts/note@1"),
            &map(&[("title", text("草稿"))]),
        )
        .expect("construct in the draft");
    assert!(
        engine.get_entity(entity).is_err(),
        "a draft entity must not exist on main"
    );

    engine.discard_draft(&draft).expect("discard");
    assert!(engine.list_drafts().expect("drafts").is_empty());
    assert_eq!(
        defs(&engine, MAIN_ROOT),
        before,
        "discard leaves no residue"
    );
    assert!(engine.get_entity(entity).is_err());

    let draft = engine.open_draft().expect("open draft");
    engine
        .stage_plugin(&draft, DRAFTS.as_bytes())
        .expect("stage the draft plugin again");
    assert_eq!(
        engine.apply_draft(&draft, true).expect("apply"),
        DraftApply::Applied
    );
    let after = defs(&engine, MAIN_ROOT);
    assert!(
        after.contains_key(&view_key("drafts/note_card@1")),
        "{after:?}"
    );
    assert!(after.contains_key("schema drafts/note@1"), "{after:?}");
}

#[test]
fn removing_a_view_leaves_entities_and_definitions_of_other_kinds_intact() {
    let file = TempFile::new();
    let id = name("coffee/brew_card@1");
    let entity;
    {
        let mut engine = Engine::open(
            create(&file.path),
            &[STDLIB.as_bytes(), COFFEE.as_bytes()],
            7,
        )
        .expect("open engine");
        entity = engine
            .create(
                &name("coffee/brew@1"),
                &map(&[
                    ("ratio", CanonicalValue::Float(15.5)),
                    ("temp_c", CanonicalValue::Int(93)),
                ]),
            )
            .expect("create entity");
        let before = defs(&engine, MAIN_ROOT);

        engine.remove_view(&id).expect("remove the view");
        let after = defs(&engine, MAIN_ROOT);
        assert!(!after.contains_key(&view_key("coffee/brew_card@1")));
        for (key, hash) in &before {
            if key == &view_key("coffee/brew_card@1") {
                continue;
            }
            assert_eq!(after.get(key), Some(hash), "`{key}` must survive removal");
        }
        assert!(
            engine.get_entity(entity).is_ok(),
            "entities do not depend on views"
        );
        engine
            .write(
                entity,
                &trait_id("coffee/Brew@1"),
                "set_note",
                &map(&[("note", text("撤下视图后仍然可写"))]),
            )
            .expect("write after removal");
        let error = engine.remove_view(&id).expect_err("removing twice fails");
        assert!(error.to_string().contains("is not installed"), "{error}");
    }

    // 重开：视图不会被合成回来，实体照常读写。
    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let mut engine = Engine::open(volume, &[STDLIB.as_bytes()], 7).expect("reopen engine");
    let after = defs(&engine, MAIN_ROOT);
    assert!(
        !after.contains_key(&view_key("coffee/brew_card@1")),
        "{after:?}"
    );
    assert!(
        after.contains_key(&view_key("coffee/brew_rating@1")),
        "other views stay installed"
    );
    assert!(engine.get_entity(entity).is_ok());
    engine
        .write(
            entity,
            &trait_id("coffee/Brew@1"),
            "set_note",
            &map(&[("note", text("重开后仍然可写"))]),
        )
        .expect("write after reopen");
}

#[test]
fn export_carries_the_view_and_importing_into_an_empty_library_keeps_its_revision() {
    let file = TempFile::new();
    let dir = temp_dir();
    let mut engine = Engine::open(
        create(&file.path),
        &[STDLIB.as_bytes(), COFFEE.as_bytes()],
        7,
    )
    .expect("open engine");
    engine
        .create(
            &name("coffee/brew@1"),
            &map(&[("ratio", CanonicalValue::Float(16.0))]),
        )
        .expect("create entity");
    let before = defs(&engine, MAIN_ROOT);
    let report = engine.export_text(&dir).expect("export");
    assert!(report.plugins > 0);

    let exported = std::fs::read_to_string(dir.join("plugins").join("coffee.lua"))
        .expect("exported plugin source");
    assert!(
        exported.contains("view \"coffee/brew_card@1\""),
        "export must carry views:\n{exported}"
    );

    let empty = TempFile::new();
    let mut fresh = Engine::open(
        create(&empty.path),
        &[STDLIB.as_bytes(), exported.as_bytes()],
        7,
    )
    .expect("install the exported plugin into an empty library");
    let report = fresh
        .import_text(&dir, ImportOptions::default())
        .expect("import the exported entities");
    assert_eq!(report.created, 1, "{report:?}");
    assert_eq!(
        defs(&fresh, MAIN_ROOT).get(&view_key("coffee/brew_card@1")),
        before.get(&view_key("coffee/brew_card@1")),
        "the view revision must survive export/import"
    );
    assert_eq!(
        defs(&fresh, MAIN_ROOT).get(&view_key("coffee/brew_rating@1")),
        before.get(&view_key("coffee/brew_rating@1"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}
