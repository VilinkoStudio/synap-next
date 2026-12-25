//! `synap-bridge`:唯一的 FFI 薄层,http 颗粒度的镜像.
//!
//! 路由对照表(`crates/synap-http/src/api.rs` `library_routes`):
//!
//! | HTTP | bridge fn |
//! |---|---|
//! | `GET /v1/status` | `bridge_status` |
//! | `GET /v1/rows` | `bridge_rows` (同 limit/key/draft 语义,含 `limit=0` 空页) |
//! | `GET /v1/search` | `bridge_search` |
//! | `POST /v1/read` | `bridge_read` (同一 `{"queries","draft"?}` 请求体) |
//! | `GET /v1/capabilities` | `bridge_capabilities` |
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
use synap_net::{FaultKind, RelayStatus, SyncConfig};
use synap_pool::{Coordinator, Trouble};
use synap_surface::{
    capabilities, draft_target, page_limit, required_draft_id, DraftAction, DraftCommand, Library,
    LibraryError, MetadataQuery, VaultFacts, WritingCommand, DEFAULT_ROWS_LIMIT,
    DEFAULT_SEARCH_LIMIT,
};
use tokio::sync::{watch, Notify};

/// FRB codegen 入口:普通 pub fn 即可被扫到,不需要手写 extern C.
/// 所有载荷都是 JSON 字符串:进出与 HTTP body 同形,Dart 侧同一个解析器.

struct Bridge {
    rt: tokio::runtime::Runtime,
    ai_by_vault: HashMap<String, Arc<AiRuntime>>,
    opened_at: Option<Instant>,
    server_name: String,
    data_dir: String,
    library: Option<std::sync::Arc<EngineLibrary>>,
    sync_session: u64,
    pool: Option<Result<Arc<Coordinator>, Trouble>>,
    relay_changes: watch::Sender<()>,
    peers: HashMap<String, SyncPeer>,
    subs: HashMap<u64, WatchSub>,
}

struct SyncPeer {
    // Keep the stop channel open for the lifetime of this peer.
    _stop: watch::Sender<()>,
    status: watch::Receiver<RelayStatus>,
    nudge: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for SyncPeer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 一条 watch 订阅的两端：取消信号（让循环退出）与任务句柄（保证
/// “取消/关库后不再有事件”，不必等下一次根变化才看到退出）。
struct WatchSub {
    cancel: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl WatchSub {
    /// 取消并结束任务：`abort` 只在 await 点生效，正在跑的阻塞读结果会被
    /// 丢弃，从而不会在取消之后再往 sink 里写一帧。
    fn stop(self) {
        let _ = self.cancel.send(());
        self.task.abort();
    }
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
                "not_open",
                "vault is not open; call bridge_open_vault first",
            )
        })
    }
}

/// The bridge state, or the one error that explains why it could not start.
///
/// Building the shared tokio runtime is the only fallible part of process
/// initialization; it is reported to Dart through the same JSON error
/// envelope instead of aborting the process.
static BRIDGE: LazyLock<Result<Mutex<Bridge>, String>> = LazyLock::new(init_bridge);

fn init_bridge() -> Result<Mutex<Bridge>, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .thread_name("synap-bridge-rt")
        .enable_all()
        .build()
        .map_err(|err| json_error("internal", format!("bridge runtime unavailable: {err}")))?;
    Ok(Mutex::new(Bridge {
        ai_by_vault: HashMap::new(),
        rt,
        opened_at: None,
        server_name: String::new(),
        data_dir: String::new(),
        library: None,
        sync_session: 0,
        pool: None,
        relay_changes: watch::channel(()).0,
        peers: HashMap::new(),
        subs: HashMap::new(),
    }))
}

fn bridge_state() -> Result<std::sync::MutexGuard<'static, Bridge>, String> {
    let mutex = BRIDGE.as_ref().map_err(|err| err.clone())?;
    mutex
        .lock()
        .map_err(|_| json_error("internal", "bridge lock"))
}

/// 错误统一形状,与 WS error 帧同形:`{"error":{"code","message","retryable","committed"}}`.
/// `code` 与 HTTP/WS 共用一张表;领域错误从 `LibraryError` 原样带出.
fn json_error(code: &str, message: impl Into<String>) -> String {
    serde_json::json!({"error": {
        "code": code,
        "message": message.into(),
        "retryable": false,
        "committed": false,
    }})
    .to_string()
}

fn lib_error(err: LibraryError) -> String {
    err.to_json().to_string()
}

/// FFI 侧不做第二套目标规则：`None` 才是 main，空串/纯空白交给
/// `synap_surface::draft_target` 报 400，有效 id 原样（不 trim）传给库。
fn target(draft: &Option<String>) -> Result<Option<&str>, String> {
    draft_target(draft.as_deref()).map_err(lib_error)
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
    let mut bridge = bridge_state()?;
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
    match AiRuntime::open(session.library.clone(), session.device_id) {
        Ok(ai) => {
            bridge.ai_by_vault.insert(data_dir.clone(), Arc::new(ai));
        }
        Err(error) => eprintln!("terminal unavailable: {error}"),
    }
    bridge.opened_at = Some(Instant::now());
    bridge.server_name = name.clone();
    let pool = Coordinator::open(
        session.library.clone(),
        std::path::Path::new(&data_dir),
        session.device_id,
        bridge.rt.handle().clone(),
    );
    bridge.pool = Some(pool.map(Arc::new));
    bridge.data_dir = data_dir;
    bridge.library = Some(session.library);
    bridge.sync_session += 1;

    Ok(serde_json::json!({
        "created": created,
        "server_name": name,
        "device_id": session.device_id.to_string(),
        "sync_session": bridge.sync_session.to_string(),
    })
    .to_string())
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
    let bridge = bridge_state()?;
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
    expected_root: Option<String>,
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
    let bridge = bridge_state()?;
    if bridge.data_dir != data_dir {
        return Err(json_error("conflict", "vault changed"));
    }
    let library = bridge.opened()?;
    let result = match action.as_str() {
        "export" => library.maintenance(MaintenanceCommand::Export(PathBuf::from(argument))),
        "import" => library.maintenance(MaintenanceCommand::PreviewImport(PathBuf::from(argument))),
        "backup" => library.maintenance(MaintenanceCommand::Backup(PathBuf::from(argument))),
        "diagnostics" => library.maintenance(MaintenanceCommand::Diagnostics),
        "apply" => {
            let root = expected_root
                .filter(|root| !root.trim().is_empty())
                .ok_or_else(|| {
                    json_error(
                        "invalid_query",
                        "expected_root is required to apply an import preview",
                    )
                })?;
            library.draft(DraftCommand::ApplyIfCurrent {
                id: required_draft_id(Some(&argument))
                    .map_err(lib_error)?
                    .to_owned(),
                rebase: false,
                root,
            })
        }
        "discard" => library.draft(DraftCommand::Discard {
            id: required_draft_id(Some(&argument))
                .map_err(lib_error)?
                .to_owned(),
        }),
        _ => return Err(json_error("invalid_query", "unknown maintenance action")),
    };
    result.map(|value| value.to_string()).map_err(lib_error)
}

