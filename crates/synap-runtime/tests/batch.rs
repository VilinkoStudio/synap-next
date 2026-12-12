use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use synap_runtime::{BatchOp, Engine, STDLIB};
use synap_store::{MasterCustody, Volume, MAIN_ROOT};

const BATCH_PLUGIN: &str = r#"
plugin "test.batch" { api = 1 }

schema "test.batch/note" {
  compose = { title = "std/Title@1", body = "std/Text@1" },
  args = { title = "text" },
  construct = function(args, ctx)
    return { title = args.title, body = "" }
  end,
}

schema "test.batch/link" {
  compose = { title = "std/Title@1" },
  fields = { target = "ref" },
  args = { title = "text", target = "text" },
  construct = function(args, ctx)
    return { title = args.title, target = synap.ref(args.target) }
  end,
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
            "synap-batch-{}-{}",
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
    Engine::open_with_workers(
        created.volume,
        &[STDLIB.as_bytes(), BATCH_PLUGIN.as_bytes()],
        7,
        1,
    )
    .expect("open engine")
}

fn name(text: &str) -> synap_runtime::VersionedName {
    synap_runtime::VersionedName::parse(text).expect("versioned name")
}

fn construct(schema: &str, args: serde_json::Value, bind: Option<&str>) -> BatchOp {
    BatchOp::Construct {
        schema: schema.into(),
        args,
        bind: bind.map(str::to_owned),
    }
}

fn trait_id(text: &str) -> synap_core::TraitId {
    let (name, major) = text.rsplit_once('@').expect("@major");
    synap_core::TraitId::parse(name, major.parse().expect("major")).expect("trait id")
}

fn call(entity: &str, trait_id: &str, method: &str, args: serde_json::Value) -> BatchOp {
    BatchOp::Call {
        entity: entity.into(),
        trait_id: trait_id.into(),
        method: method.into(),
        args,
    }
}

#[test]
fn batch_creates_linked_entities_as_one_step_then_undo_removes_all() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();

    let report = engine
        .batch_in_draft(
            &draft,
            vec![
                construct(
                    "test.batch/note@1",
                    json!({ "title": "note" }),
                    Some("n"),
                ),
                construct(
                    "test.batch/link@1",
                    json!({ "title": "link", "target": { "$batch": "n" } }),
                    None,
                ),
            ],
        )
        .unwrap();
    let results = report["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{report}");
    let note = results[0]["entity"].as_str().unwrap().to_owned();
    let link = results[1]["entity"].as_str().unwrap().to_owned();
    assert_ne!(note, link);

    // 都在草稿里，不在 main 里。
    let draft_root = Volume::draft_root_name(&draft);
    let view = engine.volume().view(&draft_root).unwrap();
    assert_eq!(view.heads(&note.parse().unwrap()).unwrap().len(), 1);
    assert_eq!(view.heads(&link.parse().unwrap()).unwrap().len(), 1);
    drop(view);
    let main = engine.volume().view(MAIN_ROOT).unwrap();
    assert!(main.heads(&note.parse().unwrap()).unwrap().is_empty());
    drop(main);

    // 整批只记一步，undo 一步全部撤掉。
    let changes = engine.changeset(&draft, 5).unwrap();
    let steps = changes["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{changes}");
    assert_eq!(steps[0]["tool"], "batch");
    engine.undo_draft(&draft, 1).unwrap();
    let view = engine.volume().view(&draft_root).unwrap();
    assert!(view.heads(&note.parse().unwrap()).unwrap().is_empty());
    assert!(view.heads(&link.parse().unwrap()).unwrap().is_empty());
    drop(view);

    // 重做一批，main 动过也能带着同样的 id 应用。
    let report = engine
        .batch_in_draft(
            &draft,
            vec![
                construct(
                    "test.batch/note@1",
                    json!({ "title": "note" }),
                    Some("n"),
                ),
                construct(
                    "test.batch/link@1",
                    json!({ "title": "link", "target": { "$batch": "n" } }),
                    None,
                ),
            ],
        )
        .unwrap();
    let note = report["results"][0]["entity"].as_str().unwrap().to_owned();
    let side_args = synap_runtime::from_json(&json!({ "title": "side" })).unwrap();
    let other = engine.create(&name("test.batch/note@1"), &side_args).unwrap();
    assert!(matches!(
        engine.apply_draft(&draft, true).unwrap(),
        synap_runtime::DraftApply::Applied
    ));
    let main = engine.volume().view(MAIN_ROOT).unwrap();
    assert_eq!(main.heads(&note.parse().unwrap()).unwrap().len(), 1);
    assert_eq!(main.heads(&other).unwrap().len(), 1);
    drop(main);
    // 引用落到了同一批的新实体上。
    let link_id = link_parse(&report);
    let doc = engine
        .get_entity_at(MAIN_ROOT, link_id)
        .unwrap();
    assert_eq!(doc["fields"]["title"], "link", "{doc}");
    assert_eq!(doc["fields"]["target"]["$ref"].as_str().unwrap(), note, "{doc}");
}

