//! Open records keep canonical values across edits, reopening, and rejected writes.
use serde_json::{json, Value};
use std::path::PathBuf;
use synap_core::{BlockHash, CanonicalValue, EntityId, KeyComponent, KeyScalar, TraitId};
use synap_runtime::{
    from_json, sys_backlinks_namespace, to_json, Engine, EngineError, VersionedName, SEARCH_PLUGIN,
    STDLIB,
};
use synap_store::{KeyWindow, MasterCustody, ScanDir, Volume, MAIN_ROOT};

const PAST_LUA: i64 = (1_i64 << 53) + 1;

struct Vault(PathBuf);
impl Vault {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-record-{}.redb", EntityId::new())))
    }
    fn open(&self) -> Engine {
        let file = Volume::create(&self.0, MasterCustody::Embedded).unwrap();
        let sources = [STDLIB.as_bytes(), SEARCH_PLUGIN.as_bytes()];
        Engine::open_with_workers(file.volume, &sources, 1, 1).unwrap()
    }
}
impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn schema() -> VersionedName {
    VersionedName::parse("std/record@1").unwrap()
}
fn cv(value: &Value) -> CanonicalValue {
    from_json(value).unwrap()
}
fn fields(e: &Engine, id: EntityId) -> CanonicalValue {
    let view = e.volume().view(MAIN_ROOT).unwrap();
    let head = view.heads(&id).unwrap()[0];
    let block = view.block(&head).unwrap().unwrap();
    let payload = CanonicalValue::decode(&block.payload).unwrap();
    CanonicalValue::Map(e.registry().fields(&schema(), &payload).unwrap())
}
fn expect(e: &Engine, id: EntityId, body: &str, attributes: &Value) {
    let CanonicalValue::Map(map) = fields(e, id) else {
        panic!("record payload is not a map");
    };
    let body = Some(CanonicalValue::String(body.into()));
    assert_eq!(map.get("body").cloned(), body, "{map:?}");
    assert_eq!(map.get("attributes"), Some(&cv(attributes)), "{map:?}");
}
fn op(e: &mut Engine, id: EntityId, action: &str, args: Value) -> Result<(), EngineError> {
    let (name, method) = action.split_once('.').unwrap();
    e.write(id, &TraitId::parse(name, 1).unwrap(), method, &cv(&args))
}
fn heads(e: &Engine, id: EntityId) -> Vec<BlockHash> {
    e.volume().view(MAIN_ROOT).unwrap().heads(&id).unwrap()
}
fn seen(e: &Engine, note: EntityId, full: EntityId) {
    let mut ids = Vec::new();
    for row in e.search("quokka", 20).unwrap() {
        ids.push(row["id"].as_str().unwrap().to_owned());
    }
    ids.sort();
    let mut want = [note.to_string(), full.to_string()];
    want.sort();
    assert_eq!(ids, want);
    assert!(e.search("notindexed", 20).unwrap().is_empty());
    let edited = e.search("edited", 20).unwrap();
    assert_eq!(edited.len(), 1);
    assert_eq!(edited[0]["id"], full.to_string());
    let key = KeyScalar::Text(note.to_string());
    let prefix = KeyWindow::Prefix(vec![KeyComponent::asc(key)]);
    let view = e.volume().view(MAIN_ROOT).unwrap();
    let ns = sys_backlinks_namespace();
    let page = view.projection_range(&ns, &prefix, ScanDir::Forward, None, 10);
    let rows = page.unwrap().rows;
    assert_eq!(rows.len(), 1);
    let row = to_json(&CanonicalValue::decode(&rows[0].value).unwrap());
    assert_eq!(row["field"], "attributes.who");
    assert_eq!(row["id"]["$ref"], full.to_string());
    assert_eq!(row["target"]["$ref"], note.to_string());
}

