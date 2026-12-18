use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use synap_core::CanonicalValue;
use synap_runtime::{read_group, Engine, VersionedName, STDLIB, SYS_TIMELINE};
use synap_store::{MasterCustody, Volume};

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-sys-timeline-{}-{}.redb",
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

#[test]
fn fresh_empty_vault_exposes_sys_timeline() {
    let temp = TempFile::new();
    let created = Volume::create(&temp.path, MasterCustody::Embedded).unwrap();
    let engine = Engine::open_with_workers(created.volume, &[STDLIB.as_bytes()], 1, 1).unwrap();

    // 1. 全新空库：catalog 与 projection_info 立即包含 sys/timeline
    let catalog = engine.catalog().unwrap();
    let projs = catalog["projections"].as_array().unwrap();
    assert!(
        projs.iter().any(|p| p["name"] == SYS_TIMELINE),
        "fresh vault catalog must expose sys/timeline: {catalog}"
    );
    let info = engine.projection_info(SYS_TIMELINE).unwrap();
    assert_eq!(info["name"], SYS_TIMELINE);
    assert_eq!(info["plugin"], "sys");

    // 2. 空库读 sys/timeline 返回空列表但不报错
    let empty = read_group(
        &engine,
        &json!({
            "queries": {
                "main": {
                    "projection": SYS_TIMELINE,
                    "direction": "forward",
                    "window": { "kind": "page", "limit": 20 }
                }
            }
        }),
    )
    .unwrap();
    assert_eq!(
        empty["results"]["main"]["rows"].as_array().unwrap().len(),
        0
    );
}

#[test]
fn sys_timeline_tracks_non_temporal_entities_newest_first() {
    let src = r#"
plugin "demo" { api = 1 }
schema "demo/item" {
  fields = { title = "text", body = "text" },
  args = { title = "text", body = "text" },
  construct = function(args)
    return { title = args.title, body = args.body }
  end,
}
"#;
    let temp = TempFile::new();
    let created = Volume::create(&temp.path, MasterCustody::Embedded).unwrap();
    let mut engine =
        Engine::open_with_workers(created.volume, &[STDLIB.as_bytes(), src.as_bytes()], 1, 1)
            .unwrap();

    let schema = VersionedName::parse("demo/item@1").unwrap();
    let mut a1 = BTreeMap::new();
    a1.insert("title".into(), CanonicalValue::String("第一条".into()));
    a1.insert("body".into(), CanonicalValue::String("正文一".into()));
    let id1 = engine.create(&schema, &CanonicalValue::Map(a1)).unwrap();

    let mut a2 = BTreeMap::new();
    a2.insert("title".into(), CanonicalValue::String("第二条".into()));
    a2.insert("body".into(), CanonicalValue::String("正文二".into()));
    let id2 = engine.create(&schema, &CanonicalValue::Map(a2)).unwrap();

    // sys/timeline 自动收录不实现 Temporal 的实体，且严格按 HLC (physical_ms, logical) 倒序
    let out = read_group(
        &engine,
        &json!({
            "queries": {
                "main": {
                    "projection": SYS_TIMELINE,
                    "direction": "forward",
                    "window": { "kind": "page", "limit": 20 }
                }
            }
        }),
    )
    .unwrap();
    let rows = out["results"]["main"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["value"]["id"]["$ref"], id2.to_string());
    assert_eq!(rows[0]["value"]["title"], "第二条");
    assert_eq!(rows[0]["value"]["excerpt"], "正文二");
    assert_eq!(rows[0]["value"]["schema"], "demo/item");
    assert_eq!(rows[1]["value"]["id"]["$ref"], id1.to_string());
    assert_eq!(rows[1]["value"]["title"], "第一条");
}

