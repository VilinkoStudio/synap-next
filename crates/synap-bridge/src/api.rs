//! `synap-bridge`:唯一的 FFI 薄层,http 颗粒度的镜像.
//!
//! 路由对照表(`crates/synap-http/src/api.rs` `library_routes`):
//!
//! | HTTP | bridge fn |
//! |---|---|
//! | `GET /v1/status` | `bridge_status` |
//! | `GET /v1/rows` | `bridge_rows` (同 limit/key/draft 语义,含 `limit=0` 空页) |
//! | `POST /v1/read` | `bridge_read` |
//! | `GET /v1/entities/{id}` | `bridge_get_entity` |
//! | `POST /v1/entities` | `bridge_create_entity` (201 形状 `{"id"}`) |
//! | `DELETE /v1/entities/{id}` | `bridge_delete_entity` |
//! | `POST /v1/entities/{id}/calls` | `bridge_call_entity` |
//! | `GET /v1/catalog|describe|schemas|traits|projections|views` | `bridge_metadata` |
//! | `POST /v1/plugins` | `bridge_plugin` |
//! | `drafts…` 一组 | `bridge_draft` (`DraftAction::parse` + `from_parts` 共用校验) |
//! | `WS /v1/watch` | `bridge_watch_start` / `bridge_watch_cancel` |
//!
//! 一致性不是宏生成的,是三处共享锁死的:
//! 1. 语义:`synap-engine::EngineLibrary`(与节点同一把库,同一线程模型);
//! 2. 错误:`synap_surface::error_code`,帧形状与 WS 逐字节同形;
//! 3. 线字节:进出全是 JSON 字符串,与 HTTP body 同解析器(`serde_json`).
//! FRB 看不见宏生成的函数(静态扫描 `pub fn`),所以这里宁可手写薄转发,
//! 也不用宏藏起真正的 wire 形状.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use crate::ai::{AiConfigState, AiRuntime};
use crate::frb_generated::StreamSink;
use synap_ai::IntentHint;
use synap_engine::{EngineLibrary, MainWatcher};
use synap_surface::{DraftAction, DraftCommand, Library, LibraryError, MetadataQuery, VaultFacts};

/// FRB codegen 入口:普通 pub fn 即可被扫到,不需要手写 extern C.
/// 所有载荷都是 JSON 字符串:进出与 HTTP body 同形,Dart 侧同一个解析器.

struct Bridge {
    rt: tokio::runtime::Runtime,
    ai_by_vault: HashMap<String, Arc<AiRuntime>>,
    opened_at: Option<Instant>,
    server_name: String,
    data_dir: String,
    library: Option<std::sync::Arc<EngineLibrary>>,
    subs: HashMap<u64, tokio::sync::oneshot::Sender<()>>,
}

impl Bridge {
    fn ai(&self) -> Result<&Arc<AiRuntime>, String> {
        self.ai_by_vault
            .get(&self.data_dir)
            .filter(|_| self.library.is_some())
            .ok_or_else(|| json_error("internal", "AI runtime unavailable"))
    }

    fn opened(&self) -> Result<std::sync::Arc<EngineLibrary>, String> {
        self.library.clone().ok_or_else(|| {
            json_error(
                "internal",
                "vault is not open; call bridge_open_vault first",
            )
        })
    }
}

static BRIDGE: LazyLock<Mutex<Bridge>> = LazyLock::new(|| {
    Mutex::new(Bridge {
        ai_by_vault: HashMap::new(),
        rt: tokio::runtime::Builder::new_multi_thread()
            .thread_name("synap-bridge-rt")
            .enable_all()
            .build()
            .expect("synap-bridge: tokio runtime"),
        opened_at: None,
        server_name: String::new(),
        data_dir: String::new(),
        library: None,
        subs: HashMap::new(),
    })
});

/// 错误统一形状,与 WS error 帧同形:`{"error":{"code","message"}}`.
/// `code` 走 `synap_surface::error_code`,与 HTTP/WS 共用一张表.
fn json_error(code: &str, message: impl Into<String>) -> String {
    serde_json::json!({"error": {"code": code, "message": message.into()}}).to_string()
}

fn lib_error(err: LibraryError) -> String {
    json_error(synap_surface::error_code(err.status), err.message)
}

