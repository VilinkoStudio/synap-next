use std::path::PathBuf;

use serde_json::json;
use synap_core::{Block, EntityId, TraitId};
use synap_runtime::{
    from_json, BatchOp, DraftApply, Engine, EngineError, VersionedName, STDLIB, SYS_TIMELINE,
};
use synap_store::{CommitBatch, KeyWindow, MasterCustody, ScanDir, Volume, MAIN_ROOT};

const NOTES: &str = r#"
plugin "notes" { api = 1 }
schema "notes/item" { compose = { title = "std/Title@1" } }
projection "notes/by_title" {
    from = "std/Titled@1",
    map = function(t) return {t.Titled.title}, {id = t.id} end,
    index = true,
}
"#;

struct File(PathBuf);
impl File {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-delete-{}.redb", EntityId::new())))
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

fn create(engine: &mut Engine) -> EntityId {
    engine
        .create(
            &VersionedName::parse("notes/item@1").unwrap(),
            &from_json(&json!({"title":"original"})).unwrap(),
        )
        .unwrap()
}

fn assert_rows(engine: &Engine, root: &str, count: usize) {
    for name in [SYS_TIMELINE, "notes/by_title"] {
        let ns = engine.projection_namespace_at(root, name).unwrap();
        let rows = engine
            .volume()
            .view(root)
            .unwrap()
            .projection_range(&ns, &KeyWindow::All, ScanDir::Forward, None, 10)
            .unwrap()
            .rows;
        assert_eq!(rows.len(), count, "{name} on {root}");
    }
}

fn head(engine: &Engine, id: EntityId) -> Block {
    let view = engine.volume().view(MAIN_ROOT).unwrap();
    let heads = view.heads(&id).unwrap();
    assert_eq!(heads.len(), 1);
    view.block(&heads[0]).unwrap().unwrap()
}

#[test]
fn delete_appends_one_attributed_head_and_retracts_projection_rows() {
    let file = File::new();
    let mut engine = file.engine();
    let id = create(&mut engine);
    let old = head(&engine, id);
    assert_rows(&engine, MAIN_ROOT, 1);

    engine.delete(id).unwrap();
    let dead = head(&engine, id);
    assert!(dead.payload.is_empty());
    assert!(dead.header.is_tombstone);
    assert_eq!(
        dead.header.author,
        Some(*engine.volume().device_id().as_bytes())
    );
    assert_eq!(dead.header.schema_id, old.header.schema_id);
    assert_eq!(dead.header.schema_version, old.header.schema_version);
    assert_eq!(dead.header.parents, vec![old.hash().unwrap()]);
    assert!(dead.header.hlc > old.header.hlc);
    assert_eq!(engine.get_entity(id).unwrap()["deleted"], true);
    assert_rows(&engine, MAIN_ROOT, 0);
    assert!(matches!(engine.delete(id), Err(EngineError::Deleted(found)) if found == id));
    assert!(
        matches!(engine.write(id, &TraitId::parse("std/Titled", 1).unwrap(), "set_title",
        &from_json(&json!({"title":"new"})).unwrap()), Err(EngineError::Deleted(found)) if found == id)
    );
    assert!(matches!(
        engine.delete(EntityId::new()),
        Err(EngineError::EntityNotFound(_))
    ));
    let definition = engine
        .volume()
        .view(MAIN_ROOT)
        .unwrap()
        .entities()
        .unwrap()
        .into_iter()
        .find(|other| head(&engine, *other).header.schema_id.as_str() == "sys/definition")
        .unwrap();
    assert!(matches!(
        engine.delete(definition),
        Err(EngineError::RuntimeDefinition(_))
    ));
}

#[test]
fn draft_delete_undo_and_apply_after_main_moves() {
    let file = File::new();
    let mut engine = file.engine();
    let id = create(&mut engine);
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine.delete_in_draft(&draft, id).unwrap();
    assert_rows(&engine, &root, 0);
    assert_rows(&engine, MAIN_ROOT, 1);
    assert_eq!(engine.get_entity(id).unwrap()["deleted"], false);
    let changes = engine.changeset(&draft, 1).unwrap();
    assert_eq!(changes["steps"], json!([{"tool":"delete","ok":true}]));
    let delta = &changes["entities"];
    assert_eq!(delta["deleted"], 1);
    assert_eq!(delta["sample"][0]["id"], id.to_string());
    assert!(delta["sample"][0]["before"].is_object());
    assert_eq!(
        delta["sample"][0].get("after"),
        Some(&serde_json::Value::Null)
    );
    engine.undo_draft(&draft, 1).unwrap();
    assert_eq!(engine.get_entity_at(&root, id).unwrap()["deleted"], false);
    assert_rows(&engine, &root, 1);
    engine.delete_in_draft(&draft, id).unwrap();
    create(&mut engine);
    assert!(matches!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    ));
    assert_eq!(engine.get_entity(id).unwrap()["deleted"], true);
    assert_rows(&engine, MAIN_ROOT, 1);
}

