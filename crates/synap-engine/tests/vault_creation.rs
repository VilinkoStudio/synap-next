//! 建库竞争、失败清理与半套文件的边界。只碰临时目录和合成数据。

use std::path::Path;
use std::sync::{Arc, Barrier};

use synap_engine::config::VaultConfig;
use synap_engine::open_session;
use synap_engine::vault::{self, VaultError};
use synap_store::{MasterCustody, Volume, VolumeLock};
use synap_surface::Library;

fn create_and_read_back(dir: &Path) {
    let session = open_session(dir, "ignored").unwrap();
    let entity = session
        .library
        .create_entity(
            "synap.settings/model_service@1",
            serde_json::json!({
                "base_url": "https://example.test", "model": "vault-creation", "api_key": "test-only"
            }),
        )
        .unwrap();
    let before = session.library.get_entity(&entity).unwrap();
    assert_eq!(session.library.get_entity(&entity).unwrap(), before);
    drop(session);
    let reopened = open_session(dir, "ignored").unwrap();
    assert_eq!(reopened.library.get_entity(&entity).unwrap(), before);
}

fn race_rounds() -> usize {
    std::env::var("SYNAP_VAULT_CREATION_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|rounds| *rounds > 0)
        .unwrap_or(4)
}

#[test]
fn competing_init_publishes_exactly_one_vault() {
    for round in 0..race_rounds() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join(format!("init-{round}"));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for name in ["left", "right"] {
            let barrier = Arc::clone(&barrier);
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                vault::create(&dir, name)
            }));
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let created: Vec<_> = results.into_iter().filter_map(Result::ok).collect();
        assert_eq!(created.len(), 1, "round {round}: exactly one init wins");
        assert!(["left", "right"].contains(&created[0].server_name.as_str()));
        assert!(
            vault::exists(&dir),
            "round {round}: published vault is complete"
        );
        create_and_read_back(&dir);
    }
}

#[test]
fn competing_open_or_create_reuses_the_winner() {
    for round in 0..race_rounds() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join(format!("serve-{round}"));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for name in ["left", "right"] {
            let barrier = Arc::clone(&barrier);
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                vault::open_or_create(&dir, name)
            }));
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let created = results
            .iter()
            .filter(|result| matches!(result, Ok(opened) if opened.created))
            .count();
        assert_eq!(created, 1, "round {round}: exactly one creator publishes");
        // 输的一方因锁失败退出；不能出现第二个创建者。
        for result in &results {
            if let Err(err) = result {
                assert!(
                    matches!(err, VaultError::Store(_)),
                    "round {round}: loser fails on the volume lock: {err}"
                );
            }
        }
        drop(results);
        assert!(vault::exists(&dir), "round {round}: winner's files survive");
        create_and_read_back(&dir);
    }
}

#[cfg(unix)]
#[test]
fn failed_volume_creation_keeps_preexisting_paths() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("data");
    std::fs::create_dir_all(&dir).unwrap();
    let volume = dir.join("volume");
    // 存在的目录项（悬空符号链接）让 create_new 失败，但它不是本次建的。
    std::os::unix::fs::symlink("missing-target", &volume).unwrap();
    let result = vault::open_or_create(&dir, "n");
    assert!(result.is_err());
    assert!(
        std::fs::symlink_metadata(&volume).is_ok(),
        "failed create deleted a path it did not create"
    );
    assert_eq!(
        std::fs::read_link(&volume).unwrap(),
        Path::new("missing-target")
    );
    assert!(!VaultConfig::path(&dir).exists());
    assert!(!vault::exists(&dir));
}

#[test]
fn half_vault_is_reported_and_left_untouched() {
    // 只有卷，没有配置（建库中途退出）。
    let parent = tempfile::tempdir().unwrap();
    let volume_only = parent.path().join("volume-only");
    std::fs::create_dir_all(&volume_only).unwrap();
    let created = Volume::create(&volume_only.join("volume"), MasterCustody::Embedded).unwrap();
    drop(created);
    let volume_bytes = std::fs::read(volume_only.join("volume")).unwrap();
    assert!(matches!(
        vault::open_or_create(&volume_only, "n"),
        Err(VaultError::Incomplete(_))
    ));
    assert_eq!(
        std::fs::read(volume_only.join("volume")).unwrap(),
        volume_bytes
    );
    assert!(!VaultConfig::path(&volume_only).exists());

    // 只有配置，没有卷。
    let config_only = parent.path().join("config-only");
    std::fs::create_dir_all(&config_only).unwrap();
    VaultConfig::init(&config_only, &VaultConfig::new("kept".into(), 9)).unwrap();
    let config_bytes = std::fs::read(VaultConfig::path(&config_only)).unwrap();
    assert!(matches!(
        vault::open_or_create(&config_only, "n"),
        Err(VaultError::Incomplete(_))
    ));
    assert_eq!(
        std::fs::read(VaultConfig::path(&config_only)).unwrap(),
        config_bytes
    );
    assert!(!config_only.join("volume").exists());
    assert_eq!(VaultConfig::load(&config_only).unwrap().server_name, "kept");
}

#[test]
fn contended_creator_does_not_touch_existing_files() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("data");
    std::fs::create_dir_all(&dir).unwrap();
    VaultConfig::init(&dir, &VaultConfig::new("kept".into(), 7)).unwrap();
    let config_bytes = std::fs::read(VaultConfig::path(&dir)).unwrap();

    let lock = VolumeLock::try_acquire(&dir.join("volume")).unwrap();
    assert!(matches!(
        vault::open_or_create(&dir, "other"),
        Err(VaultError::Store(_))
    ));
    assert_eq!(
        std::fs::read(VaultConfig::path(&dir)).unwrap(),
        config_bytes
    );
    assert!(!dir.join("volume").exists());
    drop(lock);

    // 竞争结束之后仍然只有半套：报不完整，不改写已有配置。
    assert!(matches!(
        vault::open_or_create(&dir, "other"),
        Err(VaultError::Incomplete(_))
    ));
    assert_eq!(
        std::fs::read(VaultConfig::path(&dir)).unwrap(),
        config_bytes
    );
    assert!(!dir.join("volume").exists());
}