fn parse_json(text: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(text)
        .map_err(|err| json_error("invalid_query", format!("not JSON: {err}")))
}

pub fn bridge_ping() -> String {
    "synap-bridge ok".to_string()
}

pub fn bridge_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// 打开(没有就建)数据目录的库.与节点 `serve` 同一个 `open_session`.
pub fn bridge_open_vault(data_dir: String, server_name: String) -> Result<String, String> {
    open_bridge_vault(data_dir, server_name, None)
}

/// Open using a master supplied by the native platform key store.
pub fn bridge_open_protected_vault(
    data_dir: String,
    server_name: String,
    master_key: String,
) -> Result<String, String> {
    let secret = zeroize::Zeroizing::new(master_key);
    let master = synap_store::MasterKey::try_from_bytes(
        synap_store::recovery::decode_key(&secret)
            .map_err(|_| json_error("invalid_key", "invalid master key"))?,
    )
    .map_err(|_| json_error("invalid_key", "invalid master key"))?;
    open_bridge_vault(data_dir, server_name, Some(master))
}

fn open_bridge_vault(
    data_dir: String,
    server_name: String,
    master: Option<synap_store::MasterKey>,
) -> Result<String, String> {
    let mut bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    if bridge.library.is_some() {
        return Err(json_error(
            "conflict",
            "close the current vault before opening another",
        ));
    }
    let session = synap_engine::open_session_with_key(
        PathBuf::from(&data_dir).as_path(),
        &server_name,
        master.as_ref(),
    )
    .map_err(|err| json_error("locked", err.to_string()))?;
    let created = session.created;
    let name = session.server_name.clone();
    if let Ok(old) = bridge.ai() {
        old.stop_worker();
    }
    match AiRuntime::open(session.library.clone()) {
        Ok(ai) => { bridge.ai_by_vault.insert(data_dir.clone(), Arc::new(ai)); }
        Err(error) => eprintln!("terminal unavailable: {error}"),
    }
    bridge.opened_at = Some(Instant::now());
    bridge.server_name = name.clone();
    bridge.data_dir = data_dir;
    bridge.library = Some(session.library);

    Ok(serde_json::json!({"created": created, "server_name": name}).to_string())
}

/// Protection metadata is readable while the vault is locked.
pub fn bridge_vault_protection(data_dir: String) -> Result<String, String> {
    synap_engine::security::status(PathBuf::from(data_dir).as_path())
        .map(|v| v.to_string())
        .map_err(|e| json_error("protection", e))
}

/// Local-only recovery, returning a master for the platform key store.
pub fn bridge_recover_vault(data_dir: String, recovery_code: String) -> Result<String, String> {
    let code = zeroize::Zeroizing::new(recovery_code);
    let master = synap_engine::security::recover_master(PathBuf::from(data_dir).as_path(), &code)
        .map_err(|e| json_error("recovery", e))?;
    Ok(synap_store::recovery::encode_hex(master.as_bytes()))
}

/// Restore an encrypted backup into a new directory.
pub fn bridge_restore_vault(
    source: String,
    destination: String,
    recovery_code: String,
) -> Result<(), String> {
    let code = zeroize::Zeroizing::new(recovery_code);
    synap_engine::security::restore(
        PathBuf::from(source).as_path(),
        PathBuf::from(destination).as_path(),
        &code,
    )
    .map_err(|e| json_error("recovery", e))
}