/// 关库:取消全部订阅,放掉引擎(库线程随之退出).
pub fn bridge_close_vault() {
    let mut bridge = match bridge_state() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    if let Ok(ai) = bridge.ai() {
        ai.stop_worker();
        if let Ok(mut cfg) = ai.config.lock() {
            *cfg = AiConfigState::default();
        }
    }
    bridge.peers.clear();
    for (_, sub) in bridge.subs.drain() {
        sub.stop();
    }
    // 先和对端道别、停掉收发，再关库线程；否则会话还握着库，重开时文件锁未放。
    if let Some(Ok(pool)) = bridge.pool.take() {
        bridge.rt.block_on(pool.close());
    }
    if let Some(library) = bridge.library.take() {
        library.close();
    }
    bridge.ai_by_vault.clear();
    bridge.opened_at = None;
}

/// 设置页拿着旧库的连接号时不再受理，重开同一个路径也算换过库。
fn check_session(bridge: &Bridge, session: &str) -> Result<(), String> {
    if bridge.library.is_some() && session.parse::<u64>().ok() == Some(bridge.sync_session) {
        return Ok(());
    }
    Err(trouble_error(Trouble::Closed))
}

/// `error.code` 就是 [`Trouble`] 的代码，措辞由客户端决定。
fn trouble_error(trouble: Trouble) -> String {
    json_error(trouble.code(), "device sync")
}

fn pool_for(bridge: &Bridge, session: &str) -> Result<Arc<Coordinator>, String> {
    check_session(bridge, session)?;
    match &bridge.pool {
        Some(Ok(pool)) => Ok(pool.clone()),
        Some(Err(trouble)) => Err(trouble_error(*trouble)),
        None => Err(trouble_error(Trouble::Closed)),
    }
}

/// Local administration only. Invitations never enter the database or the status stream.
pub fn bridge_pool(session: String, request: String) -> Result<String, String> {
    let (pool, rt) = {
        let bridge = bridge_state()?;
        (pool_for(&bridge, &session)?, bridge.rt.handle().clone())
    };
    // 命令会等对端或磁盘。这时不能占着整个桥，否则读写内容也要跟着等。
    rt.block_on(pool.command(&request)).map_err(trouble_error)
}

/// Invalidate the current snapshot; fetch it on the session-scoped command path.
pub fn bridge_pool_watch(sink: StreamSink<String>, session: String, sub_id: u64) {
    let Ok(mut bridge) = bridge_state() else {
        return;
    };
    if check_session(&bridge, &session).is_err() {
        return;
    }
    let mut changes = pool_for(&bridge, &session)
        .ok()
        .map(|pool| pool.subscribe());
    let mut relays = bridge.relay_changes.subscribe();
    let (cancel, mut stop) = tokio::sync::oneshot::channel();
    let task = bridge.rt.spawn(async move {
        if sink.add("pool".into()).is_err() { return; }
        loop {
            let source = tokio::select! {
                _ = &mut stop => return,
                changed = async { changes.as_mut().unwrap().changed().await }, if changes.is_some() => {
                    if changed.is_err() { return; }
                    "pool"
                },
                changed = relays.changed() => {
                    if changed.is_err() { return; }
                    "relay"
                },
            };
            if sink.add(source.into()).is_err() { break; }
        }
    });
    if let Some(previous) = bridge.subs.insert(sub_id, WatchSub { cancel, task }) {
        previous.stop();
    }
}

/// Manage local relay connections. A stale settings dialog must not be able to
/// start a transfer after a vault switch, even when reopening the same path.
pub fn bridge_sync(
    session: String,
    action: String,
    id: Option<String>,
    url: Option<String>,
    api_key: Option<String>,
) -> Result<String, String> {
    let mut bridge = bridge_state()?;
    check_session(&bridge, &session)?;
    let peer_id = || {
        id.filter(|id| !id.trim().is_empty())
            .ok_or_else(|| trouble_error(Trouble::Request))
    };
    match action.as_str() {
        "start" => {
            let id = peer_id()?;
            let config = SyncConfig {
                relay_url: url.unwrap_or_default(),
                api_key: api_key.filter(|key| !key.is_empty()),
                poll_secs: 3,
            };
            config
                .validate()
                .map_err(|err| json_error(FaultKind::Address.code(), err))?;
            let library = bridge.opened()?;
            let (stop, stop_rx) = watch::channel(());
            let (tx, status) = watch::channel(RelayStatus::connecting());
            let nudge = Arc::new(Notify::new());
            bridge.peers.remove(&id);
            let mut updates = status.clone();
            let relay_changes = bridge.relay_changes.clone();
            let sync = synap_net::run_sync(library, config, stop_rx, nudge.clone(), tx);
            let task = bridge.rt.spawn(async move {
                tokio::pin!(sync);
                loop {
                    tokio::select! {
                        _ = &mut sync => break,
                        changed = updates.changed() => {
                            if changed.is_err() { break; }
                            relay_changes.send_replace(());
                        }
                    }
                }
            });
            bridge.peers.insert(
                id,
                SyncPeer {
                    _stop: stop,
                    status,
                    nudge,
                    task,
                },
            );
        }
        "stop" => {
            bridge.peers.remove(&peer_id()?);
        }
        // 网络恢复、回到前台或用户点了重试：不等退避，马上再试。
        "nudge" => bridge
            .peers
            .values()
            .for_each(|peer| peer.nudge.notify_one()),
        "status" => {}
        _ => return Err(trouble_error(Trouble::Request)),
    }

    let mut peers = serde_json::Map::with_capacity(bridge.peers.len());
    for (id, peer) in &bridge.peers {
        let state = if peer.task.is_finished() {
            serde_json::json!({"state": "stopped"})
        } else {
            serde_json::json!(&*peer.status.borrow())
        };
        peers.insert(id.clone(), state);
    }
    Ok(serde_json::json!({"peers": peers}).to_string())
}

/// `GET /v1/status` 的镜像.
pub fn bridge_status() -> Result<String, String> {
    let bridge = bridge_state()?;
    let library = bridge.opened()?;
    let root = library.root().map_err(|err| json_error("internal", err))?;
    let custody = library
        .custody()
        .map_err(|err| json_error("internal", err))?;
    let volume_bytes = library
        .volume_bytes()
        .map_err(|err| json_error("internal", err))?;
    let uptime_ms = bridge
        .opened_at
        .map(|t| t.elapsed().as_millis() as u64)
        .unwrap_or(0);
    drop(bridge);
    let mut status = serde_json::json!({
        "service": "synap-bridge",
        "server_name": library_server_name(),
        "uptime_ms": uptime_ms,
        "root": root,
        "custody": custody,
    });
    if let Some(bytes) = volume_bytes {
        status["volume_bytes"] = serde_json::json!(bytes);
    }
    Ok(status.to_string())
}