#[test]
fn forked_entity_rejects_delete_on_main_and_in_draft() {
    let file = File::new();
    let mut engine = file.engine();
    let id = create(&mut engine);
    let mut branch = head(&engine, id);
    branch.header.parents = vec![branch.hash().unwrap()];
    let mut sibling = branch.clone();
    sibling.header.hlc.logical += 1;
    engine
        .volume()
        .commit(
            MAIN_ROOT,
            None,
            CommitBatch::of_blocks(vec![branch, sibling]),
        )
        .unwrap();
    let root = engine.volume().root(MAIN_ROOT).unwrap();
    assert!(matches!(
        engine.delete(id),
        Err(EngineError::MultipleHeads { heads: 2, .. })
    ));
    let draft = engine.open_draft().unwrap();
    assert!(matches!(
        engine.delete_in_draft(&draft, id),
        Err(EngineError::MultipleHeads { heads: 2, .. })
    ));
    assert_eq!(root, engine.volume().root(MAIN_ROOT).unwrap());
    assert_eq!(
        engine.changeset(&draft, 1).unwrap()["steps"][0]["ok"],
        false
    );
}

#[test]
fn batch_delete_rolls_back_undoes_and_replays_as_one_step() {
    let file = File::new();
    let mut engine = file.engine();
    let a = create(&mut engine);
    let b = create(&mut engine);
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    let delete = |entity| BatchOp::Delete { entity };
    engine
        .batch_in_draft(&draft, vec![delete(a), delete(a)])
        .unwrap_err();
    assert_rows(&engine, &root, 2);
    engine
        .batch_in_draft(&draft, vec![delete(a), delete(b)])
        .unwrap();
    assert_eq!(
        engine.changeset(&draft, 1).unwrap()["entities"]["deleted"],
        2
    );
    assert_rows(&engine, &root, 0);
    engine.undo_draft(&draft, 1).unwrap();
    assert_rows(&engine, &root, 2);
    engine
        .batch_in_draft(&draft, vec![delete(a), delete(b)])
        .unwrap();
    create(&mut engine);
    assert!(matches!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    ));
    assert_rows(&engine, MAIN_ROOT, 1);
    for id in [a, b] {
        assert_eq!(engine.get_entity(id).unwrap()["deleted"], true);
    }
}

#[test]
fn changeset_marks_a_batch_that_creates_then_deletes_its_bound_entity() {
    let file = File::new();
    let mut engine = file.engine();
    let draft = engine.open_draft().unwrap();
    let ops = serde_json::from_value(json!([
        {"op":"construct", "schema":"notes/item@1", "args":{"title":"temp"}, "bind":"temp"},
        {"op":"delete", "entity":"temp"},
    ]))
    .unwrap();
    let report = engine.batch_in_draft(&draft, ops).unwrap();
    let id = report["results"][0]["entity"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let changes = engine.changeset(&draft, 1).unwrap();
    assert_eq!(changes["steps"][0]["contains_delete"], true);
    assert_eq!(
        changes["entities"],
        json!({"created":0,"changed":0,"deleted":0,"sample":[]})
    );
    assert_eq!(
        engine
            .get_entity_at(&Volume::draft_root_name(&draft), id)
            .unwrap()["deleted"],
        true
    );
    assert_rows(&engine, &Volume::draft_root_name(&draft), 0);
}

#[test]
fn gc_sync_and_reopen_keep_the_tombstone_even_after_old_frames_return() {
    let left = File::new();
    let right = File::new();
    let mut a = left.engine();
    let mut replica = Volume::create(&right.0, MasterCustody::Embedded).unwrap();
    let key = a
        .volume()
        .export_content_key(&replica.volume.device_id())
        .unwrap();
    replica
        .volume
        .install_content_key(&replica.master, &a.volume().device_id(), &key)
        .unwrap();
    let mut b = open(replica.volume);
    let id = create(&mut a);
    let old_ids = a.volume().blockset_ids().unwrap();
    let old_frames = a.volume().sync_frames(&old_ids).unwrap();
    b.ingest_sync_frames(&old_frames).unwrap();
    assert_rows(&b, MAIN_ROOT, 1);
    a.delete(id).unwrap();
    a.volume().collect_garbage(1).unwrap();
    let ids: Vec<_> = a
        .volume()
        .blockset_ids()
        .unwrap()
        .into_iter()
        .filter(|id| !old_ids.contains(id))
        .collect();
    assert_eq!(ids.len(), 1);
    drop(a);
    let a = open(Volume::open(&left.0, None).unwrap());
    b.ingest_sync_frames(&a.volume().sync_frames(&ids).unwrap())
        .unwrap();
    b.ingest_sync_frames(&old_frames).unwrap();
    assert_eq!(b.get_entity(id).unwrap()["deleted"], true);
    assert_rows(&b, MAIN_ROOT, 0);
    b.volume().collect_garbage(1).unwrap();
    drop(b);
    let b = open(Volume::open(&right.0, None).unwrap());
    assert_eq!(head(&a, id), head(&b, id));
    assert_eq!(
        b.get_entity(id).unwrap()["history"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_rows(&b, MAIN_ROOT, 0);
}
