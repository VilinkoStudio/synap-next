use std::path::PathBuf;

use serde_json::json;
use synap_core::{EntityId, TraitId};
use synap_runtime::{from_json, BatchOp, Engine, EngineError, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const NOTES: &str = r#"
plugin "notes" { api = 1 }
schema "notes/item" {
  compose = { title = "std/Title@1" },
  fields = { listed = "bool" },
  args = { title = "text", listed = "bool?" },
  construct = function(a)
    return { title = a.title, listed = a.listed ~= false }
  end,
}
trait "notes/Page@1" {
  read = { listed = "bool" },
  write = { set_listed = { args = { listed = "bool" } } },
}
impl "notes/Page@1" {
  schema = "notes/item@1",
  extract = function(r) return { listed = r.listed } end,
  set_listed = function(r, a) r.listed = a.listed return r end,
}
"#;

struct File(PathBuf);

impl File {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-protected-{}.redb", EntityId::new())))
    }

    fn engine(&self) -> Engine {
        open(
            Volume::create(&self.0, MasterCustody::Embedded)
                .unwrap()
                .volume,
        )
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("redb.lock"));
    }
}

fn open(volume: Volume) -> Engine {
    Engine::open_with_workers(volume, &[STDLIB.as_bytes(), NOTES.as_bytes()], 0, 1).unwrap()
}

fn create(engine: &mut Engine, title: &str) -> EntityId {
    engine
        .create(
            &VersionedName::parse("notes/item@1").unwrap(),
            &from_json(&json!({"title": title, "listed": true})).unwrap(),
        )
        .unwrap()
}

fn set_title(engine: &mut Engine, id: EntityId, title: &str) {
    engine
        .write(
            id,
            &TraitId::parse("std/Titled", 1).unwrap(),
            "set_title",
            &from_json(&json!({"title": title})).unwrap(),
        )
        .unwrap();
}

fn set_listed(engine: &mut Engine, id: EntityId, listed: bool) {
    engine
        .write(
            id,
            &TraitId::parse("notes/Page", 1).unwrap(),
            "set_listed",
            &from_json(&json!({"listed": listed})).unwrap(),
        )
        .unwrap();
}

#[test]
fn protected_entities_refuse_direct_draft_and_batch_delete_but_allow_edits() {
    let file = File::new();
    let mut engine = file.engine();
    let preset = create(&mut engine, "preset");
    let custom = create(&mut engine, "custom");
    engine.protect_pages([preset]);
    assert_eq!(
        engine.protected_pages().iter().copied().collect::<Vec<_>>(),
        vec![preset]
    );
    let root = engine.volume().root(MAIN_ROOT).unwrap();

    let error = engine.delete(preset).expect_err("direct delete");
    assert!(
        matches!(&error, EngineError::Protected(id) if *id == preset),
        "{error}"
    );
    assert!(error.to_string().contains("protected"), "{error}");
    assert_eq!(engine.volume().root(MAIN_ROOT).unwrap(), root);
    assert_eq!(engine.get_entity(preset).unwrap()["deleted"], false);

    set_title(&mut engine, preset, "renamed");
    set_listed(&mut engine, preset, false);
    assert_eq!(
        engine.get_entity(preset).unwrap()["fields"]["listed"],
        false
    );
    let error = engine.delete(preset).expect_err("delete after rename");
    assert!(
        matches!(&error, EngineError::Protected(id) if *id == preset),
        "{error}"
    );
    set_listed(&mut engine, preset, true);
    let restored = engine.get_entity(preset).unwrap();
    assert_eq!(restored["deleted"], false);
    assert_eq!(restored["fields"]["title"], "renamed");
    assert_eq!(restored["fields"]["listed"], true);

    let draft = engine.open_draft().unwrap();
    let draft_root = Volume::draft_root_name(&draft);
    let error = engine
        .delete_in_draft(&draft, preset)
        .expect_err("draft delete");
    assert!(
        matches!(&error, EngineError::Protected(id) if *id == preset),
        "{error}"
    );
    let view = engine.volume().view(&draft_root).unwrap();
    assert_eq!(
        view.heads(&preset).unwrap().len(),
        1,
        "failed draft delete writes no tombstone head"
    );
    drop(view);
    assert_eq!(
        engine.get_entity_at(&draft_root, preset).unwrap()["deleted"],
        false
    );
    let error = engine
        .batch_in_draft(&draft, vec![BatchOp::Delete { entity: preset }])
        .expect_err("batch delete");
    assert!(error.to_string().contains("protected"), "{error}");

    engine.delete(custom).unwrap();
    assert_eq!(engine.get_entity(custom).unwrap()["deleted"], true);
}

#[test]
fn drafts_recording_protected_deletes_are_refused_on_apply_and_replay() {
    let file = File::new();
    let mut engine = file.engine();
    let replayed = create(&mut engine, "replayed");
    let fast_forward = create(&mut engine, "fast-forward");
    let replay_draft = engine.open_draft().unwrap();
    engine.delete_in_draft(&replay_draft, replayed).unwrap();
    let fast_draft = engine.open_draft().unwrap();
    engine.delete_in_draft(&fast_draft, fast_forward).unwrap();
    engine.protect_pages([replayed, fast_forward]);
    let root = engine.volume().root(MAIN_ROOT).unwrap();

    let error = engine
        .apply_draft(&fast_draft, true)
        .expect_err("fast-forward delete of protected entity");
    assert!(
        matches!(&error, EngineError::Protected(id) if *id == fast_forward),
        "{error}"
    );
    assert_eq!(engine.volume().root(MAIN_ROOT).unwrap(), root);
    assert_eq!(engine.get_entity(fast_forward).unwrap()["deleted"], false);

    create(&mut engine, "moves main");
    let moved = engine.volume().root(MAIN_ROOT).unwrap();
    let error = engine
        .apply_draft(&replay_draft, true)
        .expect_err("replay delete of protected entity");
    assert!(
        matches!(&error, EngineError::Protected(id) if *id == replayed),
        "{error}"
    );
    assert_eq!(engine.volume().root(MAIN_ROOT).unwrap(), moved);
    assert_eq!(engine.get_entity(replayed).unwrap()["deleted"], false);
}
