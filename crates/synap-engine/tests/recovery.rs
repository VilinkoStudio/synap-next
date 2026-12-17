use synap_engine::{
    open_session, open_session_with_key,
    security::{self, SecurityCommand},
};
use synap_store::{recovery::decode_key, MasterKey, Volume};
use synap_surface::{Library, VaultFacts};
use zeroize::Zeroizing;

#[test]
fn protects_reopens_and_restores_real_data_without_the_original_key_store() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("original");
    let session = open_session(&dir, "recovery-test").unwrap();
    let library = &session.library;
    let entity = library.create_entity("synap.settings/model_service@1", serde_json::json!({
        "base_url": "https://example.test", "model": "recovery-test", "api_key": "test-only-secret"
    })).unwrap();
    let before = library.get_entity(&entity).unwrap();
    let prepared = library
        .security(SecurityCommand::Prepare { master: None })
        .unwrap();
    let code = prepared["recovery_code"].as_str().unwrap();
    let master =
        MasterKey::try_from_bytes(decode_key(prepared["master_key"].as_str().unwrap()).unwrap())
            .unwrap();
    let original_root = library.root().unwrap();
    library
        .security(SecurityCommand::Activate {
            code: Zeroizing::new(code.to_owned()),
            master,
        })
        .unwrap();
    assert_eq!(library.custody().unwrap(), "external");
    assert_eq!(library.root().unwrap(), original_root);
    assert!(Volume::open(&dir.join("volume"), None).is_err());
    assert!(!std::fs::read_to_string(dir.join("recovery.json"))
        .unwrap()
        .contains(code));
    assert!(!std::fs::read(dir.join("volume"))
        .unwrap()
        .windows(32)
        .any(|w| w == decode_key(prepared["master_key"].as_str().unwrap()).unwrap()));
    library
        .security(SecurityCommand::Verify {
            code: Zeroizing::new(code.to_owned()),
        })
        .unwrap();
    let backup = parent.path().join("backup");
    library
        .security(SecurityCommand::Backup {
            code: Zeroizing::new(code.to_owned()),
            destination: backup.clone(),
        })
        .unwrap();
    // Losing the old code is recoverable while the platform master remains available.
    let platform_master =
        MasterKey::try_from_bytes(decode_key(prepared["master_key"].as_str().unwrap()).unwrap())
            .unwrap();
    let replacement = library
        .security(SecurityCommand::Prepare {
            master: Some(platform_master.clone()),
        })
        .unwrap();
    let new_code = replacement["recovery_code"].as_str().unwrap();
    library
        .security(SecurityCommand::Activate {
            code: Zeroizing::new(new_code.to_owned()),
            master: platform_master,
        })
        .unwrap();
    assert!(security::recover_master(&dir, code).is_err());
    assert!(security::recover_master(&dir, new_code).is_ok());
    assert!(security::recover_master(&backup, code).is_ok());
    // Existing backup and destination directories must never be overwritten.
    assert!(library
        .security(SecurityCommand::Backup {
            code: Zeroizing::new(new_code.to_owned()),
            destination: backup.clone()
        })
        .is_err());
    let restored = parent.path().join("restored");
    assert!(security::restore(&backup, &restored, "wrong code").is_err());
    assert!(!restored.exists());
    let backup_bytes = std::fs::read(backup.join("volume")).unwrap();
    security::restore(&backup, &restored, code).unwrap();
    assert_eq!(std::fs::read(backup.join("volume")).unwrap(), backup_bytes);
    assert!(security::restore(&backup, &restored, code).is_err());
    let recovered = security::recover_master(&restored, code).unwrap();
    let reopened = open_session_with_key(&restored, "ignored", Some(&recovered)).unwrap();
    assert_eq!(reopened.library.root().unwrap(), original_root);
    assert_eq!(reopened.library.get_entity(&entity).unwrap(), before);
    assert_eq!(
        reopened
            .library
            .metadata(synap_surface::MetadataQuery::Catalog, None)
            .unwrap(),
        library
            .metadata(synap_surface::MetadataQuery::Catalog, None)
            .unwrap()
    );
}

#[test]
fn failed_activation_preserves_embedded_unlock_and_rejects_other_vault_keys() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("vault");
    let session = open_session(&dir, "test").unwrap();
    let prepared = session
        .library
        .security(SecurityCommand::Prepare { master: None })
        .unwrap();
    let code = prepared["recovery_code"].as_str().unwrap();
    assert!(session
        .library
        .security(SecurityCommand::Activate {
            code: Zeroizing::new(code.to_owned()),
            master: MasterKey::generate()
        })
        .is_err());
    assert_eq!(session.library.custody().unwrap(), "embedded");
    let master =
        MasterKey::try_from_bytes(decode_key(prepared["master_key"].as_str().unwrap()).unwrap())
            .unwrap();
    // Force publication of the recovery envelope to fail, before custody changes.
    std::fs::create_dir(dir.join("recovery.json")).unwrap();
    assert!(session
        .library
        .security(SecurityCommand::Activate {
            code: Zeroizing::new(code.to_owned()),
            master
        })
        .is_err());
    assert_eq!(session.library.custody().unwrap(), "embedded");
}

#[test]
fn corrupt_backup_is_rejected_before_publishing_a_restored_vault() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("vault");
    let session = open_session(&dir, "test").unwrap();
    let prepared = session
        .library
        .security(SecurityCommand::Prepare { master: None })
        .unwrap();
    let code = prepared["recovery_code"].as_str().unwrap();
    let master =
        MasterKey::try_from_bytes(decode_key(prepared["master_key"].as_str().unwrap()).unwrap())
            .unwrap();
    session
        .library
        .security(SecurityCommand::Activate {
            code: Zeroizing::new(code.to_owned()),
            master,
        })
        .unwrap();
    let backup = parent.path().join("backup");
    session
        .library
        .security(SecurityCommand::Backup {
            code: Zeroizing::new(code.to_owned()),
            destination: backup.clone(),
        })
        .unwrap();
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(backup.join("volume"))
        .unwrap();
    file.seek(SeekFrom::End(-1)).unwrap();
    let mut last = [0];
    file.read_exact(&mut last).unwrap();
    last[0] ^= 1;
    file.seek(SeekFrom::End(-1)).unwrap();
    file.write_all(&last).unwrap();
    drop(file);
    let restored = parent.path().join("restored");
    assert!(security::restore(&backup, &restored, code).is_err());
    assert!(!restored.exists());
}
