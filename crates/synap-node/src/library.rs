//! `serve` 握住的库。标准库随进程带上，`plugins/*.lua` 是这个库自己的插件。
//!
//! `Engine` 里的 Lua 状态不能跨线程。它住在自己的线程上，请求排队进去，做完再回来。

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use synap_core::{
    CanonicalValue, EntityId, KeyComponent, KeyScalar, NodeHash, SyncId, TraitId,
};
use synap_runtime::{Engine, VersionedName, STDLIB};
use synap_store::{KeyWindow, ScanDir, StoreError, Volume, MAIN_HISTORY};
use synap_surface::{Library, LibraryError, VaultFacts};

use crate::vault::{self, VaultError};

pub struct Session {
    pub created: bool,
    pub server_name: String,
    pub library: Arc<EngineLibrary>,
}

pub struct EngineLibrary {
    tx: mpsc::Sender<Job>,
    watch_tx: tokio::sync::watch::Sender<Option<String>>,
}

/// 主根变化的推送。库线程在每次可能改变 main 的提交后广播最新根（hex，无提交时 `None`）。
/// HTTP 的 `/v1/watch` 与未来的 FFI 订阅都从这里拿 `Receiver`，只做翻译，不各写一套监听。
pub trait MainWatcher: Send + Sync {
    fn subscribe_main(&self) -> tokio::sync::watch::Receiver<Option<String>>;
}

