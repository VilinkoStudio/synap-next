//! Local library management, serialized through the engine worker.
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use synap_runtime::{Engine, ImportOptions};
use synap_store::{MasterCustody, Volume};

use crate::config::VaultConfig;
use crate::vault::VOLUME_FILE;

/// Local operations with filesystem access.
pub enum MaintenanceCommand {
    Export(PathBuf),
    PreviewImport(PathBuf),
    Backup(PathBuf),
    Diagnostics,
}

/// Inspect an existing library without opening or creating it.
pub fn inspect(dir: &Path) -> Result<Value, String> {
    let config = VaultConfig::load(dir).map_err(|e| e.to_string())?;
    let protection = crate::security::status(dir)?;
    if protection["custody"] == "new" {
        return Err("库文件缺失".into());
    }
    Ok(
        json!({"name": config.server_name, "format": config.format_v,
        "created_at_ms": config.created_at_ms, "protection": protection,
        "volume_bytes": std::fs::metadata(dir.join(VOLUME_FILE)).map_err(|e| e.to_string())?.len()}),
    )
}

/// Create a library in a new directory. Existing paths are preserved.
pub fn create(dir: &Path, name: &str) -> Result<Value, String> {
    if name.trim().is_empty() {
        return Err("请填写库名称".into());
    }
    create_destination(dir)?;
    let result = crate::vault::create(dir, name.trim()).map_err(|e| e.to_string());
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dir);
    }
    result?;
    inspect(dir)
}

/// Restore an unprotected full snapshot to a new directory.
pub fn restore(source: &Path, destination: &Path) -> Result<Value, String> {
    let info = inspect(source)?;
    if info["protection"]["custody"] != "embedded" {
        return Err("此备份需要在安全与恢复中输入恢复码".into());
    }
    let config = VaultConfig::load(source).map_err(|e| e.to_string())?;
    create_destination(destination)?;
    let result = (|| {
        Volume::copy_closed(&source.join(VOLUME_FILE), &destination.join(VOLUME_FILE))
            .map_err(|e| e.to_string())?;
        validate_snapshot(destination)?;
        crate::security::save_config(destination, &config)?;
        inspect(destination)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(destination);
    }
    result
}

fn create_destination(dir: &Path) -> Result<(), String> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| e.to_string())
}

fn validate_snapshot(dir: &Path) -> Result<(), String> {
    let volume = Volume::open(&dir.join(VOLUME_FILE), None).map_err(|e| e.to_string())?;
    volume.verify_pages().map_err(|e| e.to_string())
}

/// Run on the engine worker so exports and backups observe a stable library.
pub fn execute(
    engine: &mut Engine,
    dir: &Path,
    command: MaintenanceCommand,
) -> Result<Value, String> {
    match command {
        MaintenanceCommand::Diagnostics => {
            let mut info = inspect(dir)?;
            info["engine_version"] = json!(env!("CARGO_PKG_VERSION"));
            info["storage"] = json!(engine
                .volume()
                .space_usage(synap_store::MAIN_HISTORY)
                .map_err(|e| e.to_string())?);
            info["issues"] = engine.catalog().map_err(|e| e.to_string())?["issues"].clone();
            Ok(info)
        }
        MaintenanceCommand::Backup(destination) => {
            if engine.volume().custody().map_err(|e| e.to_string())? != MasterCustody::Embedded {
                return Err("已启用保护，请在安全与恢复中创建加密备份".into());
            }
            create_destination(&destination)?;
            let result = (|| {
                engine
                    .volume()
                    .backup_to(&destination.join(VOLUME_FILE))
                    .map_err(|e| e.to_string())?;
                validate_snapshot(&destination)?;
                let config = VaultConfig::load(dir).map_err(|e| e.to_string())?;
                crate::security::save_config(&destination, &config)?;
                Ok(json!({"path": destination, "verified": true}))
            })();
            if result.is_err() {
                let _ = std::fs::remove_dir_all(destination);
            }
            result
        }
        MaintenanceCommand::Export(destination) => {
            create_destination(&destination)?;
            let result = engine.export_text(&destination).map_err(|e| e.to_string()).map(|report| json!({
                "path": destination, "entities": report.entities, "plugins": report.plugins,
                "skipped": report.skipped.iter().map(|(id, reason)| json!({"id": id.to_string(), "reason": reason})).collect::<Vec<_>>()
            }));
            if result.is_err() {
                let _ = std::fs::remove_dir_all(destination);
            }
            result
        }
        MaintenanceCommand::PreviewImport(source) => preview_import(engine, &source),
    }
}

fn preview_import(engine: &mut Engine, source: &Path) -> Result<Value, String> {
    if !source.is_dir() {
        return Err("请选择存在的导出目录".into());
    }
    let id = engine.open_draft().map_err(|e| e.to_string())?;
    let result = (|| {
        let plugins = source.join("plugins");
        if plugins.is_dir() {
            let mut paths = std::fs::read_dir(&plugins)
                .map_err(|e| e.to_string())?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            paths.sort();
            let pending = paths
                .into_iter()
                .filter(|path| path.extension().is_some_and(|ext| ext == "lua"))
                .map(|path| std::fs::read(&path).map(|bytes| (path, bytes)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            // 导出文件名顺序不是依赖顺序：一次性交给运行时按候选集解析后安装。
            let sources: Vec<&[u8]> = pending.iter().map(|(_, bytes)| bytes.as_slice()).collect();
            let staged = engine
                .stage_plugins(&id, &sources)
                .map_err(|e| e.to_string())?;
            let errors: Vec<String> = staged["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|error| {
                    let index = error["index"].as_u64().unwrap_or_default() as usize;
                    let path = pending
                        .get(index)
                        .map(|(path, _)| path.display().to_string())
                        .unwrap_or_else(|| index.to_string());
                    format!("{path}: {}", error["message"].as_str().unwrap_or_default())
                })
                .collect();
            if !errors.is_empty() {
                return Err(errors.join("\n"));
            }
        }
        // 扫描、校验一次，提交同一份计划：预览看到的就是发布时写下的。
        let plan = engine
            .plan_import(
                source,
                &ImportOptions {
                    root: Some(Volume::draft_root_name(&id)),
                    delete_missing: false,
                    allow_empty: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let report = engine.apply_import_plan(plan).map_err(|e| e.to_string())?;
        let errors: Vec<_> = report.errors.iter().map(|(path, reason)| json!({"file": path.strip_prefix(source).unwrap_or(path), "reason": reason})).collect();
        let changeset = engine.changeset(&id, 100).map_err(|e| e.to_string())?;
        Ok(
            json!({"draft": id, "created": report.created, "updated": report.updated,
            "unchanged": report.unchanged, "errors": errors, "changeset": changeset}),
        )
    })();
    let failed = match &result {
        Err(_) => true,
        Ok(value) => !value["errors"].as_array().is_some_and(Vec::is_empty),
    };
    if failed {
        // 只丢这次预演新建的草稿；用户已有的草稿留在库里。
        if let Err(discard) = engine.discard_draft(&id) {
            return Err(match &result {
                Err(error) => format!("{error}; 预演草稿 {id} 也没能丢弃: {discard}"),
                Ok(_) => format!("预演草稿 {id} 没能丢弃: {discard}"),
            });
        }
    }
    result.map(|mut value| {
        if !value["errors"].as_array().is_some_and(Vec::is_empty) {
            value["draft"] = Value::Null;
        }
        value
    })
}
