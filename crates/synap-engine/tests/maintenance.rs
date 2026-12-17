use serde_json::json;
use synap_engine::{
    maintenance::{self, MaintenanceCommand},
    open_session,
};
use synap_surface::{DraftCommand, Library, VaultFacts};

const PLUGIN: &str = r#"
plugin "test.portable" { api = 1 }
schema "test.portable/note" {
  fields = { text = "text" }, args = { text = "text" },
  construct = function(a) return { text = a.text } end,
}
"#;

const INDEXED: &str = r#"
plugin "test.indexed" { api = 1 }
schema "test.indexed/note" {
  compose = { title = "std/Title@1" },
}
projection "test.indexed/titles" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { title = t.Titled.title } end,
  index = true,
}
"#;

#[test]
fn a_preview_import_draft_indexes_the_new_plugin_before_it_is_published() {
    let temp = tempfile::tempdir().unwrap();
    let source = open_session(&temp.path().join("source"), "source").unwrap();
    source.library.plugin(INDEXED, true, None).unwrap();
    source
        .library
        .create_entity("test.indexed/note@1", json!({"title": "草稿里的索引"}))
        .unwrap();
    let exported = temp.path().join("export");
    source
        .library
        .maintenance(MaintenanceCommand::Export(exported.clone()))
        .unwrap();

    let target = open_session(&temp.path().join("target"), "target").unwrap();
    let before = target.library.root().unwrap();
    let preview = target
        .library
        .maintenance(MaintenanceCommand::PreviewImport(exported))
        .unwrap();
    assert_eq!(preview["errors"], json!([]));
    let draft = preview["draft"]
        .as_str()
        .expect("a clean preview keeps its draft open")
        .to_owned();
    assert_eq!(target.library.root().unwrap(), before, "main must not move");
    // 草稿按它自己的定义算出新插件的行，不用等发布。
    let titled = |rows: &[serde_json::Value]| -> Vec<String> {
        rows.iter()
            .map(|row| row["title"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let rows = target
        .library
        .rows_in("test.indexed/titles", None, 100, Some(&draft))
        .unwrap();
    let titles = titled(&rows);
    assert!(
        titles.iter().any(|title| title == "草稿里的索引"),
        "the draft must index its own entities: {titles:?}"
    );
    assert!(
        target
            .library
            .rows("test.indexed/titles", None, 100)
            .is_err(),
        "main does not know this plugin yet"
    );

    let review = target
        .library
        .draft(DraftCommand::Changeset {
            id: draft.clone(),
            limit: 10,
        })
        .unwrap();
    let root = review["root"].as_str().expect("reviewed root").to_owned();
    let applied = target
        .library
        .draft(DraftCommand::ApplyIfCurrent {
            id: draft,
            rebase: false,
            root,
        })
        .unwrap();
    assert_eq!(applied["applied"], true);
    let titles = titled(
        &target
            .library
            .rows("test.indexed/titles", None, 100)
            .unwrap(),
    );
    assert!(
        titles.iter().any(|title| title == "草稿里的索引"),
        "{titles:?}"
    );

    drop(target);
    drop(source);
    let reopened = open_session(&temp.path().join("target"), "target").unwrap();
    let titles = titled(
        &reopened
            .library
            .rows("test.indexed/titles", None, 100)
            .unwrap(),
    );
    assert!(
        titles.iter().any(|title| title == "草稿里的索引"),
        "{titles:?}"
    );
}

#[test]
fn export_preview_apply_and_snapshot_restore_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("original");
    maintenance::create(&original, "Original").unwrap();
    assert!(maintenance::create(&original, "Overwrite").is_err());
    let session = open_session(&original, "ignored").unwrap();
    session.library.plugin(PLUGIN, true, None).unwrap();
    session
        .library
        .plugin(
            r#"plugin "zzz.provider" { api = 1 }
trait "zzz.provider/Title@1" { read = { title = "text" } }
"#,
            true,
            None,
        )
        .unwrap();
    session
        .library
        .plugin(
            r#"plugin "aaa.consumer" { api = 1 }
projection "aaa.consumer/titles" {
  from = "zzz.provider/Title@1",
  map = function(t) return { t.Title.title }, { id = t.id } end,
  index = true,
}
"#,
            true,
            None,
        )
        .unwrap();
    let id = session
        .library
        .create_entity("test.portable/note@1", json!({"text": "portable content"}))
        .unwrap();
    let exported = temp.path().join("export");
    let report = session
        .library
        .maintenance(MaintenanceCommand::Export(exported.clone()))
        .unwrap();
    assert!(report["entities"].as_u64().unwrap() >= 1);
    assert_eq!(report["skipped"], json!([]));
    assert!(session
        .library
        .maintenance(MaintenanceCommand::Export(exported.clone()))
        .is_err());
    let backup = temp.path().join("backup");
    session
        .library
        .maintenance(MaintenanceCommand::Backup(backup.clone()))
        .unwrap();
    let bytes = std::fs::read(backup.join("volume")).unwrap();
    let restored = temp.path().join("restored");
    maintenance::restore(&backup, &restored).unwrap();
    assert_eq!(bytes, std::fs::read(backup.join("volume")).unwrap());
    let recovered = open_session(&restored, "ignored").unwrap();
    assert_eq!(
        recovered.library.get_entity(&id).unwrap()["fields"]["text"],
        "portable content"
    );
    let target = open_session(&temp.path().join("target"), "target").unwrap();
    let before = target.library.root().unwrap();
    let preview = target
        .library
        .maintenance(MaintenanceCommand::PreviewImport(exported))
        .unwrap();
    assert_eq!(target.library.root().unwrap(), before);
    assert!(preview["created"].as_u64().unwrap() >= 1);
    assert_eq!(preview["errors"], json!([]));
    let draft = preview["draft"].as_str().unwrap().to_owned();
    // 导出文件名把 aaa.consumer 排在 zzz.provider 前；预览仍按依赖顺序装上，
    // 草稿里能读到 consumer 的投影，发布前 main 还不知道它。
    assert!(
        target
            .library
            .rows_in("aaa.consumer/titles", None, 100, Some(&draft))
            .is_ok(),
        "the consumer must be staged after its provider"
    );
    assert!(target
        .library
        .rows("aaa.consumer/titles", None, 100)
        .is_err());
    let root = preview["changeset"]["root"]
        .as_str()
        .expect("preview carries the reviewed root")
        .to_owned();
    let result = target
        .library
        .draft(DraftCommand::ApplyIfCurrent {
            id: draft,
            rebase: false,
            root,
        })
        .unwrap();
    assert_eq!(result["applied"], true);
    assert!(target
        .library
        .rows("aaa.consumer/titles", None, 100)
        .is_ok());
    assert_eq!(
        target.library.get_entity(&id).unwrap()["fields"]["text"],
        "portable content"
    );
    let diagnostics = target
        .library
        .maintenance(MaintenanceCommand::Diagnostics)
        .unwrap();
    assert_eq!(diagnostics["name"], "target");
    assert!(diagnostics["volume_bytes"].as_u64().unwrap() > 0);
    let usage = &diagnostics["storage"]["reachability"];
    assert!(usage["retained_blocks"]["bytes"].as_u64().unwrap() > 0);
    assert!(usage["live_nodes"]["count"].as_u64().unwrap() > 0);
    assert_eq!(
        diagnostics["storage"]["volume_bytes"],
        diagnostics["volume_bytes"]
    );
    assert!(diagnostics["gc"]["pending_work"].is_number());
    assert!(maintenance::restore(&backup, &restored).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(backup.join("volume"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let mut damaged = std::fs::read(backup.join("volume")).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    std::fs::write(backup.join("volume"), damaged).unwrap();
    let rejected = temp.path().join("rejected");
    assert!(maintenance::restore(&backup, &rejected).is_err());
    assert!(!rejected.exists());
}

#[test]
fn invalid_import_discards_partial_draft_and_preserves_main() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(&temp.path().join("vault"), "test")
        .unwrap()
        .library;
    let source = temp.path().join("import");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("bad.md"), "invalid record").unwrap();
    let before = library.root().unwrap();
    let preview = library
        .maintenance(MaintenanceCommand::PreviewImport(source))
        .unwrap();
    assert!(preview["draft"].is_null());
    assert_eq!(preview["errors"].as_array().unwrap().len(), 1);
    assert_eq!(library.root().unwrap(), before);
    assert_eq!(
        library.draft(DraftCommand::List).unwrap()["drafts"],
        json!([])
    );
    assert!(library
        .maintenance(MaintenanceCommand::PreviewImport(
            temp.path().join("missing")
        ))
        .is_err());
}

#[test]
fn invalid_import_keeps_user_drafts_and_preserves_main() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(&temp.path().join("vault"), "test")
        .unwrap()
        .library;
    let user = library.draft(DraftCommand::Open).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let source = temp.path().join("import");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("bad.md"), "invalid record").unwrap();
    let before = library.root().unwrap();
    let preview = library
        .maintenance(MaintenanceCommand::PreviewImport(source))
        .unwrap();
    assert!(preview["draft"].is_null());
    assert_eq!(preview["errors"].as_array().unwrap().len(), 1);
    assert_eq!(library.root().unwrap(), before);
    // 只丢预演草稿；用户自己开的那份还在。
    assert_eq!(
        library.draft(DraftCommand::List).unwrap()["drafts"],
        json!([user])
    );
}