/// Local protection operations, serialized with the opened vault's engine jobs.
pub fn bridge_vault_security(
    data_dir: String,
    action: String,
    recovery_code: Option<String>,
    master_key: Option<String>,
    destination: Option<String>,
) -> Result<String, String> {
    use synap_engine::security::SecurityCommand;
    let code = zeroize::Zeroizing::new(recovery_code.unwrap_or_default());
    let key = zeroize::Zeroizing::new(master_key.unwrap_or_default());
    let command = match action.as_str() {
        "prepare" => SecurityCommand::Prepare {
            master: if key.is_empty() {
                None
            } else {
                Some(
                    synap_store::MasterKey::try_from_bytes(
                        synap_store::recovery::decode_key(&key)
                            .map_err(|_| json_error("invalid_key", "invalid master key"))?,
                    )
                    .map_err(|_| json_error("invalid_key", "invalid master key"))?,
                )
            },
        },
        "activate" => SecurityCommand::Activate {
            code,
            master: synap_store::MasterKey::try_from_bytes(
                synap_store::recovery::decode_key(&key)
                    .map_err(|_| json_error("invalid_key", "invalid master key"))?,
            )
            .map_err(|_| json_error("invalid_key", "invalid master key"))?,
        },
        "verify" => SecurityCommand::Verify { code },
        "backup" => SecurityCommand::Backup {
            code,
            destination: PathBuf::from(
                destination.ok_or_else(|| json_error("invalid_query", "destination required"))?,
            ),
        },
        _ => return Err(json_error("invalid_query", "unknown protection action")),
    };
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    if bridge.data_dir != data_dir {
        return Err(json_error("conflict", "vault changed"));
    }
    bridge
        .opened()?
        .security(command)
        .map(|v| v.to_string())
        .map_err(lib_error)
}

/// Local library management. Paths never reach the remote HTTP surface.
pub fn bridge_vault_maintenance(
    data_dir: String,
    action: String,
    argument: Option<String>,
    destination: Option<String>,
) -> Result<String, String> {
    use synap_engine::maintenance::{self, MaintenanceCommand};
    let dir = PathBuf::from(&data_dir);
    let argument = argument.unwrap_or_default();
    let direct = match action.as_str() {
        "inspect" => Some(maintenance::inspect(&dir)),
        "create" => Some(maintenance::create(&dir, &argument)),
        "restore" => Some(maintenance::restore(
            &dir,
            &PathBuf::from(destination.unwrap_or_default()),
        )),
        _ => None,
    };
    if let Some(result) = direct {
        return result
            .map(|value| value.to_string())
            .map_err(|e| json_error("maintenance", e));
    }
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    if bridge.data_dir != data_dir {
        return Err(json_error("conflict", "vault changed"));
    }
    let library = bridge.opened()?;
    let result = match action.as_str() {
        "export" => library.maintenance(MaintenanceCommand::Export(PathBuf::from(argument))),
        "import" => library.maintenance(MaintenanceCommand::PreviewImport(PathBuf::from(argument))),
        "backup" => library.maintenance(MaintenanceCommand::Backup(PathBuf::from(argument))),
        "diagnostics" => library.maintenance(MaintenanceCommand::Diagnostics),
        "apply" => library.draft(DraftCommand::Apply {
            id: argument,
            rebase: false,
        }),
        "discard" => library.draft(DraftCommand::Discard { id: argument }),
        _ => return Err(json_error("invalid_query", "unknown maintenance action")),
    };
    result.map(|value| value.to_string()).map_err(lib_error)
}

/// 关库:取消全部订阅,放掉引擎(库线程随之退出).
pub fn bridge_close_vault() {
    let mut bridge = match BRIDGE.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    if let Ok(ai) = bridge.ai() {
        ai.stop_worker();
        if let Ok(mut cfg) = ai.config.lock() {
            *cfg = AiConfigState::default();
        }
    }
    for (_, cancel) in bridge.subs.drain() {
        let _ = cancel.send(());
    }
    if let Some(library) = bridge.library.take() {
        library.close();
    }
    bridge.ai_by_vault.clear();
    bridge.opened_at = None;
}

/// `GET /v1/status` 的镜像.
pub fn bridge_status() -> Result<String, String> {
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    let library = bridge.opened()?;
    let root = library.root().map_err(|err| json_error("internal", err))?;
    let custody = library
        .custody()
        .map_err(|err| json_error("internal", err))?;
    let uptime_ms = bridge
        .opened_at
        .map(|t| t.elapsed().as_millis() as u64)
        .unwrap_or(0);
    drop(bridge);
    Ok(serde_json::json!({
        "service": "synap-bridge",
        "server_name": library_server_name(),
        "uptime_ms": uptime_ms,
        "root": root,
        "custody": custody,
    })
    .to_string())
}

fn library_server_name() -> String {
    BRIDGE
        .lock()
        .map(|bridge| bridge.server_name.clone())
        .unwrap_or_default()
}