#[test]
fn sys_timeline_excludes_client_internals_but_keeps_notes_and_user_schemas() {
    let plugins: &[(&str, &[&str])] = &[
        ("synap.terminal", &["entry@2"]),
        ("synap.settings", &["model_service@1", "view_preference@1"]),
        ("synap.workspace", &["page@1", "page_config@1", "note@1"]),
        ("user", &["page@1"]),
    ];
    let sources: Vec<_> = plugins
        .iter()
        .map(|&(ns, names)| {
            let mut source = format!("plugin \"{ns}\" {{ api = 1 }}\n");
            for name in names {
                source.push_str(&format!(
                    "schema \"{ns}/{name}\" {{ fields = {{ title = 'text' }} }}\n"
                ));
            }
            source
        })
        .collect();
    let temp = TempFile::new();
    let volume = Volume::create(&temp.path, MasterCustody::Embedded)
        .unwrap()
        .volume;
    let sources: Vec<_> = sources.iter().map(String::as_bytes).collect();
    let mut engine = Engine::open_with_workers(volume, &sources, 1, 1).unwrap();
    for &(ns, names) in plugins {
        for name in names {
            let schema = format!("{ns}/{name}");
            let args = synap_runtime::from_json(&json!({"title": name})).unwrap();
            engine
                .create(&VersionedName::parse(&schema).unwrap(), &args)
                .unwrap();
        }
    }
    let frame = read_group(
        &engine,
        &json!({"queries": {"main": {
            "projection": SYS_TIMELINE, "window": {"kind": "page", "limit": 20}
        }}}),
    )
    .unwrap();
    let schemas: Vec<_> = frame["results"]["main"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["value"]["schema"].as_str().unwrap())
        .collect();
    assert_eq!(schemas, ["user/page", "synap.workspace/note"]);
}

#[test]
fn sys_timeline_range_uses_negative_ms_first_key() {
    let src = r#"
plugin "demo" { api = 1 }
schema "demo/item" {
  fields = { title = "text" },
  args = { title = "text" },
  construct = function(args) return { title = args.title } end,
}
"#;
    let temp = TempFile::new();
    let created = Volume::create(&temp.path, MasterCustody::Embedded).unwrap();
    let mut engine =
        Engine::open_with_workers(created.volume, &[STDLIB.as_bytes(), src.as_bytes()], 1, 1)
            .unwrap();
    let schema = VersionedName::parse("demo/item@1").unwrap();
    for title in ["一", "二", "三"] {
        engine
            .create(
                &schema,
                &synap_runtime::from_json(&json!({ "title": title })).unwrap(),
            )
            .unwrap();
    }

    let all = read_group(
        &engine,
        &json!({"queries": {"main": {
            "projection": SYS_TIMELINE,
            "window": {"kind": "page", "limit": 20}
        }}}),
    )
    .unwrap();
    let rows = all["results"]["main"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{all}");
    let at_ms = rows[0]["value"]["at_ms"].as_i64().unwrap();

    // Stored first key is -at_ms. Caller turns [at_ms, at_ms + 1) ms into
    // [1 - (at_ms + 1), 1 - at_ms) so the integer key selects exactly -at_ms.
    let ranged = read_group(
        &engine,
        &json!({"queries": {"main": {
            "projection": SYS_TIMELINE,
            "range": { "start": 1 - (at_ms + 1), "end": 1 - at_ms },
            "window": {"kind": "page", "limit": 20}
        }}}),
    )
    .unwrap();
    let selected = ranged["results"]["main"]["rows"].as_array().unwrap();
    assert!(!selected.is_empty(), "{ranged}");
    assert!(
        selected
            .iter()
            .all(|row| row["value"]["at_ms"].as_i64() == Some(at_ms)),
        "{ranged}"
    );

    // A converted range covering every row's timestamp still returns them all.
    let min_ms = rows
        .iter()
        .map(|row| row["value"]["at_ms"].as_i64().unwrap())
        .min()
        .unwrap();
    let max_ms = rows
        .iter()
        .map(|row| row["value"]["at_ms"].as_i64().unwrap())
        .max()
        .unwrap();
    let wide = read_group(
        &engine,
        &json!({"queries": {"main": {
            "projection": SYS_TIMELINE,
            "range": { "start": 1 - (max_ms + 1), "end": 1 - min_ms },
            "window": {"kind": "page", "limit": 20}
        }}}),
    )
    .unwrap();
    assert_eq!(
        wide["results"]["main"]["rows"].as_array().unwrap().len(),
        3,
        "{wide}"
    );
}