enum Job {
    Root(mpsc::Sender<Result<Option<String>, String>>),
    Custody(mpsc::Sender<Result<String, String>>),
    Create {
        schema: VersionedName,
        args: CanonicalValue,
        draft: Option<String>,
        reply: mpsc::Sender<Result<String, LibraryError>>,
    },
    Call {
        entity: EntityId,
        trait_id: TraitId,
        method: String,
        args: CanonicalValue,
        draft: Option<String>,
        reply: mpsc::Sender<Result<(), LibraryError>>,
    },
    Rows {
        projection: String,
        key: Option<Vec<KeyScalar>>,
        limit: usize,
        draft: Option<String>,
        reply: mpsc::Sender<Result<Vec<serde_json::Value>, LibraryError>>,
    },
    Describe {
        draft: Option<String>,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Catalog(mpsc::Sender<Result<serde_json::Value, LibraryError>>),
    SchemaInfo {
        name: String,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    ReadGroup {
        queries: serde_json::Value,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    TraitInfo {
        name: String,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    ProjectionInfo {
        name: String,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Get {
        entity: EntityId,
        draft: Option<String>,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Draft {
        action: String,
        id: Option<String>,
        n: Option<u32>,
        rebase: bool,
        limit: usize,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Batch {
        draft: String,
        ops: serde_json::Value,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Plugin {
        source: String,
        install: bool,
        draft: Option<String>,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    SyncRoot(mpsc::Sender<Result<Option<NodeHash>, LibraryError>>),
    SyncNodes {
        hashes: Vec<NodeHash>,
        reply: mpsc::Sender<Result<Vec<(NodeHash, Vec<u8>)>, LibraryError>>,
    },
    SyncLeaves(mpsc::Sender<Result<Vec<SyncId>, LibraryError>>),
    SyncFrames {
        ids: Vec<SyncId>,
        reply: mpsc::Sender<Result<Vec<(SyncId, Vec<u8>)>, LibraryError>>,
    },
    IngestFrames {
        frames: Vec<(SyncId, Vec<u8>)>,
        reply: mpsc::Sender<Result<usize, LibraryError>>,
    },
}

/// 打开或新建卷，装上标准库和 `plugins` 目录里的源码。
pub fn open_session(data_dir: &Path, server_name: &str) -> Result<Session, SessionError> {
    let opened = vault::open_or_create(data_dir, server_name)?;
    let created = opened.created;
    let name = opened.config.server_name.clone();
    let sources = plugin_sources(data_dir)?;
    let library = EngineLibrary::spawn(data_dir.to_path_buf(), opened.into_volume(), sources)?;
    Ok(Session {
        created,
        server_name: name,
        library: Arc::new(library),
    })
}

pub fn plugin_sources(data_dir: &Path) -> Result<Vec<Vec<u8>>, VaultError> {
    let mut sources = vec![STDLIB.as_bytes().to_vec()];
    let dir = data_dir.join("plugins");
    if !dir.exists() {
        return Ok(sources);
    }
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|err| VaultError::Io(err.to_string()))? {
        let entry = entry.map_err(|err| VaultError::Io(err.to_string()))?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "lua") {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        sources.push(std::fs::read(&path).map_err(|err| VaultError::Io(err.to_string()))?);
    }
    Ok(sources)
}

impl EngineLibrary {
    fn spawn(
        data_dir: PathBuf,
        volume: Volume,
        sources: Vec<Vec<u8>>,
    ) -> Result<Self, SessionError> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (watch_tx, _) = tokio::sync::watch::channel(None);
        let watch_tx_thread = watch_tx.clone();
        std::thread::Builder::new()
            .name("synap-engine".to_owned())
            .spawn(move || {
                let borrowed: Vec<&[u8]> = sources.iter().map(Vec::as_slice).collect();
                match Engine::open(volume, &borrowed, 0) {
                    Ok(engine) => {
                        // 首帧无空隙：先发布当前根，订阅从 Receiver 拿到起点再读首帧；唤醒只合并，不轮询。
                        // 读根失败就保持初始 `None`，不等于是“无根”。
                        if let Ok(root) = read_root(&engine) {
                            let _ = watch_tx_thread.send_replace(root);
                        }
                        let _ = ready_tx.send(Ok(()));
                        engine_thread(engine, rx, &data_dir, watch_tx_thread);
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                    }
                }
            })
            .map_err(|err| SessionError::Engine(err.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx, watch_tx }),
            Ok(Err(err)) => Err(SessionError::Engine(err)),
            Err(_) => Err(SessionError::Engine("library thread stopped".to_owned())),
        }
    }

    fn ask<T>(
        &self,
        job: Job,
        rx: mpsc::Receiver<Result<T, LibraryError>>,
    ) -> Result<T, LibraryError> {
        self.tx.send(job).map_err(|_| stopped())?;
        rx.recv().map_err(|_| stopped())?
    }
}

fn engine_thread(
    mut engine: Engine,
    rx: mpsc::Receiver<Job>,
    _data_dir: &Path,
    watch_tx: tokio::sync::watch::Sender<Option<String>>,
) {
    // 空闲大约半分钟就回收一次。回收只删标记不到的节点，进过 main 的块留下。
    loop {
        let job = match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(job) => job,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = engine.volume().collect_garbage(MAIN_HISTORY);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        match job {
            Job::Root(reply) => {
                let _ = reply.send(read_root(&engine));
            }
            Job::Custody(reply) => {
                let _ = reply.send(read_custody(&engine));
            }
            Job::Create {
                schema,
                args,
                draft,
                reply,
            } => {
                let is_main = draft.as_deref().is_none_or(|s| s.is_empty());
                let _ = reply.send(create_entity(&mut engine, &schema, &args, draft.as_deref()));
                if is_main {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::Call {
                entity,
                trait_id,
                method,
                args,
                draft,
                reply,
            } => {
                let is_main = draft.as_deref().is_none_or(|s| s.is_empty());
                let _ = reply.send(call_entity(
                    &mut engine,
                    entity,
                    &trait_id,
                    &method,
                    &args,
                    draft.as_deref(),
                ));
                if is_main {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::Rows {
                projection,
                key,
                limit,
                draft,
                reply,
            } => {
                let _ = reply.send(read_rows(
                    &engine,
                    &projection,
                    key.as_deref(),
                    limit,
                    draft.as_deref(),
                ));
            }
            Job::ReadGroup { queries, reply } => {
                let _ = reply.send(read_group(&engine, &queries));
            }
            Job::Describe { draft, reply } => {
                let root = match draft.as_deref() {
                    Some(id) => synap_store::Volume::draft_root_name(id),
                    None => synap_store::MAIN_ROOT.to_owned(),
                };
                let _ = reply.send(engine.describe_at(&root).map_err(engine_error));
            }
            Job::Catalog(reply) => {
                let _ = reply.send(engine.catalog().map_err(engine_error));
            }
            Job::SchemaInfo { name, reply } => {
                let _ = reply.send(engine.schema_info(&name).map_err(engine_error));
            }
            Job::TraitInfo { name, reply } => {
                let _ = reply.send(engine.trait_info(&name).map_err(engine_error));
            }
            Job::ProjectionInfo { name, reply } => {
                let _ = reply.send(engine.projection_info(&name).map_err(engine_error));
            }
            Job::Get { entity, draft, reply } => {
                let root = match draft.as_deref() {
                    Some(id) => synap_store::Volume::draft_root_name(id),
                    None => synap_store::MAIN_ROOT.to_owned(),
                };
                let result = (|| {
                    let value = engine.get_entity_at(&root, entity)?;
                    if let Some(id) = draft.as_deref() {
                        engine.note_read(id, &entity.to_string())?;
                    }
                    Ok(value)
                })();
                let _ = reply.send(result.map_err(engine_error));
            }
            Job::Draft {
                action,
                id,
                n,
                rebase,
                limit,
                reply,
            } => {
                let _ = reply.send(draft_action(&mut engine, &action, id.as_deref(), n, rebase, limit));
                // 草稿应用（快进）会改变 main；其余草稿动作只动草稿，不唤醒 main 订阅。
                if action == "apply" {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::Batch { draft, ops, reply } => {
                let _ = reply.send(batch_in(&mut engine, &draft, ops));
            }
            Job::Plugin {
                source,
                install,
                draft,
                reply,
            } => {
                let result = match (draft.as_deref(), install) {
                    // Installing into the caller's draft changes only that draft.
                    // Answer with its changeset, so the caller reviews what it
                    // is about to apply instead of guessing from the request.
                    (Some(id), true) => engine.stage_plugin(id, source.as_bytes()).and_then(|_| {
                        let mut report = engine.changeset(id, 20)?;
                        if let Some(map) = report.as_object_mut() {
                            map.insert("draft".to_owned(), serde_json::json!(id));
                        }
                        Ok(report)
                    }),
                    _ => engine.plugin_via_draft(source.as_bytes(), install),
                };
                let _ = reply.send(result.map_err(engine_error));
                if install && draft.is_none() {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::SyncRoot(reply) => {
                let _ = reply.send(engine.volume().blockset_root().map_err(store_error));
            }
            Job::SyncNodes { hashes, reply } => {
                let result = (|| {
                    let mut found = Vec::new();
                    for hash in &hashes {
                        if let Some(body) = engine.volume().blockset_node(hash)? {
                            found.push((*hash, body));
                        }
                    }
                    Ok(found)
                })();
                let _ = reply.send(result.map_err(store_error));
            }
            Job::SyncLeaves(reply) => {
                let _ = reply.send(engine.volume().blockset_ids().map_err(store_error));
            }
            Job::SyncFrames { ids, reply } => {
                let _ = reply.send(engine.volume().sync_frames(&ids).map_err(store_error));
            }
            Job::IngestFrames { frames, reply } => {
                // 走运行时的安装同款校验：帧里的定义块先过兼容性检查，整批通过才落盘。
                let _ = reply.send(engine.ingest_sync_frames(&frames).map_err(engine_error));
                // 同步入库直接写 main；根没变（失败写）则 `send_if_modified` 不唤醒。
                broadcast_main(&engine, &watch_tx);
            }
        }
    }
}

fn read_root(engine: &Engine) -> Result<Option<String>, String> {
    engine
        .volume()
        .root(synap_store::MAIN_ROOT)
        .map(|root| root.map(|hash| hash.hex()))
        .map_err(|err| err.to_string())
}

/// 读到 main 当前根并推送。根没变时 `send_if_modified` 不会唤醒等待者，
/// 所以失败写和仅改草稿不会让 main 订阅收到新帧。
/// 读根失败不断言成“无根”：保持旧值、不唤醒；否则一次 I/O 抖动会变成全员重算。
fn broadcast_main(engine: &Engine, watch_tx: &tokio::sync::watch::Sender<Option<String>>) {
    let Ok(current) = read_root(engine) else {
        return;
    };
    let _ = watch_tx.send_if_modified(|last| {
        if *last != current {
            *last = current.clone();
            true
        } else {
            false
        }
    });
}

fn read_group(engine: &Engine, queries: &serde_json::Value) -> Result<serde_json::Value, LibraryError> {
    synap_runtime::read_group(engine, &serde_json::json!({ "queries": queries })).map_err(|err| LibraryError {
        status: err.status,
        message: err.message,
    })
}

fn read_custody(engine: &Engine) -> Result<String, String> {
    match engine.volume().custody().map_err(|err| err.to_string())? {
        synap_store::MasterCustody::Embedded => Ok("embedded".to_owned()),
        synap_store::MasterCustody::External => Ok("external".to_owned()),
    }
}

fn create_entity(
    engine: &mut Engine,
    schema: &VersionedName,
    args: &CanonicalValue,
    draft: Option<&str>,
) -> Result<String, LibraryError> {
    let created = match draft {
        Some(id) => engine.create_in_draft(id, schema, args),
        None => engine.create(schema, args),
    };
    created.map(|id| id.to_string()).map_err(engine_error)
}

fn call_entity(
    engine: &mut Engine,
    entity: EntityId,
    trait_id: &TraitId,
    method: &str,
    args: &CanonicalValue,
    draft: Option<&str>,
) -> Result<(), LibraryError> {
    let result = match draft {
        Some(id) => engine.write_in_draft(id, entity, trait_id, method, args),
        None => engine.write(entity, trait_id, method, args),
    };
    result.map_err(engine_error)
}

fn draft_action(
    engine: &mut Engine,
    action: &str,
    id: Option<&str>,
    n: Option<u32>,
    rebase: bool,
    limit: usize,
) -> Result<serde_json::Value, LibraryError> {
    let missing = || LibraryError {
        status: 400,
        message: "draft id is required".to_owned(),
    };
    match action {
        "open" => engine
            .open_draft()
            .map(|id| serde_json::json!({ "id": id }))
            .map_err(engine_error),
        "list" => engine
            .list_drafts()
            .map(|ids| serde_json::json!({ "drafts": ids }))
            .map_err(engine_error),
        "discard" => {
            let id = id.ok_or_else(missing)?;
            engine.discard_draft(id).map(|()| serde_json::json!({ "ok": true })).map_err(engine_error)
        }
        "undo" => {
            let id = id.ok_or_else(missing)?;
            engine
                .undo_draft(id, n.unwrap_or(1))
                .map(|()| serde_json::json!({ "ok": true }))
                .map_err(engine_error)
        }
        "changeset" => {
            let id = id.ok_or_else(missing)?;
            engine.changeset(id, limit).map_err(engine_error)
        }
        "apply" => {
            let id = id.ok_or_else(missing)?;
            match engine.apply_draft(id, rebase).map_err(engine_error)? {
                synap_runtime::DraftApply::Applied => Ok(serde_json::json!({ "applied": true })),
                synap_runtime::DraftApply::Warning { entities } => {
                    Ok(serde_json::json!({ "applied": false, "warning": entities }))
                }
            }
        }
        other => Err(LibraryError {
            status: 400,
            message: format!("unknown draft action `{other}`"),
        }),
    }
}
fn batch_in(
    engine: &mut Engine,
    draft: &str,
    ops: serde_json::Value,
) -> Result<serde_json::Value, LibraryError> {
    let ops: Vec<synap_runtime::BatchOp> = match ops {
        serde_json::Value::Array(_) => serde_json::from_value(ops).map_err(|err| LibraryError {
            status: 400,
            message: format!("batch ops must be an array of operations: {err}"),
        })?,
        _ => {
            return Err(LibraryError {
                status: 400,
                message: "batch ops must be an array of operations".to_owned(),
            })
        }
    };
    engine.batch_in_draft(draft, ops).map_err(engine_error)
}

fn read_rows(
    engine: &Engine,
    projection: &str,
    key: Option<&[KeyScalar]>,
    limit: usize,
    draft: Option<&str>,
) -> Result<Vec<serde_json::Value>, LibraryError> {
    let root = match draft {
        Some(id) => synap_store::Volume::draft_root_name(id),
        None => synap_store::MAIN_ROOT.to_owned(),
    };
    let namespace = engine
        .projection_namespace_at(&root, projection)
        .ok_or_else(|| LibraryError {
            status: 404,
            message: format!("projection `{projection}` is unknown"),
        })?;
    // 前缀是 `range` 的窗口；没有前缀就顺着整条索引走。
    let window = match key {
        Some(key) => KeyWindow::Prefix(
            key.iter()
                .cloned()
                .map(KeyComponent::asc)
                .collect::<Vec<_>>(),
        ),
        None => KeyWindow::All,
    };
    let page = engine
        .volume()
        .view(&root)
        .and_then(|view| {
            view.projection_range(&namespace, &window, ScanDir::Forward, None, limit)
        })
        .map_err(|err| LibraryError {
            status: 500,
            message: err.to_string(),
        })?;
    let rows = page
        .rows
        .into_iter()
        .map(|row| {
            CanonicalValue::decode(&row.value)
                .map(|value| synap_runtime::to_json(&value))
                .map_err(|err| LibraryError {
                    status: 500,
                    message: err.to_string(),
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(id) = draft {
        engine.note_query(id, projection).map_err(engine_error)?;
    }
    Ok(rows)
}

/// 把 `["fact", -1800000000000]` 变成排序键前缀的标量。
fn key_scalars(value: serde_json::Value) -> Result<Vec<KeyScalar>, LibraryError> {
    let bad = |message: &str| LibraryError {
        status: 400,
        message: message.to_owned(),
    };
    let serde_json::Value::Array(items) = value else {
        return Err(bad("key must be a JSON array of scalars"));
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let scalar = match item {
            serde_json::Value::Null => KeyScalar::Null,
            serde_json::Value::Bool(value) => KeyScalar::Bool(value),
            serde_json::Value::Number(value) => match value.as_i64() {
                Some(value) => KeyScalar::Int(value),
                None => return Err(bad(&format!("key[{index}] must be an integer"))),
            },
            serde_json::Value::String(value) => KeyScalar::Text(value),
            serde_json::Value::Object(mut map) => {
                // 和值一样用 `$ref` 标签，见 `synap_runtime::from_json`。
                let Some(serde_json::Value::String(entity)) = map.remove("$ref") else {
                    return Err(bad(&format!(
                        "key[{index}] must be a scalar or {{\"$ref\": \"<uuid>\"}}"
                    )));
                };
                KeyScalar::Ref(parse_entity(&entity)?)
            }
            _ => return Err(bad(&format!("key[{index}] must be a scalar"))),
        };
        out.push(scalar);
    }
    Ok(out)
}

impl VaultFacts for EngineLibrary {
    fn root(&self) -> Result<Option<String>, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::Root(reply))
            .map_err(|_| "library thread stopped".to_owned())?;
        rx.recv().map_err(|_| "library thread stopped".to_owned())?
    }

    fn custody(&self) -> Result<String, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::Custody(reply))
            .map_err(|_| "library thread stopped".to_owned())?;
        rx.recv().map_err(|_| "library thread stopped".to_owned())?
    }
}

impl EngineLibrary {
    /// main 的 `blockset` 根。
    pub fn sync_root(&self) -> Result<Option<NodeHash>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::SyncRoot(reply), rx)
    }

    /// 这些节点里，本库已经有的。
    pub fn sync_nodes(
        &self,
        hashes: &[NodeHash],
    ) -> Result<Vec<(NodeHash, Vec<u8>)>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::SyncNodes {
                hashes: hashes.to_vec(),
                reply,
            },
            rx,
        )
    }

    /// main 的全部同步身份。
    pub fn sync_leaves(&self) -> Result<Vec<SyncId>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::SyncLeaves(reply), rx)
    }

    /// 按身份取密文帧（relay 只见不透明字节）。
    pub fn sync_frames(
        &self,
        ids: &[SyncId],
    ) -> Result<Vec<(SyncId, Vec<u8>)>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::SyncFrames {
                ids: ids.to_vec(),
                reply,
            },
            rx,
        )
    }

    /// 存对端帧。解密→重算身份→自证，失败整批拒绝，由调用方按小批重试。
    pub fn ingest_frames(
        &self,
        frames: &[(SyncId, Vec<u8>)],
    ) -> Result<usize, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::IngestFrames {
                frames: frames.to_vec(),
                reply,
            },
            rx,
        )
    }

    /// 一份查询、整组快照读（`POST /v1/read` 与 `WS /v1/watch` 共用同一入口）。
    pub fn read_group(
        &self,
        queries: &serde_json::Value,
    ) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::ReadGroup { queries: queries.clone(), reply },
            rx,
        )
    }
}

impl MainWatcher for EngineLibrary {
    fn subscribe_main(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.watch_tx.subscribe()
    }
}

fn store_error(err: StoreError) -> LibraryError {
    LibraryError {
        status: 500,
        message: err.to_string(),
    }
}

impl Library for EngineLibrary {
    fn describe(&self) -> Result<serde_json::Value, LibraryError> {
        self.describe_in(None)
    }

    fn describe_in(&self, draft: Option<&str>) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Describe {
                draft: draft.map(str::to_owned),
                reply,
            },
            rx,
        )
    }