fn link_parse(report: &serde_json::Value) -> synap_core::EntityId {
    report["results"][1]["entity"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn batch_call_reads_and_writes_within_the_batch() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let report = engine
        .batch_in_draft(
            &draft,
            vec![
                construct(
                    "test.batch/link@1",
                    json!({ "title": "t", "target": { "$batch": "missing" } }),
                    Some("first"),
                ),
            ],
        )
        .unwrap_err();
    assert!(report.to_string().contains("batch op 0"), "{report}");

    // 失败不写块：库的块集合根没动，草稿里也没有新实体。
    let report = engine
        .batch_in_draft(
            &draft,
            vec![
                construct(
                    "test.batch/note@1",
                    json!({ "title": "n" }),
                    Some("n"),
                ),
                call(
                    "n",
                    "std/HasText@1",
                    "set_body",
                    json!({ "body": "edited" }),
                ),
                call(
                    "n",
                    "std/HasText@1",
                    "set_body",
                    json!({ "body": "edited again" }),
                ),
            ],
        )
        .unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 3);
    let note = report["results"][0]["entity"].as_str().unwrap().to_owned();
    let root = Volume::draft_root_name(&draft);
    let doc = engine
        .get_entity_at(&root, note.parse().unwrap())
        .unwrap();
    assert_eq!(doc["fields"]["body"], "edited again", "{doc}");
    // 含 call 的整批也能重放：main 动过后带着同样的 id 应用。
    let side_args = synap_runtime::from_json(&json!({ "title": "side" })).unwrap();
    let other = engine
        .create(&name("test.batch/note@1"), &side_args)
        .unwrap();
    assert!(matches!(
        engine.apply_draft(&draft, true).unwrap(),
        synap_runtime::DraftApply::Applied
    ));
    let main = engine.volume().view(MAIN_ROOT).unwrap();
    assert_eq!(main.heads(&note.parse().unwrap()).unwrap().len(), 1);
    assert_eq!(main.heads(&other).unwrap().len(), 1);
    drop(main);
    let doc = engine
        .get_entity_at(MAIN_ROOT, note.parse().unwrap())
        .unwrap();
    assert_eq!(doc["fields"]["body"], "edited again", "{doc}");
}

#[test]
fn batch_apply_warns_when_main_touched_the_same_entity() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let side_args = synap_runtime::from_json(&json!({ "title": "base" })).unwrap();
    let base = engine
        .create(&name("test.batch/note@1"), &side_args)
        .unwrap();
    let draft = engine.open_draft().unwrap();
    engine
        .batch_in_draft(
            &draft,
            vec![call(
                &base.to_string(),
                "std/HasText@1",
                "set_body",
                json!({ "body": "draft edit" }),
            )],
        )
        .unwrap();
    let main_args = synap_runtime::from_json(&json!({ "body": "main edit" })).unwrap();
    engine
        .write(base, &trait_id("std/HasText@1"), "set_body", &main_args)
        .unwrap();
    match engine.apply_draft(&draft, true).unwrap() {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(entities, vec![base.to_string()]);
        }
        synap_runtime::DraftApply::Applied => panic!("should warn"),
    }
}

#[test]
fn batch_accepts_limit_ops() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let many = (0..256)
        .map(|i| construct("test.batch/note@1", json!({ "title": format!("n{i}") }), None))
        .collect::<Vec<_>>();
    let report = engine.batch_in_draft(&draft, many).unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 256);
}
#[test]
fn batch_failure_leaves_no_partial_results() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let before = engine.volume().blockset_root().unwrap();
    let draft = engine.open_draft().unwrap();
    let err = engine
        .batch_in_draft(
            &draft,
            vec![
                construct(
                    "test.batch/note@1",
                    json!({ "title": "half" }),
                    Some("n"),
                ),
                call(
                    "00000000-0000-7000-0000-000000000000",
                    "std/HasText@1",
                    "set_body",
                    json!({ "body": "x" }),
                ),
            ],
        )
        .unwrap_err();
    assert!(err.to_string().contains("batch op 1"), "{err}");
    assert_eq!(engine.volume().blockset_root().unwrap(), before);
    // 失败只记一步失败日志，根不动。
    let changes = engine.changeset(&draft, 5).unwrap();
    let steps = changes["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{changes}");
    assert_eq!(steps[0]["tool"], "batch");
    assert_eq!(steps[0]["ok"], false);
    assert_eq!(changes["entities"]["created"], 0);
}

