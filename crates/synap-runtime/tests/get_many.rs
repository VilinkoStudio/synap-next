use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::json;
use synap_core::{BlockHash, EntityId, TraitId};
use synap_runtime::{
    from_json, DraftApply, Engine, EngineError, VersionedName, MAX_BATCH_ENTITIES, STDLIB,
};
use synap_store::{MasterCustody, StoreError, Volume, MAIN_ROOT};

struct Vault(PathBuf);

impl Vault {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-get-many-{}.redb", EntityId::new())))
    }

    fn open(&self) -> Engine {
        let created = Volume::create(&self.0, MasterCustody::Embedded).expect("create volume");
        Engine::open_with_workers(created.volume, &[STDLIB.as_bytes()], 7, 1).expect("open engine")
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn record_schema() -> VersionedName {
    VersionedName::parse("std/record@1").expect("record schema")
}

fn record(engine: &mut Engine, body: &str) -> EntityId {
    engine
        .create(
            &record_schema(),
            &from_json(&json!({ "body": body })).expect("record args"),
        )
        .expect("create record")
}

fn patch(engine: &mut Engine, entity: EntityId, values: serde_json::Value) {
    engine
        .write(
            entity,
            &TraitId::parse("std/Attributes", 1).expect("attributes trait"),
            "patch",
            &from_json(&json!({ "values": values })).expect("patch args"),
        )
        .expect("patch attributes");
}

fn head_hashes(engine: &Engine, root: &str, entity: EntityId) -> Vec<BlockHash> {
    engine
        .volume()
        .view(root)
        .expect("view")
        .heads(&entity)
        .expect("heads")
}

#[test]
fn mixed_batch_reads_one_snapshot_and_keeps_order() {
    let vault = Vault::new();
    let mut engine = vault.open();
    let hit = record(&mut engine, "命中");
    let stale = record(&mut engine, "旧文");
    let missing = EntityId::new();
    let hit_heads = head_hashes(&engine, MAIN_ROOT, hit);
    let old_stale = head_hashes(&engine, MAIN_ROOT, stale);

    patch(&mut engine, stale, json!({ "phase": "updated" }));

    let mut current_stale: Vec<String> = head_hashes(&engine, MAIN_ROOT, stale)
        .into_iter()
        .map(|hash| hash.to_string())
        .collect();
    current_stale.sort();

    let mut expected = BTreeMap::new();
    expected.insert(hit, hit_heads.into_iter().collect::<BTreeSet<_>>());
    expected.insert(stale, old_stale.into_iter().collect::<BTreeSet<_>>());

    let result = engine
        .get_many_at(MAIN_ROOT, &[hit, missing, stale, hit], &expected)
        .expect("batch get");
    let snapshot = engine.volume().view(MAIN_ROOT).expect("view").root().hex();
    assert_eq!(result["snapshot"], json!(snapshot));

    let items = result["results"].as_array().expect("results array");
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["id"], json!(hit.to_string()));
    assert_eq!(items[0]["status"], "ok");
    assert_eq!(
        items[0]["entity"],
        engine.get_entity_at(MAIN_ROOT, hit).expect("single get")
    );
    assert_eq!(items[1]["id"], json!(missing.to_string()));
    assert_eq!(items[1]["status"], "missing");
    assert!(items[1].get("entity").is_none());
    assert_eq!(items[2]["id"], json!(stale.to_string()));
    assert_eq!(items[2]["status"], "changed");
    assert!(items[2].get("entity").is_none());
    let mut changed = items[2]["heads"]
        .as_array()
        .expect("changed heads")
        .iter()
        .map(|head| head.as_str().expect("hex head").to_owned())
        .collect::<Vec<_>>();
    changed.sort();
    assert_eq!(changed, current_stale);
    assert!(!items[2].to_string().contains("旧文"));
    assert!(!items[2].to_string().contains("updated"));
    assert_eq!(items[3]["id"], json!(hit.to_string()));
    assert_eq!(items[3]["status"], "ok");
}

#[test]
fn draft_batch_is_scoped_and_records_read_dependencies() {
    let vault = Vault::new();
    let mut engine = vault.open();
    let existing = record(&mut engine, "原有");
    let draft = engine.open_draft().expect("open draft");
    let draft_root = Volume::draft_root_name(&draft);
    let draft_only = engine
        .create_in_draft(
            &draft,
            &record_schema(),
            &from_json(&json!({ "body": "仅草稿" })).expect("draft args"),
        )
        .expect("create in draft");

    let empty = BTreeMap::new();
    let on_main = engine
        .get_many_at(MAIN_ROOT, &[draft_only, existing], &empty)
        .expect("main batch");
    assert_eq!(on_main["results"][0]["status"], "missing");
    assert_eq!(on_main["results"][1]["status"], "ok");

    let staged = engine
        .get_many_at(&draft_root, &[draft_only, existing], &empty)
        .expect("draft batch");
    assert_eq!(staged["results"][0]["status"], "ok");
    assert_eq!(staged["results"][0]["entity"]["fields"]["body"], "仅草稿");
    assert_eq!(
        staged["results"][1]["entity"],
        engine
            .get_entity_at(&draft_root, existing)
            .expect("single draft get")
    );
    let draft_snapshot = engine
        .volume()
        .view(&draft_root)
        .expect("draft view")
        .root()
        .hex();
    assert_eq!(staged["snapshot"], json!(draft_snapshot));
    assert_ne!(staged["snapshot"], on_main["snapshot"]);

    let missing_draft = engine.get_many_at("draft/missing", &[existing], &empty);
    assert!(
        matches!(
            missing_draft,
            Err(EngineError::Store(StoreError::DraftMissing(_)))
        ),
        "{missing_draft:?}"
    );

    engine
        .note_read_many(&draft, &[existing])
        .expect("record batch read");
    patch(&mut engine, existing, json!({ "moved": true }));
    match engine.apply_draft(&draft, true).expect("apply") {
        DraftApply::Warning { entities } => {
            assert_eq!(entities, vec![existing.to_string()]);
        }
        DraftApply::Applied => panic!("a batch read dependency must refuse replay"),
    }
}

#[test]
fn batch_get_enforces_entity_and_byte_limits() {
    let vault = Vault::new();
    let mut engine = vault.open();
    let none = BTreeMap::new();

    assert!(matches!(
        engine.get_many_at(MAIN_ROOT, &[], &none),
        Err(EngineError::InvalidInput(_))
    ));
    let too_many: Vec<EntityId> = (0..=MAX_BATCH_ENTITIES).map(|_| EntityId::new()).collect();
    assert!(matches!(
        engine.get_many_at(MAIN_ROOT, &too_many, &none),
        Err(EngineError::TooLarge(_))
    ));

    let body = "x".repeat(33_000);
    let big: Vec<EntityId> = (0..MAX_BATCH_ENTITIES)
        .map(|_| record(&mut engine, &body))
        .collect();
    let error = engine
        .get_many_at(MAIN_ROOT, &big, &none)
        .expect_err("oversized batch result must fail");
    assert!(matches!(error, EngineError::TooLarge(_)), "{error}");
}