#[test]
fn open_records_round_trip_values_and_reject_bad_writes() {
    let vault = Vault::new();
    let mut e = vault.open();
    let note = e
        .create(&schema(), &cv(&json!({"body": "quokka body"})))
        .unwrap();
    expect(&e, note, "quokka body", &json!({}));
    let bare = e
        .create(&schema(), &cv(&json!({"attributes": {"only": true}})))
        .unwrap();
    expect(&e, bare, "", &json!({"only": true}));

    let mut spec = json!({
        "flag": false, "empty_list": [], "empty_map": {},
        "mix": {"items": [false, {"k": []}, 1, {"$float": "1"}], "note": "nest"},
        "__synap": "literal", "tag": {"__synap": "ref", "id": "literal"},
        "raw": {"$bytes": "00ff"}, "when": {"$hlc": [1_700_000_000_000u64, 3, 9]},
        "who": {"$ref": note.to_string()}, "n": 8, "f": {"$float": "8"},
        "notindexed": "notindexed"
    });
    let args = json!({"body": "searchable quokka", "attributes": spec.clone()});
    let full = e.create(&schema(), &cv(&args)).unwrap();
    expect(&e, full, "searchable quokka", &spec);

    spec["flag"] = Value::Null;
    spec["mix"] = json!(false);
    spec["extra"] = json!("kept");
    spec["n"] = json!({"$float": "8"});
    spec["f"] = json!(8);
    let patch = json!({"values": {
        "flag": null, "mix": false, "extra": "kept", "n": {"$float": "8"}, "f": 8
    }});
    op(&mut e, full, "std/Attributes.patch", patch).unwrap();
    expect(&e, full, "searchable quokka", &spec);

    spec.as_object_mut().unwrap().remove("flag");
    spec.as_object_mut().unwrap().remove("extra");
    op(
        &mut e,
        full,
        "std/Attributes.remove",
        json!({"key": "flag"}),
    )
    .unwrap();
    op(
        &mut e,
        full,
        "std/Attributes.remove",
        json!({"key": "extra"}),
    )
    .unwrap();
    op(
        &mut e,
        full,
        "std/HasText.set_body",
        json!({"body": "edited quokka"}),
    )
    .unwrap();
    expect(&e, full, "edited quokka", &spec);
    seen(&e, note, full);

    let prior = heads(&e, full);
    let bad_attrs = e
        .create(&schema(), &cv(&json!({"attributes": [1]})))
        .unwrap_err();
    let bad_attrs = bad_attrs.to_string();
    assert!(bad_attrs.contains("construct.attributes"), "{bad_attrs}");
    assert!(bad_attrs.contains("map"), "{bad_attrs}");
    let bad_patch = op(&mut e, full, "std/Attributes.patch", json!({"values": [1]}));
    let bad_patch = bad_patch.unwrap_err().to_string();
    assert!(
        bad_patch.contains("patch.values") && bad_patch.contains("map"),
        "{bad_patch}"
    );
    let bad_key = op(&mut e, full, "std/Attributes.remove", json!({"key": 1}));
    assert!(bad_key.unwrap_err().to_string().contains("remove.key"));
    let huge = json!({"values": {"deep": {"n": PAST_LUA}}});
    let bad_int = op(&mut e, full, "std/Attributes.patch", huge).unwrap_err();
    let bad_int = bad_int.to_string();
    assert!(bad_int.contains("values.deep.n"), "{bad_int}");
    assert!(bad_int.contains(&PAST_LUA.to_string()), "{bad_int}");
    assert_eq!(heads(&e, full), prior);
    expect(&e, full, "edited quokka", &spec);

    drop(e);
    let e = Engine::open_with_workers(Volume::open(&vault.0, None).unwrap(), &[], 1, 1).unwrap();
    expect(&e, note, "quokka body", &json!({}));
    expect(&e, bare, "", &json!({"only": true}));
    expect(&e, full, "edited quokka", &spec);
    seen(&e, note, full);
}
