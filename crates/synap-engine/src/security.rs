//! Local vault protection and self-contained encrypted backups.
//! These operations intentionally require local filesystem access.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use synap_store::recovery::{encode_hex, RecoveryCode, RecoveryEnvelope};
use synap_store::{MasterCustody, MasterKey, Volume};
use zeroize::Zeroizing;

use crate::config::{VaultConfig, CONFIG_FILE};
use crate::vault::VOLUME_FILE;

const RECOVERY_FILE: &str = "recovery.json";

/// Sensitive command fields are zeroized on drop and never formatted for logging.
pub enum SecurityCommand {
    Prepare {
        master: Option<MasterKey>,
    },
    Activate {
        code: Zeroizing<String>,
        master: MasterKey,
    },
    Verify {
        code: Zeroizing<String>,
    },
    Backup {
        code: Zeroizing<String>,
        destination: std::path::PathBuf,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryRecord {
    envelope: RecoveryEnvelope,
    verified_at_ms: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_record(dir: &Path) -> Result<RecoveryRecord, String> {
    let file = File::open(dir.join(RECOVERY_FILE)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(8193)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 8192 {
        return Err("recovery record too large".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid recovery record".into())
}

fn save_record(dir: &Path, record: &RecoveryRecord) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, record).map_err(|e| e.to_string())?;
    file.flush()
        .and_then(|()| file.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    file.persist(dir.join(RECOVERY_FILE))
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Read protection state before unlocking. Missing recovery metadata is explicit.
pub fn status(dir: &Path) -> Result<Value, String> {
    if !dir.join(VOLUME_FILE).exists() {
        return Ok(json!({"custody": "new"}));
    }
    let header = Volume::read_header(&dir.join(VOLUME_FILE)).map_err(|e| e.to_string())?;
    let record = if dir.join(RECOVERY_FILE).exists() {
        Some(read_record(dir))
    } else {
        None
    };
    let recovery_error = record
        .as_ref()
        .and_then(|r| r.as_ref().err())
        .map(|_| "恢复记录已损坏，请在解锁后更换恢复码并创建新备份");
    let verified_at_ms = record
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .map(|r| r.verified_at_ms);
    Ok(json!({
        "custody": match header.custody() { MasterCustody::Embedded => "embedded", MasterCustody::External => "external" },
        "device_id": header.device_id().to_string(),
        "recovery_available": verified_at_ms.is_some(),
        "recovery_error": recovery_error,
        "verified_at_ms": verified_at_ms,
    }))
}

/// Authenticate a recovery code without changing custody or opening an engine.
pub fn recover_master(dir: &Path, code: &str) -> Result<MasterKey, String> {
    let header = Volume::read_header(&dir.join(VOLUME_FILE)).map_err(|e| e.to_string())?;
    let record = read_record(dir)?;
    let code = RecoveryCode::parse(code).map_err(|_| "恢复码格式或校验码错误".to_owned())?;
    let master = record
        .envelope
        .open(&code, header.device_id())
        .map_err(|_| "恢复码与此库不匹配，或恢复记录已损坏".to_owned())?;
    header
        .unlock(&master)
        .map_err(|_| "恢复记录与库文件不匹配".to_owned())?;
    Ok(master)
}

/// Execute while holding the engine's job queue, including snapshot copying.
pub fn execute(volume: &Volume, dir: &Path, command: SecurityCommand) -> Result<Value, String> {
    match command {
        SecurityCommand::Prepare { master } => {
            let master = match master {
                Some(key) => key,
                None => volume.embedded_master().map_err(|e| e.to_string())?,
            };
            volume.verify_master(&master).map_err(|e| e.to_string())?;
            let code = RecoveryCode::generate();
            Ok(
                json!({"recovery_code": &*code.expose(), "master_key": encode_hex(master.as_bytes()), "device_id": volume.device_id().to_string()}),
            )
        }
        SecurityCommand::Activate { code, master } => {
            volume.verify_master(&master).map_err(|e| e.to_string())?;
            let code = RecoveryCode::parse(&code).map_err(|e| e.to_string())?;
            let record = RecoveryRecord {
                envelope: RecoveryEnvelope::seal(&code, &master, volume.device_id())
                    .map_err(|e| e.to_string())?,
                verified_at_ms: now_ms(),
            };
            save_record(dir, &record)?;
            // Verify the persisted bytes before removing the embedded master.
            let recovered = recover_master(dir, &code.expose())?;
            volume
                .verify_master(&recovered)
                .map_err(|e| e.to_string())?;
            if volume.custody().map_err(|e| e.to_string())? == MasterCustody::Embedded {
                volume.extract_master().map_err(|e| e.to_string())?;
            }
            status(dir)
        }
        SecurityCommand::Verify { code } => {
            let master = recover_master(dir, &code)?;
            volume.verify_master(&master).map_err(|e| e.to_string())?;
            let mut record = read_record(dir)?;
            record.verified_at_ms = now_ms();
            save_record(dir, &record)?;
            status(dir)
        }
        SecurityCommand::Backup { code, destination } => {
            if volume.custody().map_err(|e| e.to_string())? != MasterCustody::External {
                return Err("请先启用库保护并验证恢复码".into());
            }
            let master = recover_master(dir, &code)?;
            volume.verify_master(&master).map_err(|e| e.to_string())?;
            std::fs::create_dir(&destination).map_err(|e| e.to_string())?;
            let result = (|| {
                volume
                    .backup_to(&destination.join(VOLUME_FILE))
                    .map_err(|e| e.to_string())?;
                save_record(&destination, &read_record(dir)?)?;
                // Opening the copy checks the encrypted database before it is advertised as a backup.
                let restored = Volume::open(&destination.join(VOLUME_FILE), Some(&master))
                    .map_err(|e| e.to_string())?;
                restored.verify_pages().map_err(|e| e.to_string())?;
                drop(restored);
                save_config(
                    &destination,
                    &VaultConfig::load(dir).map_err(|e| e.to_string())?,
                )?;
                Ok(json!({"path": destination, "verified_at_ms": now_ms()}))
            })();
            if result.is_err() {
                let _ = std::fs::remove_dir_all(&destination);
            }
            result
        }
    }
}

pub(crate) fn save_config(dir: &Path, config: &VaultConfig) -> Result<(), String> {
    VaultConfig::init(dir, config).map_err(|e| e.to_string())?;
    File::open(dir.join(CONFIG_FILE))
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Restore to a new directory, preserving the original backup on all failures.
pub fn restore(source: &Path, destination: &Path, code: &str) -> Result<(), String> {
    let master = recover_master(source, code)?;
    let config = VaultConfig::load(source).map_err(|e| e.to_string())?;
    std::fs::create_dir(destination).map_err(|e| e.to_string())?;
    let result = (|| {
        Volume::copy_closed(&source.join(VOLUME_FILE), &destination.join(VOLUME_FILE))
            .map_err(|e| e.to_string())?;
        save_record(destination, &read_record(source)?)?;
        let opened = Volume::open(&destination.join(VOLUME_FILE), Some(&master))
            .map_err(|e| e.to_string())?;
        if opened.custody().map_err(|e| e.to_string())? != MasterCustody::External {
            return Err("备份尚未启用库保护".into());
        }
        opened.verify_pages().map_err(|e| e.to_string())?;
        drop(opened);
        save_config(destination, &config)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(destination);
    }
    result
}
