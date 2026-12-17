//! 数据目录里的库。只有 `serve` 长期握着打开的卷，`init` 建完就放手。
//!
//! 建库判断（`vault.json` 和 `volume` 在不在）与发布在同一把卷锁内完成：
//! 锁复用 [`synap_store::VolumeLock`] 的 `volume.lock`，判断通过后把同一个
//! 守卫交给 `Volume::create_with_lock`，同进程不会重复加锁。只有本次
//! `create_new` 建出来的文件会在失败时回收；竞争失败、已有配置、已有卷一律
//! 不动。中途退出留下半套文件时，下次打开报 [`VaultError::Incomplete`]，
//! 不自动删除或覆盖，人工确认后再处理。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use synap_store::{MasterCustody, MasterKey, Volume, VolumeLock};

use crate::config::{ConfigError, VaultConfig};

pub const VOLUME_FILE: &str = "volume";

pub struct Opened {
    pub created: bool,
    pub config: VaultConfig,
    volume: Volume,
}

impl Opened {
    #[cfg(test)]
    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    pub fn into_volume(self) -> Volume {
        self.volume
    }
}

/// 目录还是空的时候建库。已经有库就拒绝，避免把卷盖掉。
pub fn create(data_dir: &Path, server_name: &str) -> Result<VaultConfig, VaultError> {
    match open_locked(data_dir, server_name, None, true) {
        Ok(opened) => Ok(opened.config),
        // 库被另一个进程打开着时锁会失败；两个文件齐全就按“已经建过”报告。
        Err(VaultError::Store(_)) if config_exists(data_dir) && volume_path(data_dir).exists() => {
            Err(VaultError::AlreadyInitialized(data_dir.to_path_buf()))
        }
        Err(err) => Err(err),
    }
}

/// `serve` 用。没有库就建一个，有库就打开。
pub fn open_or_create(data_dir: &Path, server_name: &str) -> Result<Opened, VaultError> {
    open_or_create_with_key(data_dir, server_name, None)
}

/// Open with a master obtained from a local key store or recovery envelope.
pub fn open_or_create_with_key(
    data_dir: &Path,
    server_name: &str,
    master: Option<&MasterKey>,
) -> Result<Opened, VaultError> {
    open_locked(data_dir, server_name, master, false)
}

/// 在卷锁内做建库判断并发布。
///
/// `require_empty` 为真（`init`）时，两件里已有任何一件就拒绝；为假（`serve`）
/// 时两件齐全就打开，只缺一件则报 [`VaultError::Incomplete`] 并且不碰任何文件。
fn open_locked(
    data_dir: &Path,
    server_name: &str,
    master: Option<&MasterKey>,
    require_empty: bool,
) -> Result<Opened, VaultError> {
    std::fs::create_dir_all(data_dir).map_err(|err| VaultError::Io(err.to_string()))?;
    let path = volume_path(data_dir);
    // 竞争失败在这里就退出，不会走到创建或回收。
    let lock = VolumeLock::try_acquire(&path).map_err(|err| VaultError::Store(err.to_string()))?;
    let has_config = config_exists(data_dir);
    let has_volume = path.exists();
    if require_empty && (has_config || has_volume) {
        return Err(VaultError::AlreadyInitialized(data_dir.to_path_buf()));
    }
    match (has_config, has_volume) {
        (true, true) => open_existing_locked(data_dir, master, lock),
        (false, false) => create_new_locked(data_dir, server_name, lock),
        _ => Err(VaultError::Incomplete(data_dir.to_path_buf())),
    }
}

fn create_new_locked(
    data_dir: &Path,
    server_name: &str,
    lock: VolumeLock,
) -> Result<Opened, VaultError> {
    let path = volume_path(data_dir);
    let created = Volume::create_with_lock(&path, MasterCustody::Embedded, lock)
        .map_err(|err| VaultError::Store(err.to_string()))?;
    let config = VaultConfig::new(server_name.to_owned(), now_ms());
    if let Err(err) = VaultConfig::init(data_dir, &config) {
        // 卷是本次在锁内 `create_new` 出来的；回收时仍握着卷锁，不会误删别人的。
        let _ = std::fs::remove_file(&path);
        drop(created);
        return Err(VaultError::Config(err));
    }
    Ok(Opened {
        created: true,
        config,
        volume: created.volume,
    })
}

fn open_existing_locked(
    data_dir: &Path,
    master: Option<&MasterKey>,
    lock: VolumeLock,
) -> Result<Opened, VaultError> {
    let config = VaultConfig::load(data_dir)?;
    let volume = Volume::open_with_lock(&volume_path(data_dir), master, lock)
        .map_err(|err| VaultError::Store(err.to_string()))?;
    Ok(Opened {
        created: false,
        config,
        volume,
    })
}

fn volume_path(data_dir: &Path) -> PathBuf {
    data_dir.join(VOLUME_FILE)
}

/// 这个目录里已经有一个完整的库。
pub fn exists(data_dir: &Path) -> bool {
    config_exists(data_dir) && volume_path(data_dir).exists()
}

fn config_exists(data_dir: &Path) -> bool {
    VaultConfig::path(data_dir).exists()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("io: {0}")]
    Io(String),
    #[error("store: {0}")]
    Store(String),
    #[error("already initialized: {0}")]
    AlreadyInitialized(PathBuf),
    #[error("vault.json and volume must both exist in {0}")]
    Incomplete(PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "synap-node-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn config_publication_failure_reclaims_only_the_new_volume() {
        let dir = TempDir::new("vault-config-fail");
        std::fs::create_dir_all(&dir.path).unwrap();
        // 占住配置路径，模拟发布失败；这个目录不是本次建的，不能被删。
        let config_path = VaultConfig::path(&dir.path);
        std::fs::create_dir(&config_path).unwrap();
        let lock = VolumeLock::try_acquire(&volume_path(&dir.path)).unwrap();
        let result = create_new_locked(&dir.path, "n1", lock);
        assert!(matches!(result, Err(VaultError::Config(_))));
        assert!(!volume_path(&dir.path).exists());
        assert!(config_path.is_dir());
    }

    #[test]
    fn create_then_serve_opens_the_same_volume() {
        let dir = TempDir::new("vault");
        let config = create(&dir.path, "n1").unwrap();
        assert_eq!(config.server_name, "n1");
        let opened = open_or_create(&dir.path, "other").unwrap();
        assert!(!opened.created);
        assert_eq!(opened.config.server_name, "n1");
        let root = opened.volume().root(synap_store::MAIN_ROOT).unwrap();
        assert_eq!(root, None);
        assert_eq!(opened.volume().custody().unwrap(), MasterCustody::Embedded);
        assert!(matches!(
            create(&dir.path, "n1"),
            Err(VaultError::AlreadyInitialized(_))
        ));
    }
}