fn library_server_name() -> String {
    bridge_state()
        .map(|bridge| bridge.server_name.clone())
        .unwrap_or_default()
}

/// `GET /v1/capabilities` 的镜像:与 HTTP 共用同一张声明表.
pub fn bridge_capabilities() -> Result<String, String> {
    Ok(capabilities().to_string())
}

/// `GET /v1/rows` 的镜像:同 limit/key/draft 语义,main 读走 `read_group`.
pub fn bridge_rows(
    projection: String,
    key_json: Option<String>,
    limit: u64,
    draft: Option<String>,
) -> Result<String, String> {
    // 先校验目标：空串/纯空白不是 main，也不能换成一个空页。
    let draft = target(&draft)?;
    let limit = match limit {
        // `limit=0` is the one compatibility empty page; every other value
        // goes through the shared default/upper-bound table.
        0 => 0,
        other => page_limit(
            Some(
                usize::try_from(other)
                    .map_err(|_| json_error("invalid_query", "limit is too large"))?,
            ),
            DEFAULT_ROWS_LIMIT,
        )
        .map_err(lib_error)?,
    };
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
    let library = bridge_state()?.opened()?;
    if draft.is_some() {
        let rows = library
            .rows_in(&projection, prefix, limit, draft.as_deref())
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

/// One `POST /v1/read` body: the same `{"queries","draft"?}` object the App
/// REST surface accepts. `queries` is the map of named queries.
#[derive(Debug, serde::Deserialize)]
struct ReadRequest {
    queries: serde_json::Value,
    #[serde(default)]
    draft: Option<String>,
}

/// `POST /v1/read` 的镜像:整组快照读,原样返回.
pub fn bridge_read(body_json: String) -> Result<String, String> {
    let body: ReadRequest = serde_json::from_str(&body_json).map_err(|err| {
        json_error(
            "invalid_query",
            format!("read body must be {{\"queries\": …, \"draft\": …}}: {err}"),
        )
    })?;
    let draft = target(&body.draft)?;
    let library = bridge_state()?.opened()?;
    let out = library
        .read_group_in(&body.queries, draft)
        .map_err(lib_error)?;
    Ok(out.to_string())
}

/// `GET /v1/search` 的镜像:同一 `limit`/`draft` 规则.
pub fn bridge_search(
    query: String,
    limit: Option<u64>,
    draft: Option<String>,
) -> Result<String, String> {
    let draft = target(&draft)?;
    let limit = page_limit(
        limit
            .map(usize::try_from)
            .transpose()
            .map_err(|_| json_error("invalid_query", "limit is too large"))?,
        DEFAULT_SEARCH_LIMIT,
    )
    .map_err(lib_error)?;
    let library = bridge_state()?.opened()?;
    let results = library.search(&query, limit, draft).map_err(lib_error)?;
    Ok(serde_json::json!({ "results": results }).to_string())
}

/// `GET /v1/entities/{id}` 的镜像.
pub fn bridge_get_entity(id: String, draft: Option<String>) -> Result<String, String> {
    let library = bridge_state()?.opened()?;
    let out = match target(&draft)? {
        Some(draft) => library.get_in(&id, Some(draft)).map_err(lib_error)?,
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
    let library = bridge_state()?.opened()?;
    let id = match target(&draft)? {
        Some(draft) => library
            .create_in(&schema, args, Some(draft))
            .map_err(lib_error)?,
        None => library.create_entity(&schema, args).map_err(lib_error)?,
    };
    Ok(serde_json::json!({"id": id}).to_string())
}

/// Append a tombstone on the selected root, mirroring HTTP DELETE.
pub fn bridge_delete_entity(id: String, draft: Option<String>) -> Result<String, String> {
    let library = bridge_state()?.opened()?;
    let draft = target(&draft)?;
    library.delete_in(&id, draft).map_err(lib_error)?;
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
    let library = bridge_state()?.opened()?;
    match target(&draft)? {
        Some(draft) => library
            .call_in(&id, &trait_name, &method, args, Some(draft))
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
    let library = bridge_state()?.opened()?;
    let draft = target(&draft)?;
    let out = library.metadata(query, draft).map_err(lib_error)?;
    Ok(out.to_string())
}

fn required_id(id: Option<String>, what: &str) -> Result<String, String> {
    match id.map(|id| id.trim().to_owned()) {
        Some(id) if !id.is_empty() => Ok(id),
        _ => Err(json_error("invalid_query", format!("{what} is required"))),
    }
}

/// Stage removal in an explicit draft, returning its reviewable changeset.
pub fn bridge_stage_remove_view(draft: String, view: String) -> Result<String, String> {
    let draft = required_draft_id(Some(&draft)).map_err(lib_error)?;
    let library = bridge_state()?.opened()?;
    Ok(library
        .stage_remove_view(draft, &view)
        .map_err(lib_error)?
        .to_string())
}

/// `POST /v1/plugins` 的镜像.
pub fn bridge_plugin(
    source: String,
    install: bool,
    draft: Option<String>,
) -> Result<String, String> {
    let library = bridge_state()?.opened()?;
    let draft = target(&draft)?;
    let out = library.plugin(&source, install, draft).map_err(lib_error)?;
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
    expected_root: Option<String>,
) -> Result<String, String> {
    let action = DraftAction::parse(action.trim())
        .ok_or_else(|| json_error("invalid_query", "unknown draft action"))?;
    let ops = match ops_json {
        Some(text) if !text.trim().is_empty() => Some(parse_json(&text)?),
        _ => None,
    };
    // 目标与发布规则都只在 `DraftCommand::from_parts` 一处：空串/纯空白是
    // 400，`apply` 没有审核根也是 400，不做 trim 后别名、也不退回无条件发布。
    let limit =
        usize::try_from(limit).map_err(|_| json_error("invalid_query", "limit is too large"))?;
    let command = DraftCommand::from_parts(
        action,
        id.as_deref(),
        n,
        rebase,
        limit,
        expected_root.as_deref(),
        ops,
    )
    .map_err(lib_error)?;
    let library = bridge_state()?.opened()?;
    let out = library.draft(command).map_err(lib_error)?;
    Ok(out.to_string())
}

/// `POST /v1/writings` 的镜像：工作稿的自动保存、恢复、放弃和正式保存。
pub fn bridge_writing(command_json: String) -> Result<String, String> {
    let command = WritingCommand::parse(parse_json(&command_json)?).map_err(lib_error)?;
    let library = bridge_state()?.opened()?;
    let out = library.writing(command).map_err(lib_error)?;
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

/// 订阅帧出口。生产实现是 FRB 的 `StreamSink<String>`；测试用通道实现，
/// 走的是同一段转发逻辑（生产与测试之间没有第二套分支）。
trait WatchSink: Send + 'static {
    /// 发送一帧；返回 `false` 表示接收端已消失，该订阅应当结束。
    fn emit(&self, frame: String) -> bool;
}

impl WatchSink for StreamSink<String> {
    fn emit(&self, frame: String) -> bool {
        self.add(frame).is_ok()
    }
}

/// `WS /v1/watch` 的镜像:同一订阅模型的单订阅版.契约与
/// `crates/synap-http/src/watch.rs` 模块文档逐条一致:
/// 首帧整窗快照;整组 `results` 不变不发帧;`retryable` 错误保留订阅,
/// 其余错误终止订阅;取消无回执且可重复;传输层不重连;关库取消全部订阅.
///
/// `sub_id` 由 Dart 侧分配(`RangeStore` 每代唯一),取消时原样带回.
pub fn bridge_watch_start(sink: StreamSink<String>, sub_id: u64, queries_json: String) {
    start_watch(sink, sub_id, queries_json);
}

fn start_watch<S: WatchSink>(sink: S, sub_id: u64, queries_json: String) {
    let queries = match parse_json(&queries_json) {
        Ok(queries) => queries,
        Err(err) => {
            let _ = sink.emit(json_error_frame(sub_id, "invalid_query", err));
            return;
        }
    };
    let library = match bridge_state().and_then(|bridge| bridge.opened()) {
        Ok(library) => library,
        Err(err) => {
            let _ = sink.emit(bridge_error_frame(sub_id, &err));
            return;
        }
    };
    let mut bridge = match bridge_state() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = sink.emit(json_error_frame(sub_id, "internal", err));
            return;
        }
    };
    if let Some(previous) = bridge.subs.remove(&sub_id) {
        previous.stop();
    }
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let mut roots = library.subscribe_main();
    let task = bridge.rt.spawn(async move {
        let mut cancel = cancel_rx;
        // 首帧:直接读,不等唤醒(与 WS 订阅后首帧同语义).
        // The library call blocks on its engine thread, so it runs on the
        // blocking pool; the async worker stays free for other requests.
        let first = tokio::select! {
            _ = &mut cancel => return,
            read = read_blocking(library.clone(), queries.clone()) => read,
        };
        let first = match first {
            Ok(Ok(out)) => out,
            Ok(Err(err)) => {
                let _ = sink.emit(json_library_error_frame(sub_id, &err));
                return;
            }
            Err(_) => return,
        };
        if ended(&mut cancel) {
            return;
        }
        if !sink.emit(snapshot_frame(sub_id, &first)) {
            return;
        }
        let mut last = results_of(&first);
        loop {
            tokio::select! {
                _ = &mut cancel => break,
                changed = roots.changed() => {
                    if changed.is_err() {
                        break; // 库关了,订阅随之结束.
                    }
                    roots.borrow_and_update();
                    let read = tokio::select! {
                        _ = &mut cancel => break,
                        read = read_blocking(library.clone(), queries.clone()) => read,
                    };
                    if ended(&mut cancel) {
                        break;
                    }
                    match read {
                        Ok(Ok(out)) => {
                            let results = results_of(&out);
                            if results == last {
                                continue;
                            }
                            last = results;
                            if !sink.emit(snapshot_frame(sub_id, &out)) {
                                break;
                            }
                        }
                        Ok(Err(err)) => {
                            // 生产者决定能否重试:瞬时错误保留订阅,等下一次根
                            // 变化再算;领域错误(如旧游标)在此终止该订阅.
                            if !sink.emit(json_library_error_frame(sub_id, &err)) {
                                break;
                            }
                            if ends_subscription(&err) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    });
    bridge.subs.insert(
        sub_id,
        WatchSub {
            cancel: cancel_tx,
            task,
        },
    );
}

/// 订阅级错误是否终止该订阅：与 WS 同一条判定（`retryable` 才可恢复）。
fn ends_subscription(err: &LibraryError) -> bool {
    !err.retryable
}

/// 去重只看整组 `results`：与 WS 相同，根修订号单独变化不唤醒窗口。
fn results_of(out: &serde_json::Value) -> serde_json::Value {
    out.get("results")
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

/// 取消信号是否已到：显式 `send` 或发送端已被丢弃都算。
fn ended(cancel: &mut tokio::sync::oneshot::Receiver<()>) -> bool {
    !matches!(
        cancel.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    )
}

/// 取消 `bridge_watch_start` 建的订阅.与 WS `unsubscribe` 对应;
/// 取消即释放该区间的 GC Root(007 §一末).
pub fn bridge_watch_cancel(sub_id: u64) {
    let sub = bridge_state().map(|mut bridge| bridge.subs.remove(&sub_id));
    if let Ok(Some(sub)) = sub {
        sub.stop();
    }
}

/// 桥自身的失败（未开库、runtime 不可用）也必须是一帧标准错误:
/// 带 `type/id`，错误体与库错误同形，不让 Dart 侧出现两种解析路径。
fn bridge_error_frame(sub_id: u64, err: &str) -> String {
    let parsed: serde_json::Value = serde_json::from_str(err).unwrap_or(serde_json::Value::Null);
    let error = parsed.get("error").cloned().unwrap_or_else(|| {
        serde_json::json!({
            "code": "internal",
            "message": err,
            "retryable": false,
            "committed": false,
        })
    });
    serde_json::json!({"type": "error", "id": sub_id, "error": error}).to_string()
}

fn json_error_frame(sub_id: u64, code: &str, message: impl Into<String>) -> String {
    let message: String = message.into();
    serde_json::json!({
        "type": "error",
        "id": sub_id,
        "error": {
            "code": code,
            "message": message,
            "retryable": false,
            "committed": false,
        },
    })
    .to_string()
}

/// A frame for a library failure: same code/flag envelope as HTTP and WS.
fn json_library_error_frame(sub_id: u64, err: &LibraryError) -> String {
    serde_json::json!({
        "type": "error",
        "id": sub_id,
        "error": err.to_json()["error"].clone(),
    })
    .to_string()
}

/// Run one blocking library read off the async worker.
async fn read_blocking(
    library: std::sync::Arc<EngineLibrary>,
    queries: serde_json::Value,
) -> Result<Result<serde_json::Value, LibraryError>, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || library.read_group(&queries)).await
}

/// 配置并启停进程内 AI 队列 Worker（013）。
pub fn bridge_ai_configure(
    data_dir: String,
    enabled: bool,
    base_url: String,
    api_key: String,
    model: String,
) -> Result<String, String> {
    let bridge = bridge_state()?;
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
    let bridge = bridge_state()?;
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
    let bridge = bridge_state()?;
    let ai = bridge.ai()?;
    let entry = ai
        .enqueue(scene_id, scene_title, text, hint)
        .map_err(|e| json_error("terminal", e))?;
    serde_json::to_string(&entry).map_err(|e| json_error("internal", e.to_string()))
}

/// 订阅 AI 队列与实时工具调用轨迹。
pub fn bridge_ai_watch_start(sink: StreamSink<String>, sub_id: u64) {
    let Ok(bridge) = bridge_state() else { return };
    let Ok(ai) = bridge.ai() else { return };
    let cfg = match ai.config.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    ai.store.add_watcher(sub_id, sink, &cfg);
}

/// 取消 AI 队列订阅。
pub fn bridge_ai_watch_cancel(sub_id: u64) {
    if let Ok(bridge) = bridge_state() {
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
    let bridge = bridge_state()?;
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
        let err = lib_error(LibraryError::stale_cursor("stale"));
        let parsed: serde_json::Value = serde_json::from_str(&err).unwrap();
        assert_eq!(parsed["error"]["code"], "stale_cursor");
        assert_eq!(parsed["error"]["committed"], false);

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
        let dir = std::env::temp_dir().join(format!(
            "synap-bridge-delete-{}",
            synap_core::EntityId::new()
        ));
        bridge_open_vault(dir.display().to_string(), "test".into()).unwrap();
        let library = bridge_state().unwrap().opened().unwrap();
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
    fn sync_stops_on_close_and_rejects_late_commands_after_reopen() {
        let _session = SESSION_TEST.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("synap-sync-bridge-{}", std::process::id()));
        let open =
            || decoded(&bridge_open_vault(dir.display().to_string(), "test".into()).unwrap());
        let first = open();
        let session = first["sync_session"].as_str().unwrap();
        // Hold the TCP handshake open: remove/close must not wait for a relay response.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/sync/ws", listener.local_addr().unwrap());
        let start = |id: &str, url: &str| {
            bridge_sync(
                session.into(),
                "start".into(),
                Some(id.into()),
                Some(url.into()),
                Some("private-key".into()),
            )
        };
        let raw = start("one", &url).unwrap();
        assert!(!raw.contains("private-key"));
        assert_eq!(decoded(&raw)["peers"]["one"]["state"], "connecting");
        let err = start("one", "http://localhost:8790").unwrap_err();
        assert_eq!(decoded(&err)["error"]["code"], "invalid_query");
        let active = decoded(&start("two", &format!("{url}/other")).unwrap());
        assert_eq!(active["peers"].as_object().unwrap().len(), 2);
        let remaining = bridge_sync(
            session.into(),
            "stop".into(),
            Some("one".into()),
            None,
            None,
        )
        .unwrap();
        assert!(decoded(&remaining)["peers"]["one"].is_null());
        let mut old = bridge_state().unwrap().peers["two"].status.clone();
        bridge_close_vault();
        bridge_state().unwrap().rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while old.changed().await.is_ok() {}
            })
            .await
            .expect("relay worker dropped on close");
        });
        let reopened = open();
        assert_eq!(reopened["device_id"], first["device_id"]);
        assert_eq!(
            decoded(&start("late", &url).unwrap_err())["error"]["code"],
            "conflict"
        );
        let current = reopened["sync_session"].as_str().unwrap();
        let enable = r#"{"action":"enable","name":"desktop"}"#;
        assert!(bridge_pool(session.into(), enable.into()).is_err());
        let snapshot = bridge_pool(current.into(), r#"{"action":"status"}"#.into()).unwrap();
        assert_eq!(decoded(&snapshot)["pool"]["enabled"], false);
        let status = bridge_sync(current.into(), "status".into(), None, None, None).unwrap();
        assert_eq!(decoded(&status)["peers"], serde_json::json!({}));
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
        assert!(bridge_ai_configure(
            first.clone(),
            false,
            String::new(),
            String::new(),
            String::new()
        )
        .is_err());
        let status: serde_json::Value = serde_json::from_str(&bridge_ai_status().unwrap()).unwrap();
        assert_eq!(status["config"]["has_api_key"], false);
        assert!(status["entries"].as_array().unwrap().is_empty());
        bridge_close_vault();
        bridge_open_vault(first, "first".into()).unwrap();
        let restored: serde_json::Value =
            serde_json::from_str(&bridge_ai_status().unwrap()).unwrap();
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
            DraftCommand::from_parts(DraftAction::Batch, Some("d1"), None, false, 20, None, None);
        assert!(command.is_err());
        let apply =
            DraftCommand::from_parts(DraftAction::Apply, Some("d1"), None, false, 20, None, None);
        assert!(
            apply.is_err(),
            "apply without a review root never publishes"
        );
    }

    /// 测试用订阅出口：与生产 `StreamSink` 走同一个 `WatchSink` 契约。
    struct ChannelSink(std::sync::mpsc::Sender<String>);

    impl WatchSink for ChannelSink {
        fn emit(&self, frame: String) -> bool {
            self.0.send(frame).is_ok()
        }
    }

    fn next_frame(rx: &std::sync::mpsc::Receiver<String>) -> serde_json::Value {
        let text = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("expected a watch frame");
        decoded(&text)
    }

    /// 250ms 内没有任何帧，且订阅仍然活着：去重是“不发帧”，不是结束流。
    fn expect_quiet(rx: &std::sync::mpsc::Receiver<String>) {
        match rx.recv_timeout(std::time::Duration::from_millis(250)) {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Ok(frame) => panic!("unexpected watch frame: {frame}"),
            Err(err) => panic!("subscription ended unexpectedly: {err}"),
        }
    }

    /// 取消/关库之后：不再有帧（流用 done 结束或静默都算，但绝不能有帧）。
    fn expect_ended(rx: &std::sync::mpsc::Receiver<String>) {
        match rx.recv_timeout(std::time::Duration::from_millis(250)) {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            Ok(frame) => panic!("unexpected watch frame after cancel: {frame}"),
        }
    }

    fn watch_query() -> String {
        serde_json::json!({
            "notes": {
                "projection": "test.targets/notes",
                "direction": "forward",
                "window": { "kind": "page", "limit": 10 },
            }
        })
        .to_string()
    }

    /// T17：FFI 宿主的 watch 脚本，与 HTTP `WS /v1/watch` 的测试逐步对应。
    /// 首帧 → 无关写入不发帧 → 相关写入发一帧 → 重复取消 → 重连首帧 → 关库。
    #[test]
    fn watch_first_frame_dedupe_cancel_and_close_match_http() {
        let _session = SESSION_TEST.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "synap-bridge-watch-{}",
            synap_core::EntityId::new()
        ));
        bridge_open_vault(dir.display().to_string(), "watch".into()).unwrap();
        bridge_plugin(TARGET_PLUGIN.to_owned(), true, None).unwrap();
        bridge_plugin(STAGED_PLUGIN.to_owned(), true, None).unwrap();
        bridge_create_entity(
            "test.targets/note@1".into(),
            r#"{"text":"first"}"#.into(),
            None,
        )
        .unwrap();

        let (tx, rx) = std::sync::mpsc::channel::<String>();
        start_watch(ChannelSink(tx), 1, watch_query());
        let first = next_frame(&rx);
        assert_eq!(first["type"], "snapshot", "{first}");
        assert_eq!(first["id"], 1);
        assert_eq!(
            first["results"]["notes"]["rows"].as_array().unwrap().len(),
            1,
            "{first}"
        );
        assert_eq!(bridge_state().unwrap().subs.len(), 1);

        // 无关写入：根变了，这个窗口的结果没变，所以不发帧。
        bridge_create_entity(
            "test.staged/thing@1".into(),
            r#"{"text":"elsewhere"}"#.into(),
            None,
        )
        .unwrap();
        expect_quiet(&rx);

        // 相关写入：整组结果变化，只发一帧新快照。
        bridge_create_entity(
            "test.targets/note@1".into(),
            r#"{"text":"second"}"#.into(),
            None,
        )
        .unwrap();
        let updated = next_frame(&rx);
        assert_eq!(updated["type"], "snapshot", "{updated}");
        assert_eq!(
            updated["results"]["notes"]["rows"]
                .as_array()
                .unwrap()
                .len(),
            2,
            "{updated}"
        );
        expect_quiet(&rx);

        // 重复取消是空操作；之后的相关写入不再有帧。
        bridge_watch_cancel(1);
        bridge_watch_cancel(1);
        assert!(bridge_state().unwrap().subs.is_empty());
        bridge_create_entity(
            "test.targets/note@1".into(),
            r#"{"text":"third"}"#.into(),
            None,
        )
        .unwrap();
        expect_ended(&rx);

        // 重连 = 新 id 重新订阅；首帧就是新窗口的权威快照（不依赖根变化）。
        let (tx2, rx2) = std::sync::mpsc::channel::<String>();
        start_watch(ChannelSink(tx2), 2, watch_query());
        let again = next_frame(&rx2);
        assert_eq!(again["type"], "snapshot", "{again}");
        assert_eq!(
            again["results"]["notes"]["rows"].as_array().unwrap().len(),
            3,
            "{again}"
        );

        // 关库取消全部订阅，之后不再有事件。
        bridge_close_vault();
        assert!(bridge_state().unwrap().subs.is_empty());
        expect_ended(&rx2);

        // 未开库时的订阅是一帧标准错误（带 type/id 和完整信封），不是裸错误体。
        let (tx3, rx3) = std::sync::mpsc::channel::<String>();
        start_watch(ChannelSink(tx3), 3, watch_query());
        let closed = next_frame(&rx3);
        assert_eq!(closed["type"], "error", "{closed}");
        assert_eq!(closed["id"], 3);
        assert_eq!(closed["error"]["code"], "not_open", "{closed}");
        assert_eq!(closed["error"]["retryable"], false);
        assert!(bridge_state().unwrap().subs.is_empty());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_retryable_failures_keep_a_subscription() {
        use synap_surface::ErrorCode;
        assert!(!ends_subscription(&LibraryError::internal("transient")));
        assert!(ends_subscription(&LibraryError::stale_cursor("old cursor")));
        assert!(ends_subscription(&LibraryError::coded(
            413,
            ErrorCode::QueryTooLarge,
            "budget"
        )));
        assert!(ends_subscription(&LibraryError::invalid("bad query")));
    }

    const TARGET_PLUGIN: &str = r#"
plugin "test.targets" { api = 1 }
trait "test.targets/Note@1" {
  read = { text = "text" },
  write = { retitle = { args = { text = "text" } } },
}
schema "test.targets/note" { fields = { text = "text" } }
impl "test.targets/Note@1" {
  schema = "test.targets/note@1",
  extract = function(r) return { text = r.text } end,
  retitle = function(r, a) r.text = a.text; return r end,
}
projection "test.targets/notes" {
  from = "test.targets/Note@1",
  map = function(t) return { t.Note.text }, { id = t.id, text = t.Note.text } end,
  index = true,
}
"#;

    const STAGED_PLUGIN: &str = r#"
plugin "test.staged" { api = 1 }
schema "test.staged/thing" { fields = { text = "text" } }
"#;

    fn decoded(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap_or_else(|err| panic!("not JSON ({err}): {text}"))
    }

    fn assert_blank_target(err: String, what: &str) {
        let err = decoded(&err);
        assert_eq!(err["error"]["code"], "invalid_query", "{what}: {err}");
        assert_eq!(
            err["error"]["message"], "draft id must not be empty",
            "{what}: {err}"
        );
    }

    fn catalog(install: Option<&str>) -> serde_json::Value {
        decoded(&bridge_metadata("catalog".to_owned(), None, install.map(str::to_owned)).unwrap())
    }

    fn has_schema(catalog: &serde_json::Value, id: &str) -> bool {
        catalog["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["id"] == id)
    }

    fn row_count(draft: Option<&str>) -> usize {
        let out = bridge_rows(
            "test.targets/notes".to_owned(),
            None,
            100,
            draft.map(str::to_owned),
        )
        .unwrap();
        decoded(&out)["rows"].as_array().unwrap().len()
    }

    /// P0-03（FFI）：`None` 才是 main。空串、纯空白和未知 id 在每条目标路由上
    /// 都明确失败，main、已有草稿和插件定义都不变；有效写入只影响指定草稿。
    #[test]
    fn ffi_targets_match_http_and_never_fall_back_to_main() {
        let _session = SESSION_TEST.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "synap-bridge-targets-{}",
            synap_core::EntityId::new()
        ));
        bridge_open_vault(dir.display().to_string(), "test".into()).unwrap();
        bridge_plugin(TARGET_PLUGIN.to_owned(), true, None).unwrap();
        let main_id = decoded(
            &bridge_create_entity(
                "test.targets/note@1".to_owned(),
                r#"{"text":"main"}"#.to_owned(),
                None,
            )
            .unwrap(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let draft =
            decoded(&bridge_draft("open".into(), None, None, false, 20, None, None).unwrap())["id"]
                .as_str()
                .unwrap()
                .to_owned();
        let draft_id = decoded(
            &bridge_create_entity(
                "test.targets/note@1".to_owned(),
                r#"{"text":"draft"}"#.to_owned(),
                Some(draft.clone()),
            )
            .unwrap(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let main_rows_before = row_count(None);
        let draft_rows_before = row_count(Some(&draft));

        // get
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_get_entity(main_id.clone(), Some(blank.into())).unwrap_err(),
                "get",
            );
        }
        assert!(bridge_get_entity(main_id.clone(), Some("missing".into())).is_err());
        assert_eq!(
            decoded(&bridge_get_entity(draft_id.clone(), Some(draft.clone())).unwrap())["fields"]
                ["text"],
            "draft"
        );
        assert_eq!(
            decoded(&bridge_get_entity(main_id.clone(), None).unwrap())["fields"]["text"],
            "main"
        );

        // create: an explicit bad target is not main and creates nothing.
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_create_entity(
                    "test.targets/note@1".to_owned(),
                    r#"{"text":"bad"}"#.to_owned(),
                    Some(blank.into()),
                )
                .unwrap_err(),
                "create",
            );
        }
        assert!(bridge_create_entity(
            "test.targets/note@1".to_owned(),
            r#"{"text":"bad"}"#.to_owned(),
            Some("missing".into()),
        )
        .is_err());
        assert_eq!(row_count(None), main_rows_before);
        let created_in_draft = decoded(
            &bridge_create_entity(
                "test.targets/note@1".to_owned(),
                r#"{"text":"in-draft"}"#.to_owned(),
                Some(draft.clone()),
            )
            .unwrap(),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            row_count(None),
            main_rows_before,
            "draft create stays out of main"
        );
        assert_eq!(row_count(Some(&draft)), draft_rows_before + 1);
        assert!(bridge_get_entity(created_in_draft.clone(), None).is_err());

        // call
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_call_entity(
                    draft_id.clone(),
                    "test.targets/Note@1".to_owned(),
                    "retitle".to_owned(),
                    r#"{"text":"bad"}"#.to_owned(),
                    Some(blank.into()),
                )
                .unwrap_err(),
                "call",
            );
        }
        assert!(bridge_call_entity(
            draft_id.clone(),
            "test.targets/Note@1".to_owned(),
            "retitle".to_owned(),
            r#"{"text":"bad"}"#.to_owned(),
            Some("missing".into()),
        )
        .is_err());
        bridge_call_entity(
            draft_id.clone(),
            "test.targets/Note@1".to_owned(),
            "retitle".to_owned(),
            r#"{"text":"called"}"#.to_owned(),
            Some(draft.clone()),
        )
        .unwrap();
        assert_eq!(
            decoded(&bridge_get_entity(draft_id.clone(), Some(draft.clone())).unwrap())["fields"]
                ["text"],
            "called"
        );
        assert!(bridge_get_entity(draft_id.clone(), None).is_err());
        bridge_call_entity(
            main_id.clone(),
            "test.targets/Note@1".to_owned(),
            "retitle".to_owned(),
            r#"{"text":"called"}"#.to_owned(),
            None,
        )
        .unwrap();
        assert_eq!(
            decoded(&bridge_get_entity(main_id.clone(), None).unwrap())["fields"]["text"],
            "called"
        );
        assert_eq!(
            decoded(&bridge_get_entity(main_id.clone(), Some(draft.clone())).unwrap())["fields"]
                ["text"],
            "main"
        );

        // rows: blank target is neither main nor an empty page.
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_rows(
                    "test.targets/notes".to_owned(),
                    None,
                    10,
                    Some(blank.into()),
                )
                .unwrap_err(),
                "rows",
            );
            assert_blank_target(
                bridge_rows("test.targets/notes".to_owned(), None, 0, Some(blank.into()))
                    .unwrap_err(),
                "rows limit=0",
            );
        }
        assert!(bridge_rows(
            "test.targets/notes".to_owned(),
            None,
            10,
            Some("missing".into())
        )
        .is_err());
        assert_eq!(row_count(Some(&draft)), draft_rows_before + 1);
        assert_eq!(row_count(None), main_rows_before);

        // metadata
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_metadata("catalog".to_owned(), None, Some(blank.into())).unwrap_err(),
                "metadata",
            );
        }
        assert!(bridge_metadata("catalog".to_owned(), None, Some("missing".into())).is_err());
        assert!(has_schema(&catalog(Some(&draft)), "test.targets/note@1"));
        assert!(has_schema(&catalog(None), "test.targets/note@1"));

        // search: FFI now has the same call as `GET /v1/search`. Only the
        // searchable std traits are indexed, so use titled contexts here.
        bridge_create_entity(
            "std/context@1".to_owned(),
            r#"{"title":"main searchable"}"#.to_owned(),
            None,
        )
        .unwrap();
        bridge_create_entity(
            "std/context@1".to_owned(),
            r#"{"title":"draft searchable"}"#.to_owned(),
            Some(draft.clone()),
        )
        .unwrap();
        let main_hits = decoded(&bridge_search("searchable".into(), None, None).unwrap());
        assert!(
            main_hits["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["title"] == "main searchable"),
            "{main_hits}"
        );
        let draft_hits =
            decoded(&bridge_search("searchable".into(), Some(10), Some(draft.clone())).unwrap());
        assert!(
            draft_hits["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["title"] == "draft searchable"),
            "{draft_hits}"
        );
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_search("x".into(), None, Some(blank.into())).unwrap_err(),
                "search",
            );
        }
        let missing_search =
            decoded(&bridge_search("x".into(), None, Some("missing".into())).unwrap_err());
        assert_eq!(
            missing_search["error"]["code"], "draft_missing",
            "{missing_search}"
        );
        let too_big = decoded(&bridge_search("x".into(), Some(1001), None).unwrap_err());
        assert_eq!(too_big["error"]["code"], "invalid_query", "{too_big}");
        assert_eq!(too_big["error"]["message"], "limit must be at most 1000");

        // The declared capability table is the same one HTTP serves.
        let caps = decoded(&bridge_capabilities().unwrap());
        let row = |operation: &str| {
            caps["operations"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["operation"] == operation)
                .unwrap_or_else(|| panic!("missing capability {operation}: {caps}"))
                .clone()
        };
        assert_eq!(
            row("search")["hosts"],
            serde_json::json!(["http", "ffi", "ai"])
        );
        assert_eq!(
            row("delete")["hosts"],
            serde_json::json!(["http", "ffi", "node"])
        );

        // read group: same `{"queries","draft"}` body as `POST /v1/read`.
        let group = serde_json::json!({
            "q": {
                "projection": "test.targets/notes",
                "prefix": null,
                "direction": "forward",
                "window": { "kind": "page", "limit": 10 },
            }
        });
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_read(serde_json::json!({"queries": group, "draft": blank}).to_string())
                    .unwrap_err(),
                "read group",
            );
        }
        let missing = decoded(
            &bridge_read(serde_json::json!({"queries": group, "draft": "missing"}).to_string())
                .unwrap_err(),
        );
        assert_eq!(missing["error"]["code"], "draft_missing", "{missing}");
        let out = decoded(
            &bridge_read(serde_json::json!({"queries": group, "draft": draft}).to_string())
                .unwrap(),
        );
        assert_eq!(
            out["results"]["q"]["rows"].as_array().unwrap().len(),
            draft_rows_before + 1
        );

        // plugin: a rejected target must not authorize an install or a trial.
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_plugin(STAGED_PLUGIN.to_owned(), true, Some(blank.into())).unwrap_err(),
                "plugin install",
            );
            assert_blank_target(
                bridge_plugin(STAGED_PLUGIN.to_owned(), false, Some(blank.into())).unwrap_err(),
                "plugin trial",
            );
        }
        assert!(bridge_plugin(STAGED_PLUGIN.to_owned(), true, Some("missing".into())).is_err());
        assert!(
            !has_schema(&catalog(None), "test.staged/thing@1"),
            "a rejected target must leave main untouched"
        );
        bridge_plugin(STAGED_PLUGIN.to_owned(), true, None).unwrap();
        assert!(has_schema(&catalog(None), "test.staged/thing@1"));

        let staged = r#"