#[test]
fn batch_rejects_bad_shapes() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();

    let err = engine.batch_in_draft(&draft, vec![]).unwrap_err();
    assert!(err.to_string().contains("at least one op"), "{err}");

    let err = engine
        .batch_in_draft(
            &draft,
            vec![serde_json::from_value(json!({"op":"drop"})).unwrap()],
        )
        .unwrap_err();
    assert!(err.to_string().contains("batch op 0"), "{err}");

    let err = engine
        .batch_in_draft(
            &draft,
            vec![
                construct("test.batch/note@1", json!({ "title": "a" }), Some("n")),
                construct("test.batch/note@1", json!({ "title": "b" }), Some("n")),
            ],
        )
        .unwrap_err();
    assert!(err.to_string().contains("duplicate bind name"), "{err}");

    let err = engine
        .batch_in_draft(
            &draft,
            vec![call("later", "std/HasText@1", "set_body", json!({ "body": "x" }))],
        )
        .unwrap_err();
    assert!(err.to_string().contains("batch op 0"), "{err}");

    let many = (0..257)
        .map(|i| construct("test.batch/note@1", json!({ "title": i }), None))
        .collect::<Vec<_>>();
    let err = engine.batch_in_draft(&draft, many).unwrap_err();
    assert!(err.to_string().contains("limit"), "{err}");
}

// ---- 旧版本实体的可写检查（T12） ------------------------------------------

const LEGACY_V1: &str = r#"
plugin "test.batchlegacy" { api = 1 }
trait "test.batchlegacy/Mark@1" {
  read = { note = "text" },
  write = { set_note = { args = { note = "text" } } },
}
schema "test.batchlegacy/note" {
  fields = { note = "text" },
  args = { note = "text" },
  construct = function(args) return { note = args.note } end,
}
impl "test.batchlegacy/Mark@1" {
  schema = "test.batchlegacy/note@1",
  extract = function(r) return { note = r.note } end,
  set_note = function(r, a) r.note = a.note; return r end,
}
"#;

/// 字段与 v1 兼容，但 `upgrade` 拒绝 `note == "skip"`。
const LEGACY_V2: &str = r#"
plugin "test.batchlegacy" { api = 1 }
trait "test.batchlegacy/Mark@1" {
  read = { note = "text" },
  write = { set_note = { args = { note = "text" } } },
}
schema "test.batchlegacy/note@2" {
  fields = { note = "text", extra = "text?" },
  upgrade = function(r)
    if r.note == "skip" then return nil end
    return { note = r.note, extra = "upgraded" }
  end,
}
impl "test.batchlegacy/Mark@1" {
  schema = "test.batchlegacy/note@2",
  extract = function(r) return { note = r.note } end,
  set_note = function(r, a) r.note = a.note; return r end,
}
"#;

fn head_hash(engine: &Engine, entity: synap_core::EntityId) -> synap_core::BlockHash {
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let heads = view.heads(&entity).expect("heads");
    assert_eq!(heads.len(), 1, "{heads:?}");
    heads[0]
}

#[test]
fn batch_cannot_write_a_record_its_upgrade_rejects() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open_with_workers(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V1.as_bytes()],
        7,
        1,
    )
    .expect("open v1");
    let note = synap_runtime::VersionedName::parse("test.batchlegacy/note@1").unwrap();
    let bad = v1
        .create(
            &note,
            &synap_runtime::from_json(&json!({ "note": "skip" })).unwrap(),
        )
        .expect("bad");
    let before = head_hash(&v1, bad);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v2 = Engine::open_with_workers(
        volume,
        &[STDLIB.as_bytes(), LEGACY_V2.as_bytes()],
        7,
        1,
    )
    .expect("open v2");
    let draft = v2.open_draft().expect("draft");
    let root_before = v2.volume().draft_record(&draft).expect("record");
    let error = v2
        .batch_in_draft(
            &draft,
            vec![call(
                &bad.to_string(),
                "test.batchlegacy/Mark@1",
                "set_note",
                json!({ "note": "changed" }),
            )],
        )
        .expect_err("batch must refuse a stale record");
    assert!(error.to_string().contains("migration"), "{error}");
    // 整批拒绝：草稿根与 main 的 head 都没动，只记了一步失败日志。
    assert_eq!(v2.volume().draft_record(&draft).unwrap(), root_before);
    assert_eq!(head_hash(&v2, bad), before);
    let changes = v2.changeset(&draft, 5).expect("changeset");
    let steps = changes["steps"].as_array().expect("steps");
    assert_eq!(steps.len(), 1, "{changes}");
    assert_eq!(steps[0]["ok"], false);
}