/// `GET /v1/rows` 的镜像:同 limit/key/draft 语义,main 读走 `read_group`.
pub fn bridge_rows(
    projection: String,
    key_json: Option<String>,
    limit: u64,
    draft: Option<String>,
) -> Result<String, String> {
    if limit > 1000 {
        return Err(json_error("invalid_query", "limit must be at most 1000"));
    }
    let draft = non_empty(draft);
    if limit == 0 && draft.is_none() {
        return Ok(serde_json::json!({"rows": []}).to_string());
    }
    let prefix = match key_json {
        Some(text) if !text.trim().is_empty() => Some(
            serde_json::from_str(&text)
                .map_err(|err| json_error("invalid_query", format!("key is not JSON: {err}")))?,
        ),
        _ => None,
    };
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    if draft.is_some() {
        let rows = library
            .rows_in(&projection, prefix, limit as usize, draft.as_deref())
            .map_err(lib_error)?;
        return Ok(serde_json::json!({"rows": rows}).to_string());
    }
    let queries = serde_json::json!({
        "q": {
            "projection": projection,
            "prefix": prefix.unwrap_or(serde_json::Value::Null),
            "direction": "forward",
            "window": { "kind": "page", "limit": limit },
        }
    });
    let out = library.read_group(&queries).map_err(lib_error)?;
    let rows = out
        .get("results")
        .and_then(|r| r.get("q"))
        .and_then(|q| q.get("rows"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.get("value").cloned().unwrap_or(serde_json::Value::Null))
        .collect::<Vec<_>>();
    Ok(serde_json::json!({"rows": rows}).to_string())
}

/// `POST /v1/read` 的镜像:整组快照读,原样返回.
pub fn bridge_read(queries_json: String) -> Result<String, String> {
    let queries = parse_json(&queries_json)?;
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    // Existing callers send a map of named queries. A draft snapshot carries
    // its root alongside that map without reserving any user query names.
    let out = if queries.is_array() {
        let (draft, group): (String, serde_json::Value) = serde_json::from_value(queries)
            .map_err(|err| json_error("invalid_query", format!("invalid draft query: {err}")))?;
        library.read_group_in(&group, Some(&draft))
    } else {
        library.read_group(&queries)
    }.map_err(lib_error)?;
    Ok(out.to_string())
}

/// `GET /v1/entities/{id}` 的镜像.
pub fn bridge_get_entity(id: String, draft: Option<String>) -> Result<String, String> {
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    let out = match non_empty(draft) {
        Some(draft) => library.get_in(&id, Some(&draft)).map_err(lib_error)?,
        None => library.get_entity(&id).map_err(lib_error)?,
    };
    Ok(out.to_string())
}

/// `POST /v1/entities` 的镜像:201 形状 `{"id"}`.
pub fn bridge_create_entity(
    schema: String,
    args_json: String,
    draft: Option<String>,
) -> Result<String, String> {
    let args = parse_json(&args_json)?;
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    let id = match non_empty(draft) {
        Some(draft) => library
            .create_in(&schema, args, Some(&draft))
            .map_err(lib_error)?,
        None => library.create_entity(&schema, args).map_err(lib_error)?,
    };
    Ok(serde_json::json!({"id": id}).to_string())
}

/// Append a tombstone on the selected root, mirroring HTTP DELETE.
pub fn bridge_delete_entity(id: String, draft: Option<String>) -> Result<String, String> {
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    library
        .delete_in(&id, draft.as_deref())
        .map_err(lib_error)?;
    Ok(serde_json::json!({"id": id, "deleted": true}).to_string())
}

/// `POST /v1/entities/{id}/calls` 的镜像.
pub fn bridge_call_entity(
    id: String,
    trait_name: String,
    method: String,
    args_json: String,
    draft: Option<String>,
) -> Result<String, String> {
    let args = parse_json(&args_json)?;
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    match non_empty(draft) {
        Some(draft) => library
            .call_in(&id, &trait_name, &method, args, Some(&draft))
            .map_err(lib_error)?,
        None => library
            .call_entity(&id, &trait_name, &method, args)
            .map_err(lib_error)?,
    }
    Ok(serde_json::json!({"id": id}).to_string())
}

/// `GET /v1/catalog|describe|schemas|traits|projections|views` 的镜像.
/// `kind`: `catalog` | `describe` | `schema` | `trait` | `projection` | `view`.
pub fn bridge_metadata(
    kind: String,
    id: Option<String>,
    draft: Option<String>,
) -> Result<String, String> {
    let query = match kind.as_str() {
        "catalog" => MetadataQuery::Catalog,
        "describe" => MetadataQuery::Describe,
        "schema" => MetadataQuery::Schema(required_id(id, "schema id")?),
        "trait" => MetadataQuery::Trait(required_id(id, "trait id")?),
        "projection" => MetadataQuery::Projection(required_id(id, "projection name")?),
        "component" => MetadataQuery::Component(required_id(id, "component id")?),
        "plugin_source" => MetadataQuery::PluginSource(required_id(id, "plugin id")?),
        "view" => MetadataQuery::View(required_id(id, "view id")?),
        other => {
            return Err(json_error(
                "invalid_query",
                format!("unknown metadata kind: {other}"),
            ))
        }
    };
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    let out = library
        .metadata(query, non_empty(draft).as_deref())
        .map_err(lib_error)?;
    Ok(out.to_string())
}

fn required_id(id: Option<String>, what: &str) -> Result<String, String> {
    match id.map(|id| id.trim().to_owned()) {
        Some(id) if !id.is_empty() => Ok(id),
        _ => Err(json_error("invalid_query", format!("{what} is required"))),
    }
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.and_then(|text| {
        let text = text.trim().to_owned();
        (!text.is_empty()).then_some(text)
    })
}

/// Stage removal in an explicit draft, returning its reviewable changeset.
pub fn bridge_stage_remove_view(draft: String, view: String) -> Result<String, String> {
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    Ok(library
        .stage_remove_view(&draft, &view)
        .map_err(lib_error)?
        .to_string())
}

/// `POST /v1/plugins` 的镜像.
pub fn bridge_plugin(
    source: String,
    install: bool,
    draft: Option<String>,
) -> Result<String, String> {
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    let out = library
        .plugin(&source, install, non_empty(draft).as_deref())
        .map_err(lib_error)?;
    Ok(out.to_string())
}

/// drafts 一组的镜像.`action` 与 CLI/HTTP 同词表:
/// `open|list|changeset|undo|apply|discard|batch`.
/// 校验走 `DraftAction::parse` + `DraftCommand::from_parts`,与各 surface 共用.
#[allow(clippy::too_many_arguments)]
pub fn bridge_draft(
    action: String,
    id: Option<String>,
    n: Option<u32>,
    rebase: bool,
    limit: u64,
    ops_json: Option<String>,
) -> Result<String, String> {
    let action = DraftAction::parse(action.trim())
        .ok_or_else(|| json_error("invalid_query", "unknown draft action"))?;
    let ops = match ops_json {
        Some(text) if !text.trim().is_empty() => Some(parse_json(&text)?),
        _ => None,
    };
    let id = non_empty(id);
    let command = DraftCommand::from_parts(action, id.as_deref(), n, rebase, limit as usize, ops)
        .map_err(lib_error)?;
    let library = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?
        .opened()?;
    let out = library.draft(command).map_err(lib_error)?;
    Ok(out.to_string())
}

fn snapshot_frame(sub_id: u64, out: &serde_json::Value) -> String {
    serde_json::json!({
        "type": "snapshot",
        "id": sub_id,
        "snapshot": out.get("snapshot"),
        "results": out.get("results"),
    })
    .to_string()
}

/// `WS /v1/watch` 的镜像:同一订阅模型的单订阅版.
/// 首帧整窗快照,后续帧同形(`type`/`snapshot`/`results`);
/// 错误帧 `{"type":"error","id","error":{"code","message"}}` 与 WS 逐字节同形,
/// 订阅错误只终止该订阅.取消用 `bridge_watch_cancel`,与 WS `unsubscribe` 对应.
///
/// `sub_id` 由 Dart 侧分配(`RangeStore` 每代唯一),取消时原样带回.
pub fn bridge_watch_start(sink: StreamSink<String>, sub_id: u64, queries_json: String) {
    let queries = match parse_json(&queries_json) {
        Ok(queries) => queries,
        Err(err) => {
            let _ = sink.add(json_error_frame(sub_id, "invalid_query", err));
            return;
        }
    };
    let library = match BRIDGE
        .lock()
        .map(|bridge| bridge.opened())
        .unwrap_or_else(|_| Err(json_error("internal", "bridge lock")))
    {
        Ok(library) => library,
        Err(err) => {
            let _ = sink.add(err);
            return;
        }
    };
    let mut bridge = match BRIDGE.lock() {
        Ok(guard) => guard,
        Err(_) => {
            let _ = sink.add(json_error_frame(sub_id, "internal", "bridge lock"));
            return;
        }
    };
    if let Some(previous) = bridge.subs.remove(&sub_id) {
        let _ = previous.send(());
    }
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    bridge.subs.insert(sub_id, cancel_tx);
    let mut roots = library.subscribe_main();
    bridge.rt.spawn(async move {
        // 首帧:直接读,不等唤醒(与 WS 订阅后首帧同语义).
        let first = match library.read_group(&queries) {
            Ok(out) => out,
            Err(err) => {
                let _ = sink.add(json_error_frame(
                    sub_id,
                    synap_surface::error_code(err.status),
                    err.message,
                ));
                return;
            }
        };
        if sink.add(snapshot_frame(sub_id, &first)).is_err() {
            return;
        }
        let mut last = Some(first);
        let mut cancel = cancel_rx;
        loop {
            tokio::select! {
                _ = &mut cancel => break,
                changed = roots.changed() => {
                    if changed.is_err() {
                        break; // 库关了,订阅随之结束.
                    }
                    roots.borrow_and_update();
                    match library.read_group(&queries) {
                        Ok(out) => {
                            if last.as_ref() != Some(&out) {
                                last = Some(out.clone());
                                if sink.add(snapshot_frame(sub_id, &out)).is_err() {
                                    break;
                                }
                            }
                        }
                        Err(err) => {
                            // 更新失败只报本帧,保留旧画面等下一次根变化(与 WS 语义一致).
                            if sink.add(json_error_frame(
                                sub_id,
                                synap_surface::error_code(err.status),
                                err.message,
                            )).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    });
}

/// 取消 `bridge_watch_start` 建的订阅.与 WS `unsubscribe` 对应;
/// 取消即释放该区间的 GC Root(007 §一末).
pub fn bridge_watch_cancel(sub_id: u64) {
    let cancel = BRIDGE.lock().map(|mut bridge| bridge.subs.remove(&sub_id));
    if let Ok(Some(cancel)) = cancel {
        let _ = cancel.send(());
    }
}

fn json_error_frame(sub_id: u64, code: &str, message: impl Into<String>) -> String {
    let message: String = message.into();
    serde_json::json!({
        "type": "error",
        "id": sub_id,
        "error": {"code": code, "message": message},
    })
    .to_string()
}

/// 配置并启停进程内 AI 队列 Worker（013）。
pub fn bridge_ai_configure(
    data_dir: String,
    enabled: bool,
    base_url: String,
    api_key: String,
    model: String,
) -> Result<String, String> {
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    if bridge.data_dir != data_dir {
        return Err(json_error(
            "stale_session",
            "the selected vault has changed",
        ));
    }
    let ai = bridge.ai()?;
    {
        let mut cfg = ai
            .config
            .lock()
            .map_err(|_| json_error("internal", "ai lock"))?;
        *cfg = AiConfigState {
            enabled,
            base_url,
            api_key,
            model,
        };
    }
    ai.restart_worker(
        &bridge.rt,
        bridge.library.clone(),
        bridge.server_name.clone(),
    );
    let cfg = ai
        .config
        .lock()
        .map_err(|_| json_error("internal", "ai lock"))?;
    Ok(ai.store.snapshot_json(&cfg))
}

/// 读当前 AI 配置与队列快照。
pub fn bridge_ai_status() -> Result<String, String> {
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    let ai = bridge.ai()?;
    let cfg = ai
        .config
        .lock()
        .map_err(|_| json_error("internal", "ai lock"))?;
    Ok(ai.store.snapshot_json(&cfg))
}

/// 将场景终端输入 0ms 写入 AI 异步队列。
pub fn bridge_ai_enqueue(
    scene_id: String,
    scene_title: Option<String>,
    text: String,
    intent_hint: Option<String>,
) -> Result<String, String> {
    let hint = match intent_hint.as_deref().unwrap_or("auto") {
        "answer" => IntentHint::Answer,
        "ingest" => IntentHint::Ingest,
        "create" => IntentHint::Create,
        "migrate" => IntentHint::Migrate,
        _ => IntentHint::Auto,
    };
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    let ai = bridge.ai()?;
    let entry = ai
        .enqueue(scene_id, scene_title, text, hint)
        .map_err(|e| json_error("terminal", e))?;
    serde_json::to_string(&entry).map_err(|e| json_error("internal", e.to_string()))
}

/// 订阅 AI 队列与实时工具调用轨迹。
pub fn bridge_ai_watch_start(sink: StreamSink<String>, sub_id: u64) {
    let Ok(bridge) = BRIDGE.lock() else { return };
    let Ok(ai) = bridge.ai() else { return };
    let cfg = match ai.config.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    ai.store.add_watcher(sub_id, sink, &cfg);
}

/// 取消 AI 队列订阅。
pub fn bridge_ai_watch_cancel(sub_id: u64) {
    if let Ok(bridge) = BRIDGE.lock() {
        for ai in bridge.ai_by_vault.values() {
            ai.store.remove_watcher(sub_id);
        }
    }
}

/// 对 `awaiting_review` 的 AI 草稿执行人工操作：`apply` | `discard` | `revise`。
pub fn bridge_ai_draft_action(
    item_id: String,
    action: String,
    follow_up: Option<String>,
) -> Result<String, String> {
    let bridge = BRIDGE
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))?;
    let ai = bridge.ai()?;
    let library = bridge.opened()?;
    ai.draft_action(&library, &item_id, &action, follow_up)
        .map_err(|msg| json_error("internal", msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    static SESSION_TEST: Mutex<()> = Mutex::new(());

    /// bridge 与 HTTP 同颗粒度:同一动作的输出形状必须能互相替换.
    /// 错误帧的 `code` 走同一张表,快照帧的键与 WS 逐字节同形.
    #[test]
    fn error_and_snapshot_frames_match_wire() {
        let err = lib_error(LibraryError {
            status: 409,
            message: "stale".to_owned(),
        });
        let parsed: serde_json::Value = serde_json::from_str(&err).unwrap();
        assert_eq!(parsed["error"]["code"], "stale_cursor");

        let snapshot = snapshot_frame(
            7,
            &serde_json::json!({"snapshot": "abc", "results": {"q": 1}}),
        );
        let parsed: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
        assert_eq!(parsed["type"], "snapshot");
        assert_eq!(parsed["id"], 7);
        assert_eq!(parsed["results"], serde_json::json!({"q": 1}));
    }

    #[test]
    fn bridge_metadata_carries_a_view_by_id() {
        let _session = SESSION_TEST.lock().unwrap();
        use std::sync::atomic::{AtomicU64, Ordering};

        const VIEW_PLUGIN: &str = r#"
plugin "test.coffee" { api = 1 }
trait "test.coffee/Brew@1" { read = { ratio = "float" } }
schema "test.coffee/brew" { fields = { ratio = "float" } }
impl "test.coffee/Brew@1" {
  schema = "test.coffee/brew@1",
  extract = function(r) return { ratio = r.ratio } end,
}
view "test.coffee/brew_card@1" {
  match = { schema = "test.coffee/brew@1", traits = { "test.coffee/Brew@1" } },
  slot = "body",
  density = { "card", "page" },
  label = "萃取参数",
  render = ui.col({ gap = "sm" }, {
    ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
  }),
}
"#;

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "synap-bridge-views-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();

        bridge_open_vault(dir.display().to_string(), "test".to_owned()).expect("open vault");
        bridge_plugin(VIEW_PLUGIN.to_owned(), true, None).expect("install view plugin");

        let catalog = bridge_metadata("catalog".to_owned(), None, None).expect("catalog");
        let catalog: serde_json::Value = serde_json::from_str(&catalog).unwrap();
        assert!(
            catalog["views"]
                .as_array()
                .unwrap()
                .iter()
                .any(|view| view["id"] == "test.coffee/brew_card@1"),
            "{catalog}"
        );

        let detail = bridge_metadata(
            "view".to_owned(),
            Some("test.coffee/brew_card@1".to_owned()),
            None,
        )
        .expect("view detail");
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["slot"], serde_json::json!("body"));
        assert_eq!(detail["render"]["$node"], serde_json::json!("col"));

        let missing = bridge_metadata(
            "view".to_owned(),
            Some("test.coffee/missing@1".to_owned()),
            None,
        )
        .expect_err("an unknown view is an error");
        let missing: serde_json::Value = serde_json::from_str(&missing).unwrap();
        assert!(missing["error"]["message"]
            .as_str()
            .unwrap()
            .contains("test.coffee/missing@1"));

        let no_id = bridge_metadata("view".to_owned(), None, None).expect_err("id is required");
        let no_id: serde_json::Value = serde_json::from_str(&no_id).unwrap();
        assert_eq!(no_id["error"]["code"], serde_json::json!("invalid_query"));

        bridge_close_vault();
    }

    #[test]
    fn bridge_delete_preserves_an_explicit_draft_target() {
        let _session = SESSION_TEST.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("synap-bridge-delete-{}", synap_core::EntityId::new()));
        bridge_open_vault(dir.display().to_string(), "test".into()).unwrap();
        let library = BRIDGE.lock().unwrap().opened().unwrap();
        library
            .plugin(
                r#"plugin "notes" { api = 1 }
            schema "notes/test" { fields = { title = "text" } }"#,
                true,
                None,
            )
            .unwrap();
        let id = library
            .create_entity("notes/test@1", serde_json::json!({"title":"note"}))
            .unwrap();
        assert_eq!(library.delete_in(&id, Some("")).unwrap_err().status, 400);
        let draft = library.draft(DraftCommand::Open).unwrap();
        let draft = draft["id"].as_str().unwrap();
        let out = bridge_delete_entity(id.clone(), Some(draft.into())).unwrap();
        assert_eq!(
            parse_json(&out).unwrap(),
            serde_json::json!({"id":id, "deleted":true})
        );
        assert_eq!(library.get_in(&id, Some(draft)).unwrap()["deleted"], true);
        assert_eq!(library.get_entity(&id).unwrap()["deleted"], false);
        assert!(bridge_delete_entity(id.clone(), Some(String::new())).is_err());
        library.delete_entity(&id).unwrap();
        assert_eq!(library.delete_in(&id, None).unwrap_err().status, 409);
        drop(library);
        bridge_close_vault();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn worker_configuration_is_scoped_to_the_open_vault() {
        let _session = SESSION_TEST.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("synap-worker-settings-{}", std::process::id()));
        let first = root.join("first").display().to_string();
        let second = root.join("second").display().to_string();
        bridge_open_vault(first.clone(), "first".into()).unwrap();
        bridge_ai_configure(
            first.clone(),
            false,
            "https://example.test".into(),
            "test-key".into(),
            "test-model".into(),
        )
        .unwrap();
        bridge_ai_enqueue("scene".into(), None, "first vault".into(), None).unwrap();
        bridge_close_vault();
        bridge_open_vault(second, "second".into()).unwrap();
        assert!(
            bridge_ai_configure(first.clone(), false, String::new(), String::new(), String::new()).is_err()
        );
        let status: serde_json::Value = serde_json::from_str(&bridge_ai_status().unwrap()).unwrap();
        assert_eq!(status["config"]["has_api_key"], false);
        assert!(status["entries"].as_array().unwrap().is_empty());
        bridge_close_vault();
        bridge_open_vault(first, "first".into()).unwrap();
        let restored: serde_json::Value = serde_json::from_str(&bridge_ai_status().unwrap()).unwrap();
        assert_eq!(restored["entries"][0]["text"], "first vault");
        assert_eq!(restored["entries"][0]["status"], "pending");
        bridge_close_vault();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn draft_action_vocabulary_matches_http() {
        assert!(DraftAction::parse("batch").is_some());
        assert!(DraftAction::parse("BATCH").is_none());
        let command =
            DraftCommand::from_parts(DraftAction::Batch, Some("d1"), None, false, 20, None);
        assert!(command.is_err());
    }
}
