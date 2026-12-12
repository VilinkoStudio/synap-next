//! 库配置：`init` 写入、`serve` 读出。只记事实，不玩花样。
//!
//! 发布是原子的：先在同目录写临时文件并落盘，再改名到位。中途退出最多留下
//! 一个临时文件，`vault.json` 本身要么不存在，要么是完整内容。

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_FILE: &str = "vault.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultConfig {
    pub server_name: String,
    pub created_at_ms: u64,
    pub format_v: u32,
}

impl VaultConfig {
    pub fn new(server_name: String, now_ms: u64) -> Self {
        Self {
            server_name,
            created_at_ms: now_ms,
            format_v: 1,
        }
    }

    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(CONFIG_FILE)
    }

    /// 已存在则拒绝，避免把已有库踩掉。写入是原子的：临时文件落盘后再
    /// 改名到位，发布的 `vault.json` 不会是半截内容。
    pub fn init(data_dir: &Path, cfg: &VaultConfig) -> Result<PathBuf, ConfigError> {
        std::fs::create_dir_all(data_dir).map_err(|e| ConfigError::Io(e.to_string()))?;
        let path = Self::path(data_dir);
        if path.exists() {
            return Err(ConfigError::AlreadyInitialized(path));
        }
        let text =
            serde_json::to_string_pretty(cfg).map_err(|e| ConfigError::Encode(e.to_string()))?;
        let mut temp = tempfile::NamedTempFile::new_in(data_dir)
            .map_err(|e| ConfigError::Io(e.to_string()))?;
        temp.as_file_mut()
            .write_all(text.as_bytes())
            .map_err(|e| ConfigError::Io(e.to_string()))?;
        temp.as_file_mut()
            .sync_all()
            .map_err(|e| ConfigError::Io(e.to_string()))?;
        match temp.persist_noclobber(&path) {
            Ok(_) => {}
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ConfigError::AlreadyInitialized(path));
            }
            Err(err) => return Err(ConfigError::Io(err.error.to_string())),
        }
        // 目录项也落盘，重开时才能看到完整的配置。
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(data_dir) {
            let _ = dir.sync_all();
        }
        Ok(path)
    }

    pub fn load(data_dir: &Path) -> Result<Self, ConfigError> {
        let path = Self::path(data_dir);
        let text = std::fs::read_to_string(&path).map_err(|_| ConfigError::NotInitialized(path))?;
        serde_json::from_str(&text).map_err(|e| ConfigError::Decode(e.to_string()))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("io: {0}")]
    Io(String),
    #[error("encode: {0}")]
    Encode(String),
    #[error("decode: {0}")]
    Decode(String),
    #[error("already initialized: {0:?}")]
    AlreadyInitialized(PathBuf),
    #[error("not initialized: {0:?} (run `synap-node init` first)")]
    NotInitialized(PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_then_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("synap-node-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = VaultConfig::new("n1".to_string(), 42);
        let path = VaultConfig::init(&dir, &cfg).unwrap();
        assert_eq!(VaultConfig::load(&dir).unwrap(), cfg);
        assert!(path.ends_with(CONFIG_FILE));
        // 二次 init 拒绝，且已有内容一个字都不动。
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            VaultConfig::init(&dir, &cfg),
            Err(ConfigError::AlreadyInitialized(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_leaves_no_config_when_it_cannot_publish() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir =
                std::env::temp_dir().join(format!("synap-node-atomic-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut permissions = std::fs::metadata(&dir).unwrap().permissions();
            permissions.set_mode(0o500);
            std::fs::set_permissions(&dir, permissions).unwrap();
            let cfg = VaultConfig::new("n1".to_string(), 1);
            let result = VaultConfig::init(&dir, &cfg);
            let mut permissions = std::fs::metadata(&dir).unwrap().permissions();
            permissions.set_mode(0o700);
            std::fs::set_permissions(&dir, permissions).unwrap();
            // root 会绕过目录权限，那种环境下跳过这条注入。
            if result.is_err() {
                assert!(!VaultConfig::path(&dir).exists());
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn load_missing_hints_init() {
        let dir = std::env::temp_dir().join(format!("synap-node-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(
            VaultConfig::load(&dir),
            Err(ConfigError::NotInitialized(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