    fn catalog(&self) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::Catalog(reply), rx)
    }

    fn schema_info(&self, name: &str) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::SchemaInfo {
                name: name.to_owned(),
                reply,
            },
            rx,
        )
    }

    fn trait_info(&self, name: &str) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::TraitInfo {
                name: name.to_owned(),
                reply,
            },
            rx,
        )
    }

    fn projection_info(&self, name: &str) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::ProjectionInfo {
                name: name.to_owned(),
                reply,
            },
            rx,
        )
    }

    fn get_entity(&self, entity: &str) -> Result<serde_json::Value, LibraryError> {
        let entity = parse_entity(entity)?;
        let (reply, rx) = mpsc::channel();
        self.ask(Job::Get { entity, draft: None, reply }, rx)
    }

    fn plugin(
        &self,
        source: &str,
        install: bool,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Plugin {
                source: source.to_owned(),
                install,
                draft: draft.map(str::to_owned),
                reply,
            },
            rx,
        )
    }

    fn create_entity(&self, schema: &str, args: serde_json::Value) -> Result<String, LibraryError> {
        let schema = VersionedName::parse(schema).map_err(|err| LibraryError {
            status: 400,
            message: err.to_string(),
        })?;
        let args = object_args(args)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Create {
                schema,
                args,
                draft: None,
                reply,
            },
            rx,
        )
    }

    fn call_entity(
        &self,
        entity: &str,
        trait_name: &str,
        method: &str,
        args: serde_json::Value,
    ) -> Result<(), LibraryError> {
        let entity = parse_entity(entity)?;
        let (name, major) = trait_name.rsplit_once('@').ok_or_else(|| LibraryError {
            status: 400,
            message: format!("trait `{trait_name}` must end with @major"),
        })?;
        let major: u16 = major.parse().map_err(|_| LibraryError {
            status: 400,
            message: format!("trait `{trait_name}` has a bad major version"),
        })?;
        let trait_id = TraitId::parse(name, major).map_err(|_| LibraryError {
            status: 400,
            message: format!("trait `{name}` is not namespace/name"),
        })?;
        let args = object_args(args)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Call {
                entity,
                trait_id,
                method: method.to_owned(),
                args,
                draft: None,
                reply,
            },
            rx,
        )
    }

    fn rows(
        &self,
        projection: &str,
        key: Option<serde_json::Value>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, LibraryError> {
        let key = key.map(key_scalars).transpose()?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Rows {
                projection: projection.to_owned(),
                key,
                limit,
                draft: None,
                reply,
            },
            rx,
        )
    }

    fn create_in(
        &self,
        schema: &str,
        args: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<String, LibraryError> {
        let schema = VersionedName::parse(schema).map_err(|err| LibraryError {
            status: 400,
            message: err.to_string(),
        })?;
        let args = object_args(args)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Create {
                schema,
                args,
                draft: draft.map(str::to_owned),
                reply,
            },
            rx,
        )
    }

    fn call_in(
        &self,
        entity: &str,
        trait_name: &str,
        method: &str,
        args: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<(), LibraryError> {
        let entity = parse_entity(entity)?;
        let (name, major) = trait_name.rsplit_once('@').ok_or_else(|| LibraryError {
            status: 400,
            message: format!("trait `{trait_name}` must end with @major"),
        })?;
        let major: u16 = major.parse().map_err(|_| LibraryError {
            status: 400,
            message: format!("trait `{trait_name}` has a bad major version"),
        })?;
        let trait_id = TraitId::parse(name, major).map_err(|_| LibraryError {
            status: 400,
            message: format!("trait `{name}` is not namespace/name"),
        })?;
        let args = object_args(args)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Call {
                entity,
                trait_id,
                method: method.to_owned(),
                args,
                draft: draft.map(str::to_owned),
                reply,
            },
            rx,
        )
    }

    fn rows_in(
        &self,
        projection: &str,
        key: Option<serde_json::Value>,
        limit: usize,
        draft: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, LibraryError> {
        let key = key.map(key_scalars).transpose()?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Rows {
                projection: projection.to_owned(),
                key,
                limit,
                draft: draft.map(str::to_owned),
                reply,
            },
            rx,
        )
    }

    fn read_group(
        &self,
        queries: serde_json::Value,
    ) -> Result<serde_json::Value, LibraryError> {
        EngineLibrary::read_group(self, &queries)
    }

    fn get_in(&self, entity: &str, draft: Option<&str>) -> Result<serde_json::Value, LibraryError> {
        let entity = parse_entity(entity)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Get {
                entity,
                draft: draft.map(str::to_owned),
                reply,
            },
            rx,
        )
    }

    fn draft(
        &self,
        action: &str,
        id: Option<&str>,
        n: Option<u32>,
        rebase: bool,
        limit: usize,
    ) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Draft {
                action: action.to_owned(),
                id: id.map(str::to_owned),
                n,
                rebase,
                limit,
                reply,
            },
            rx,
        )
    }

    fn batch(&self, draft: &str, ops: serde_json::Value) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Batch {
                draft: draft.to_owned(),
                ops,
                reply,
            },
            rx,
        )
    }
}