plugin "test.staged2" { api = 1 }
schema "test.staged2/thing" { fields = { text = "text" } }
"#;
        let report = decoded(&bridge_plugin(staged.to_owned(), true, Some(draft.clone())).unwrap());
        assert_eq!(report["draft"], serde_json::json!(draft));
        assert!(!has_schema(&catalog(None), "test.staged2/thing@1"));
        assert!(has_schema(&catalog(Some(&draft)), "test.staged2/thing@1"));

        // delete
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_delete_entity(draft_id.clone(), Some(blank.into())).unwrap_err(),
                "delete",
            );
        }
        assert!(bridge_delete_entity(draft_id.clone(), Some("missing".into())).is_err());
        assert_eq!(
            decoded(&bridge_get_entity(draft_id.clone(), Some(draft.clone())).unwrap())["deleted"],
            false,
            "a rejected delete must not touch the draft"
        );
        bridge_delete_entity(draft_id.clone(), Some(draft.clone())).unwrap();
        assert_eq!(
            decoded(&bridge_get_entity(draft_id.clone(), Some(draft.clone())).unwrap())["deleted"],
            true
        );
        bridge_delete_entity(created_in_draft.clone(), Some(draft.clone())).unwrap();
        assert_eq!(
            row_count(Some(&draft)),
            draft_rows_before.saturating_sub(1),
            "valid draft deletes only affect that draft"
        );
        bridge_delete_entity(main_id.clone(), None).unwrap();
        assert_eq!(
            decoded(&bridge_get_entity(main_id.clone(), None).unwrap())["deleted"],
            true
        );

        // drafts: empty/blank ids are errors, and a padded id is not an alias.
        for blank in ["", "   "] {
            assert_blank_target(
                bridge_draft(
                    "changeset".into(),
                    Some(blank.into()),
                    None,
                    false,
                    20,
                    None,
                    None,
                )
                .unwrap_err(),
                "draft changeset",
            );
        }
        assert!(
            bridge_draft("changeset".into(), None, None, false, 20, None, None).is_err(),
            "a missing id is required"
        );
        assert!(bridge_draft(
            "changeset".into(),
            Some(format!(" {draft} ")),
            None,
            false,
            20,
            None,
            None
        )
        .is_err());
        assert!(bridge_draft(
            "changeset".into(),
            Some(draft.clone()),
            None,
            false,
            20,
            None,
            None
        )
        .is_ok());
        let padded = decoded(
            &bridge_create_entity(
                "test.targets/note@1".to_owned(),
                r#"{"text":"padded"}"#.to_owned(),
                Some(format!(" {draft} ")),
            )
            .unwrap_err(),
        );
        assert_eq!(
            padded["error"]["code"], "draft_missing",
            "a padded id must reach the library as a missing draft, never alias it: {padded}"
        );
        assert_eq!(
            padded["error"]["message"],
            format!("draft ` {draft} ` does not exist"),
            "the id is passed through with its padding: {padded}"
        );
        assert_blank_target(
            bridge_stage_remove_view("  ".into(), "test.targets/card@1".into()).unwrap_err(),
            "stage remove view",
        );

        bridge_close_vault();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// P0-04（FFI）：审核根贯穿预览与发布。缺令牌、预览后草稿变化、预览后
    /// main 前进都拒绝发布；草稿保留、main 不变，未变化时只发布一次。
    #[test]
    fn ffi_apply_binds_the_reviewed_root() {
        let _session = SESSION_TEST.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "synap-bridge-review-{}",
            synap_core::EntityId::new()
        ));
        bridge_open_vault(dir.display().to_string(), "test".into()).unwrap();
        bridge_plugin(TARGET_PLUGIN.to_owned(), true, None).unwrap();

        let open_draft = || {
            decoded(&bridge_draft("open".into(), None, None, false, 20, None, None).unwrap())["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let review = |id: &str| {
            decoded(
                &bridge_draft(
                    "changeset".into(),
                    Some(id.to_owned()),
                    None,
                    false,
                    20,
                    None,
                    None,
                )
                .unwrap(),
            )["root"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let note = |text: &str, draft: Option<String>| {
            bridge_create_entity(
                "test.targets/note@1".to_owned(),
                format!(r#"{{"text":"{text}"}}"#),
                draft,
            )
            .unwrap();
        };
        let apply = |id: &str, root: Option<String>| {
            bridge_draft(
                "apply".into(),
                Some(id.to_owned()),
                None,
                false,
                20,
                None,
                root,
            )
        };

        // A missing token never falls back to an unconditional publish.
        let draft = open_draft();
        note("A", Some(draft.clone()));
        let missing = decoded(&apply(&draft, None).unwrap_err());
        assert_eq!(missing["error"]["code"], "invalid_query", "{missing}");
        assert_eq!(row_count(None), 0, "missing token must not publish");

        // A preview followed by another draft write invalidates the token.
        let root = review(&draft);
        note("B", Some(draft.clone()));
        let changed = decoded(&apply(&draft, Some(root)).unwrap_err());
        assert_eq!(
            changed["error"]["code"], "draft_changed",
            "the draft moved after the review: {changed}"
        );
        assert_eq!(row_count(None), 0, "stale token must not publish");
        assert_eq!(row_count(Some(&draft)), 2, "the reviewed draft is retained");
        assert!(bridge_draft(
            "changeset".into(),
            Some(draft.clone()),
            None,
            false,
            20,
            None,
            None
        )
        .is_ok());

        // A preview followed by a main write also requires re-confirmation.
        let fresh = review(&draft);
        note("main", None);
        let moved = decoded(&apply(&draft, Some(fresh)).unwrap_err());
        assert_eq!(
            moved["error"]["code"], "main_moved",
            "main moved after the review: {moved}"
        );
        assert_eq!(row_count(None), 1, "main moved but did not adopt the draft");
        assert_eq!(row_count(Some(&draft)), 2);

        // Unchanged review publishes exactly once; the draft is gone afterwards.
        let draft = open_draft();
        note("C", Some(draft.clone()));
        let root = review(&draft);
        let out = decoded(&apply(&draft, Some(root.clone())).unwrap());
        assert_eq!(out["applied"], true, "{out}");
        assert_eq!(row_count(None), 2);
        assert!(
            apply(&draft, Some(root)).is_err(),
            "a published token cannot replay"
        );
        assert_eq!(row_count(None), 2, "the replay must not publish again");

        bridge_close_vault();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bridge_status_reports_open_volume_bytes_without_backups() {
        let _session = SESSION_TEST.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "synap-bridge-status-size-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        bridge_open_vault(dir.display().to_string(), "size".to_owned()).expect("open vault");
        std::fs::write(dir.join("volume.bak"), vec![0u8; 80 * 1024]).unwrap();
        let expected = std::fs::metadata(dir.join(synap_engine::vault::VOLUME_FILE))
            .unwrap()
            .len();
        let status: serde_json::Value =
            serde_json::from_str(&bridge_status().expect("status")).unwrap();
        assert_eq!(status["volume_bytes"].as_u64(), Some(expected), "{status}");
        assert!(
            status.get("data_dir").is_none(),
            "FFI status should not expose the vault path: {status}"
        );
        bridge_close_vault();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