fn parse_entity(entity: &str) -> Result<EntityId, LibraryError> {
    entity.parse().map_err(|_| LibraryError {
        status: 400,
        message: format!("entity id `{entity}` is not a uuid v7"),
    })
}

fn stopped() -> LibraryError {
    LibraryError {
        status: 500,
        message: "library thread stopped".to_owned(),
    }
}

fn object_args(value: serde_json::Value) -> Result<CanonicalValue, LibraryError> {
    if value.is_null() {
        return Ok(CanonicalValue::map());
    }
    if !value.is_object() {
        return Err(LibraryError {
            status: 400,
            message: "args must be a JSON object".to_owned(),
        });
    }
    synap_runtime::from_json(&value).map_err(|message| LibraryError {
        status: 400,
        message,
    })
}

fn engine_error(err: synap_runtime::EngineError) -> LibraryError {
    let status = match &err {
        synap_runtime::EngineError::EntityNotFound(_)
        | synap_runtime::EngineError::UnknownSchema(_)
        | synap_runtime::EngineError::UnknownProjection(_) => 404,
        synap_runtime::EngineError::MultipleHeads { .. }
        | synap_runtime::EngineError::PluginConflict(_) => 409,
        synap_runtime::EngineError::AmbiguousSchema(_)
        | synap_runtime::EngineError::Plugin(_)
        | synap_runtime::EngineError::Draft(_)
        | synap_runtime::EngineError::Codec(_) => 400,
        synap_runtime::EngineError::Store(_)
        | synap_runtime::EngineError::Pool(_)
        | synap_runtime::EngineError::Worker(_)
        | synap_runtime::EngineError::Io(_)
        | synap_runtime::EngineError::AppliedReload { .. } => 500,
    };
    LibraryError {
        status,
        message: err.to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("{0}")]
    Engine(String),
}

/// 不起服务，直接在本进程里打开库做一件事（导出、导入）。节点在跑时库被锁住，会打不开。
pub fn with_engine<T>(
    data_dir: &Path,
    run: impl FnOnce(&mut Engine) -> Result<T, String>,
) -> Result<T, SessionError> {
    if !vault::exists(data_dir) {
        return Err(SessionError::Engine(format!(
            "{} is not a vault",
            data_dir.display()
        )));
    }
    let opened = vault::open_or_create(data_dir, "synap-node")?;
    let sources = plugin_sources(data_dir)?;
    let borrowed: Vec<&[u8]> = sources.iter().map(Vec::as_slice).collect();
    let mut engine = Engine::open(opened.into_volume(), &borrowed, 0)
        .map_err(|err| SessionError::Engine(err.to_string()))?;
    for issue in engine.issues() {
        eprintln!("warning: {}: {}", issue.subject, issue.message);
    }
    run(&mut engine).map_err(SessionError::Engine)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir() -> TempDir {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "synap-node-library-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    #[test]
    fn a_plugin_installed_through_the_library_is_usable_and_survives_restart() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "test").expect("open");
        let library = session.library;
        let guide = synap_runtime::AUTHORING_GUIDE;

        let checked = library.plugin(guide, false, None).expect("check");
        assert!(checked["steps"].as_array().unwrap().iter().any(|step| step["tool"] == "plugin" && step["ok"] == true), "{checked}");
        assert!(library
            .create_entity("me.course/grade@1", serde_json::json!({}))
            .is_err());

        let installed = library.plugin(guide, true, None).expect("install");
        assert!(installed["steps"].as_array().unwrap().iter().any(|step| step["ok"] == true), "{installed}");
        let id = library
            .create_entity(
                "me.course/grade@1",
                serde_json::json!({ "title": "algebra", "score": 42, "credits": 3 }),
            )
            .expect("create after install");
        assert_eq!(
            library.rows("me.course/failing", None, 10).unwrap().len(),
            1
        );
        library
            .call_entity(
                &id,
                "me.course/Graded@1",
                "rescore",
                serde_json::json!({ "score": 95 }),
            )
            .expect("call");
        assert_eq!(library.get_entity(&id).unwrap()["fields"]["score"], 95.0);

        // 同 id 再装一次覆盖同一个文件。
        let edited = guide.replace("note = \"text?\"", "note = \"text?\", room = \"text?\"");
        library.plugin(&edited, true, None).expect("additive install");
        drop(library);

        let session = open_session(&dir.0, "test").expect("reopen");
        let described = session.library.describe().unwrap();
        let grade = described["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|schema| schema["id"] == "me.course/grade@1")
            .cloned()
            .expect("installed plugin is loaded on restart");
        assert_eq!(grade["entities"], 1);
        assert_eq!(grade["fields"]["room"], "text?");
    }

    #[test]
    fn a_plugin_installed_into_a_draft_stays_out_of_main_until_applied() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "test").expect("open");
        let library = session.library;
        let opened = library.draft("open", None, None, true, 20).expect("open draft");
        let id = opened["id"].as_str().unwrap().to_owned();

        let report = library
            .plugin(synap_runtime::AUTHORING_GUIDE, true, Some(&id))
            .expect("stage into draft");
        assert_eq!(report["draft"], serde_json::json!(id));
        assert_eq!(
            report["entities"]["created"], 0,
            "definitions are not entities: {report}"
        );
        assert!(
            !report["definitions"].as_array().unwrap().is_empty(),
            "the caller gets the changeset to review: {report}"
        );

        let staged = library
            .draft("changeset", Some(&id), None, true, 20)
            .expect("changeset after staging");
        assert_eq!(
            staged["entities"]["created"], 0,
            "definitions are not entities: {staged}"
        );
        assert!(
            !staged["definitions"].as_array().unwrap().is_empty(),
            "{staged}"
        );

        let in_draft = library.describe_in(Some(&id)).expect("describe draft");
        assert!(
            in_draft["schemas"]
                .as_array()
                .unwrap()
                .iter()
                .any(|schema| schema["id"] == "me.course/grade@1"),
            "draft sees its own schema"
        );
        let main = library.describe().expect("describe main");
        assert!(
            !main["schemas"]
                .as_array()
                .unwrap()
                .iter()
                .any(|schema| schema["id"] == "me.course/grade@1"),
            "main must be untouched before apply"
        );

        library
            .create_in(
                "me.course/grade@1",
                serde_json::json!({ "title": "algebra", "score": 42, "credits": 3 }),
                Some(&id),
            )
            .expect("create against the draft-only schema");

        let with_entity = library
            .draft("changeset", Some(&id), None, true, 20)
            .expect("changeset after create");
        assert_eq!(
            with_entity["entities"]["created"], 1,
            "one real entity was created: {with_entity}"
        );
        assert_eq!(
            with_entity["entities"]["sample"][0]["after"]["$self"]["score"], 42.0,
            "{with_entity}"
        );

        library
            .draft("apply", Some(&id), None, true, 20)
            .expect("apply");
        let main = library.describe().expect("describe main after apply");
        assert!(
            main["schemas"]
                .as_array()
                .unwrap()
                .iter()
                .any(|schema| schema["id"] == "me.course/grade@1"),
            "apply moves the definition to main"
        );
    }

    #[test]
    fn a_draft_construct_is_queried_then_applied() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "test").expect("open");
        let library = session.library;
        library
            .plugin(synap_runtime::AUTHORING_GUIDE, true, None)
            .expect("install");
        let opened = library.draft("open", None, None, true, 20).expect("open draft");
        let id = opened["id"].as_str().unwrap().to_owned();
        library
            .create_in(
                "me.course/grade@1",
                serde_json::json!({ "title": "algebra", "score": 42, "credits": 3 }),
                Some(&id),
            )
            .expect("construct in draft");
        assert!(
            library.rows("me.course/failing", None, 10).unwrap().is_empty(),
            "main does not see the draft"
        );
        assert_eq!(
            library
                .rows_in("me.course/failing", None, 10, Some(&id))
                .unwrap()
                .len(),
            1
        );
        let applied = library
            .draft("apply", Some(&id), None, true, 20)
            .expect("apply");
        assert_eq!(applied["applied"], true, "{applied}");
        assert_eq!(library.rows("me.course/failing", None, 10).unwrap().len(), 1);
    }
}
