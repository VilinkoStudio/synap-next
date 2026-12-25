//! `serve` 握住的库。标准库随进程带上，`plugins/*.lua` 是这个库自己的插件。
//!
//! `Engine` 里的 Lua 状态不能跨线程。它住在自己的线程上，请求排队进去，做完再回来。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

use synap_core::{BlockHash, CanonicalValue, EntityId, KeyScalar, NodeHash, SyncId, TraitId};
use synap_runtime::{Engine, EngineError, Issue, VersionedName, SEARCH_PLUGIN, STDLIB};
use synap_store::{StoreError, Volume, MAIN_ROOT};
use synap_surface::{
    draft_target as shared_draft_target, page_limit, DraftAction, DraftCommand, ErrorCode, Library,
    LibraryError, MetadataQuery, VaultFacts, WritingCommand, DEFAULT_ROWS_LIMIT,
    MAX_BATCH_ENTITIES,
};
use synap_sync::{Comparison, Progress, SyncError};

use crate::vault::{self, VaultError};

pub struct Session {
    pub created: bool,
    pub server_name: String,
    /// Public identity of the opened volume, including on first creation.
    pub device_id: synap_store::DeviceId,
    pub library: Arc<EngineLibrary>,
}

pub struct EngineLibrary {
    tx: mpsc::Sender<Job>,
    thread: Option<std::thread::JoinHandle<()>>,
    watch_tx: tokio::sync::watch::Sender<Option<String>>,
}

/// 主根变化的推送。库线程在每次可能改变 main 的提交后广播最新根（hex，无提交时 `None`）。
/// HTTP 的 `/v1/watch` 与未来的 FFI 订阅都从这里拿 `Receiver`，只做翻译，不各写一套监听。
pub trait MainWatcher: Send + Sync {
    fn subscribe_main(&self) -> tokio::sync::watch::Receiver<Option<String>>;
}

/// Decision scoring service published in the vault settings.
#[derive(Clone, PartialEq, Eq)]
pub struct DecisionService {
    /// Complete System One endpoint URL.
    pub endpoint: String,
    /// Model name sent to the endpoint.
    pub model: String,
    /// Bearer API key; empty means no key.
    pub api_key: String,
}

impl std::fmt::Debug for DecisionService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // At this boundary the URL has not been parsed or checked for credentials yet.
        formatter
            .debug_struct("DecisionService")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// 库线程为什么没有做成一件同步的事。直连和中继都按它归类，错误码只在这里解释。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncRefusal {
    /// 本机读写失败，和对端给的东西无关。
    Storage,
    /// 差异超过一次比较能装下的量。
    TooLarge,
    /// 对端给的东西没有通过检查。
    Rejected,
}

impl From<&LibraryError> for SyncRefusal {
    fn from(err: &LibraryError) -> Self {
        match err.status {
            413 => Self::TooLarge,
            400..500 => Self::Rejected,
            _ => Self::Storage,
        }
    }
}

/// main 相对某个旧 `blockset` 根的样子，同一次库线程操作读出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainSince {
    /// 现在的 `blockset` 根。
    pub root: Option<NodeHash>,
    /// 旧根之后多出的身份。旧根的节点已经被回收时是 `None`。
    pub added: Option<Vec<SyncId>>,
}

/// main 比几个旧 `blockset` 根各多出多少身份，同一次库线程操作读出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainBehind {
    /// 现在的 `blockset` 根。
    pub main: Option<NodeHash>,
    /// 与传入的旧根逐个对应。旧根的节点已经被回收时是 `None`。
    pub behind: Vec<Option<usize>>,
}

/// 节点哈希配密文帧：同步对账里搬运的最小单位。
type NodeBlobs = Vec<(NodeHash, Vec<u8>)>;
/// 同步身份配密文帧：中继与对端之间交换的最小单位。
type SyncBlobs = Vec<(SyncId, Vec<u8>)>;

/// main 某一刻的全部内容：交给新成员的就是它。
pub struct PoolSnapshot {
    pub root: Option<NodeHash>,
    pub ids: Vec<SyncId>,
    /// 当时生效的定义块。
    pub defs: Vec<synap_core::BlockHash>,
}

enum Job {
    Maintenance {
        command: crate::maintenance::MaintenanceCommand,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Shutdown(mpsc::Sender<()>),
    Security {
        command: crate::security::SecurityCommand,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Root(mpsc::Sender<Result<Option<String>, String>>),
    Custody(mpsc::Sender<Result<String, String>>),
    VolumeBytes(mpsc::Sender<Result<u64, String>>),
    Create {
        schema: VersionedName,
        args: CanonicalValue,
        draft: Option<String>,
        reply: mpsc::Sender<Result<String, LibraryError>>,
    },
    Attach {
        entity: EntityId,
        trait_id: TraitId,
        schema: Option<VersionedName>,
        args: CanonicalValue,
        draft: Option<String>,
        reply: mpsc::Sender<Result<String, LibraryError>>,
    },
    Delete {
        entity: EntityId,
        draft: Option<String>,
        reply: mpsc::Sender<Result<(), LibraryError>>,
    },
    Writing {
        command: WritingCommand,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Call {
        entity: EntityId,
        trait_id: TraitId,
        method: String,
        args: CanonicalValue,
        draft: Option<String>,
        reply: mpsc::Sender<Result<(), LibraryError>>,
    },
    SearchSnapshot {
        draft: Option<String>,
        with_decision: bool,
        reply: mpsc::Sender<
            Result<(synap_runtime::SearchSnapshot, Option<DecisionService>), LibraryError>,
        >,
    },
    Search {
        query: String,
        limit: usize,
        draft: Option<String>,
        reply: mpsc::Sender<Result<Vec<serde_json::Value>, LibraryError>>,
    },
    Rows {
        projection: String,
        key: Option<Vec<KeyScalar>>,
        limit: usize,
        draft: Option<String>,
        reply: mpsc::Sender<Result<Vec<serde_json::Value>, LibraryError>>,
    },
    Metadata {
        query: MetadataQuery,
        draft: Option<String>,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    ReadGroup {
        draft: Option<String>,
        queries: serde_json::Value,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Get {
        entity: EntityId,
        draft: Option<String>,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    GetMany {
        entities: Vec<EntityId>,
        expected_heads: BTreeMap<EntityId, BTreeSet<BlockHash>>,
        draft: Option<String>,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    Draft {
        command: DraftCommand,
        reply: mpsc::Sender<Result<serde_json::Value, LibraryError>>,
    },
    RemoveView {
        draft: String,
        view: VersionedName,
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
        reply: mpsc::Sender<Result<NodeBlobs, LibraryError>>,
    },
    SyncLeaves(mpsc::Sender<Result<Vec<SyncId>, LibraryError>>),
    SyncCompare {
        remote: Option<NodeHash>,
        reply: mpsc::Sender<Result<Progress, LibraryError>>,
    },
    SyncSupply {
        comparison: Comparison,
        nodes: NodeBlobs,
        reply: mpsc::Sender<Result<Progress, LibraryError>>,
    },
    SyncSince {
        base: Option<NodeHash>,
        reply: mpsc::Sender<Result<MainSince, LibraryError>>,
    },
    SyncBehind {
        bases: Vec<Option<NodeHash>>,
        reply: mpsc::Sender<Result<MainBehind, LibraryError>>,
    },
    SyncLacks {
        ids: Vec<SyncId>,
        reply: mpsc::Sender<Result<Vec<SyncId>, LibraryError>>,
    },
    SyncFrames {
        ids: Vec<SyncId>,
        reply: mpsc::Sender<Result<SyncBlobs, LibraryError>>,
    },
    IngestFrames {
        frames: Vec<(SyncId, Vec<u8>)>,
        reply: mpsc::Sender<Result<usize, LibraryError>>,
    },
    PoolSnapshot(mpsc::Sender<Result<PoolSnapshot, LibraryError>>),
    PoolStorageKey(mpsc::Sender<Result<zeroize::Zeroizing<[u8; 32]>, LibraryError>>),
    SealPoolKey {
        peer: synap_store::DeviceId,
        context: Vec<u8>,
        reply: mpsc::Sender<Result<Vec<u8>, LibraryError>>,
    },
}

/// 打开或新建卷，装上标准库和 `plugins` 目录里的源码。
///
/// 预设只在这里做一次性的工作：缺页的新库补种、旧库的预设页迁移。之后的每次打开
/// 只读检查块头，没有能证实的旧版预设时不写 main。离线命令行（[`with_engine`]）
/// 不补种也不迁移。
pub fn open_session(data_dir: &Path, server_name: &str) -> Result<Session, SessionError> {
    open_session_with_key(data_dir, server_name, None)
}

/// Open a protected local vault with an externally held master key.
pub fn open_session_with_key(
    data_dir: &Path,
    server_name: &str,
    master: Option<&synap_store::MasterKey>,
) -> Result<Session, SessionError> {
    let opened = vault::open_or_create_with_key(data_dir, server_name, master)?;
    let created = opened.created;
    let name = opened.config.server_name.clone();
    let sources = plugin_sources(data_dir)?;
    let volume = opened.into_volume();
    let device_id = volume.device_id();
    let library = EngineLibrary::spawn(data_dir.to_path_buf(), volume, sources)?;
    Ok(Session {
        created,
        server_name: name,
        device_id,
        library: Arc::new(library),
    })
}

pub fn plugin_sources(data_dir: &Path) -> Result<Vec<Vec<u8>>, VaultError> {
    let mut sources = vec![
        STDLIB.as_bytes().to_vec(),
        include_bytes!("ui_settings.lua").to_vec(),
        include_bytes!("workspace.lua").to_vec(),
        include_bytes!("terminal.lua").to_vec(),
        SEARCH_PLUGIN.as_bytes().to_vec(),
    ];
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

impl Drop for EngineLibrary {
    fn drop(&mut self) {
        self.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl EngineLibrary {
    /// Perform local library maintenance on its worker.
    pub fn maintenance(
        &self,
        command: crate::maintenance::MaintenanceCommand,
    ) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::Maintenance { command, reply }, rx)
    }

    /// Stop the worker and release its volume lock before another session opens.
    pub fn close(&self) {
        let (reply, rx) = mpsc::channel();
        if self.tx.send(Job::Shutdown(reply)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// Local administration, serialized with all writes and garbage collection.
    pub fn security(
        &self,
        command: crate::security::SecurityCommand,
    ) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::Security { command, reply }, rx)
    }

    fn spawn(
        data_dir: PathBuf,
        volume: Volume,
        sources: Vec<Vec<u8>>,
    ) -> Result<Self, SessionError> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (watch_tx, _) = tokio::sync::watch::channel(None);
        let watch_tx_thread = watch_tx.clone();
        let startup_issues = Arc::new(Mutex::new(Vec::new()));
        let startup_issues_thread = startup_issues.clone();
        let metadata_issues = startup_issues.clone();
        let thread = std::thread::Builder::new()
            .name("synap-engine".to_owned())
            .spawn(move || {
                let borrowed: Vec<&[u8]> = sources.iter().map(Vec::as_slice).collect();
                match Engine::open(volume, &borrowed, 0).and_then(|mut engine| {
                    engine.protect_pages(protected_preset_ids());
                    // 只有存储故障会从这里上抛：那种情况库不可信，不能靠一条 Issue 掩盖。
                    // 可选预设（缺插件、坏 payload、多 Head）只记 Issue，库照常打开。
                    let issues = seed_workspace_pages(&mut engine)?;
                    for issue in &issues {
                        eprintln!(
                            "synap-engine startup issue: {}: {}",
                            issue.subject, issue.message
                        );
                    }
                    if let Ok(mut slot) = startup_issues_thread.lock() {
                        *slot = issues;
                    }
                    Ok(engine)
                }) {
                    Ok(engine) => {
                        // 首帧无空隙：先发布当前根，订阅从 Receiver 拿到起点再读首帧；唤醒只合并，不轮询。
                        // 读根失败就保持初始 `None`，不等于是“无根”。
                        if let Ok(root) = read_root(&engine) {
                            let _ = watch_tx_thread.send_replace(root);
                        }
                        let _ = ready_tx.send(Ok(()));
                        engine_thread(engine, rx, &data_dir, watch_tx_thread, metadata_issues);
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                    }
                }
            })
            .map_err(|err| SessionError::Engine(err.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                watch_tx,
                thread: Some(thread),
            }),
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
    startup_issues: Arc<Mutex<Vec<Issue>>>,
) {
    let mut gc = crate::gc::Scheduler::new(Instant::now());
    let mut idle = false;
    loop {
        let job = match gc.tick(engine.volume(), Instant::now(), idle) {
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(job) => job,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    idle = !wait.is_zero();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            // 没有要回收的：一直睡到下一个请求，不定时醒来看。
            None => match rx.recv() {
                Ok(job) => job,
                Err(mpsc::RecvError) => break,
            },
        };
        idle = false;
        match job {
            Job::Maintenance { command, reply } => {
                let diagnostics =
                    matches!(command, crate::maintenance::MaintenanceCommand::Diagnostics);
                let mut result = crate::maintenance::execute(&mut engine, _data_dir, command)
                    .map_err(LibraryError::invalid);
                if diagnostics {
                    if let Ok(value) = &mut result {
                        value["gc"] = gc.diagnostics(engine.volume());
                        gc.append_issue(value);
                    }
                }
                let _ = reply.send(result);
            }
            Job::Shutdown(reply) => {
                // 回收中的只读快照也持有卷锁，必须在通知调用方之前释放。
                drop(gc);
                drop(engine);
                let _ = reply.send(());
                return;
            }
            Job::Security { command, reply } => {
                let result = crate::security::execute(engine.volume(), _data_dir, command)
                    .map_err(LibraryError::invalid);
                let _ = reply.send(result);
            }
            Job::Root(reply) => {
                let _ = reply.send(read_root(&engine));
            }
            Job::Custody(reply) => {
                let _ = reply.send(read_custody(&engine));
            }
            Job::VolumeBytes(reply) => {
                let _ = reply.send(read_volume_bytes(&engine));
            }
            Job::Create {
                schema,
                args,
                draft,
                reply,
            } => {
                let is_main = draft.is_none();
                let _ = reply.send(create_entity(&mut engine, &schema, &args, draft.as_deref()));
                if is_main {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::Attach {
                entity,
                trait_id,
                schema,
                args,
                draft,
                reply,
            } => {
                let result =
                    engine.attach_in(entity, &trait_id, schema.as_ref(), args, draft.as_deref());
                if draft.is_none() && result.is_ok() {
                    broadcast_main(&engine, &watch_tx);
                }
                let _ = reply.send(result.map(|id| id.to_string()).map_err(engine_error));
            }
            Job::Delete {
                entity,
                draft,
                reply,
            } => {
                let result = crate::deletion::delete(&mut engine, entity, draft.as_deref());
                if draft.is_none() && result.is_ok() {
                    broadcast_main(&engine, &watch_tx);
                }
                let _ = reply.send(result.map_err(engine_error));
            }
            Job::Call {
                entity,
                trait_id,
                method,
                args,
                draft,
                reply,
            } => {
                let is_main = draft.is_none();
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
            Job::SearchSnapshot {
                draft,
                with_decision,
                reply,
            } => {
                let root = root_name(draft.as_deref());
                let result = engine
                    .search_snapshot(&root)
                    .map_err(engine_error)
                    .and_then(|snapshot| {
                        let decision = if with_decision {
                            read_decision_service(&engine)?
                        } else {
                            None
                        };
                        Ok((snapshot, decision))
                    });
                let _ = reply.send(result);
            }
            Job::Search {
                query,
                limit,
                draft,
                reply,
            } => {
                let root = root_name(draft.as_deref());
                let result = engine.search_at(&root, &query, limit).and_then(|rows| {
                    // 草稿搜索同样是重放依赖：查询词、上限和结果摘要一起记账。
                    if let Some(id) = draft.as_deref() {
                        engine.note_search(id, &query, limit, &rows)?;
                    }
                    Ok(rows)
                });
                let _ = reply.send(result.map_err(engine_error));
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
            Job::ReadGroup {
                queries,
                draft,
                reply,
            } => {
                let _ = reply.send(read_group(&engine, &queries, draft.as_deref()));
            }
            Job::Metadata {
                query,
                draft,
                reply,
            } => {
                let root = root_name(draft.as_deref());
                let catalogue = matches!(&query, MetadataQuery::Catalog | MetadataQuery::Describe);
                let wants_issues = draft.is_none() && catalogue;
                let mut result = match query {
                    MetadataQuery::Catalog => engine.catalog_at(&root),
                    MetadataQuery::Schema(name) => engine.schema_info_at(&root, &name),
                    MetadataQuery::Trait(name) => engine.trait_info_at(&root, &name),
                    MetadataQuery::Projection(name) => engine.projection_info_at(&root, &name),
                    MetadataQuery::Component(id) => engine.component_info_at(&root, &id),
                    MetadataQuery::PluginSource(id) => engine.plugin_source_at(&root, &id),
                    MetadataQuery::View(id) => engine.view_info_at(&root, &id),
                    MetadataQuery::Describe => engine.describe_at(&root),
                };
                if catalogue {
                    if let Ok(value) = &mut result {
                        value["protected_pages"] = serde_json::json!(engine
                            .protected_pages()
                            .iter()
                            .map(|id| id.to_string())
                            .collect::<Vec<_>>());
                    }
                }
                if wants_issues {
                    if let Ok(value) = &mut result {
                        append_startup_issues(value, &startup_issues);
                        gc.append_issue(value);
                    }
                }
                let _ = reply.send(result.map_err(engine_error));
            }
            Job::Get {
                entity,
                draft,
                reply,
            } => {
                let root = root_name(draft.as_deref());
                let result = (|| {
                    let value = engine.get_entity_at(&root, entity)?;
                    if let Some(id) = draft.as_deref() {
                        engine.note_read(id, &entity.to_string())?;
                    }
                    Ok(value)
                })();
                let _ = reply.send(result.map_err(engine_error));
            }
            Job::GetMany {
                entities,
                expected_heads,
                draft,
                reply,
            } => {
                let root = root_name(draft.as_deref());
                let result: Result<serde_json::Value, LibraryError> = (|| {
                    let value = engine
                        .get_many_at(&root, &entities, &expected_heads)
                        .map_err(engine_error)?;
                    if let Some(id) = draft.as_deref() {
                        engine.note_read_many(id, &entities).map_err(engine_error)?;
                    }
                    Ok(value)
                })();
                let _ = reply.send(result);
            }
            Job::Draft { command, reply } => {
                // 应用可能改变 main；其余草稿动作只动草稿，不唤醒 main 订阅。
                let applied = command.action() == DraftAction::Apply;
                let _ = reply.send(draft_command(&mut engine, command));
                if applied {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::Writing { command, reply } => {
                let touches_main = crate::writing::touches_main(&command);
                let _ = reply.send(crate::writing::run(&mut engine, command));
                if touches_main {
                    broadcast_main(&engine, &watch_tx);
                }
            }
            Job::RemoveView { draft, view, reply } => {
                let result = engine
                    .stage_remove_view(&draft, &view)
                    .and_then(|()| engine.changeset(&draft, 20));
                let _ = reply.send(result.map_err(engine_error));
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
            Job::PoolSnapshot(reply) => {
                let result = (|| -> Result<PoolSnapshot, StoreError> {
                    let volume = engine.volume();
                    let defs = volume.view(synap_store::MAIN_ROOT)?.defs()?;
                    Ok(PoolSnapshot {
                        root: volume.blockset_root()?,
                        ids: volume.blockset_ids()?,
                        defs: defs.into_iter().map(|(_, hash)| hash).collect(),
                    })
                })()
                .map_err(store_error);
                let _ = reply.send(result);
            }
            Job::PoolStorageKey(reply) => {
                let _ = reply.send(Ok(engine.volume().pool_storage_key()));
            }
            Job::SealPoolKey {
                peer,
                context,
                reply,
            } => {
                let result = engine
                    .volume()
                    .seal_pool_key(&peer, &context)
                    .map_err(store_error);
                let _ = reply.send(result);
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
            Job::SyncCompare { remote, reply } => {
                let _ =
                    reply.send(Comparison::start(engine.volume(), remote).map_err(compare_error));
            }
            Job::SyncSupply {
                comparison,
                nodes,
                reply,
            } => {
                let result = comparison.supply(engine.volume(), nodes);
                let _ = reply.send(result.map_err(compare_error));
            }
            Job::SyncSince { base, reply } => {
                let result = (|| {
                    let volume = engine.volume();
                    Ok(MainSince {
                        added: volume.blockset_since(base)?,
                        root: volume.blockset_root()?,
                    })
                })();
                let _ = reply.send(result.map_err(store_error));
            }
            Job::SyncBehind { bases, reply } => {
                let result = (|| {
                    let volume = engine.volume();
                    let mut behind = Vec::with_capacity(bases.len());
                    for base in bases {
                        behind.push(volume.blockset_since(base)?.map(|added| added.len()));
                    }
                    Ok(MainBehind {
                        main: volume.blockset_root()?,
                        behind,
                    })
                })();
                let _ = reply.send(result.map_err(store_error));
            }
            Job::SyncLacks { ids, reply } => {
                let _ = reply.send(engine.volume().blockset_lacks(&ids).map_err(store_error));
            }
            Job::SyncFrames { ids, reply } => {
                let _ = reply.send(engine.volume().sync_frames(&ids).map_err(store_error));
            }
            Job::IngestFrames { frames, reply } => {
                // 走运行时的安装同款校验：帧里的定义块先过兼容性检查，整批通过才落盘。
                let _ = reply.send(engine.ingest_sync_frames(&frames).map_err(ingest_error));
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

fn read_group(
    engine: &Engine,
    queries: &serde_json::Value,
    draft: Option<&str>,
) -> Result<serde_json::Value, LibraryError> {
    // A missing draft is `draft_missing`, never an "unknown projection" at a
    // root that does not exist.
    if let Some(id) = draft {
        engine
            .volume()
            .draft_steps(id)
            .map_err(|err| engine_error(err.into()))?;
    }
    let result = synap_runtime::read_group_at(
        engine,
        &serde_json::json!({ "queries": queries }),
        &root_name(draft),
    )
    .map_err(|err| {
        // The runtime already knows the reason; forward its code instead of
        // guessing one from the status a second time.
        LibraryError::coded(
            err.status,
            ErrorCode::parse(err.code).unwrap_or(ErrorCode::Internal),
            err.message,
        )
    })?;
    // 草稿的组读数按每个命名查询记一条依赖：定义、窗口、行摘要。
    if let Some(id) = draft {
        engine
            .note_group(id, queries, &result)
            .map_err(engine_error)?;
    }
    Ok(result)
}

const PAGE_SCHEMA: &str = "synap.workspace/page@2";
const PAGE_MIGRATION_SCHEMA: &str = "synap.workspace/page_migration@1";
const PRESET_RECENT_ID: &str = "00000000-0000-7000-8000-000000000101";
const PRESET_ATTENTION_ID: &str = "00000000-0000-7000-8000-000000000102";
const PRESET_CONTEXTS_ID: &str = "00000000-0000-7000-8000-000000000103";
const PRESET_TODAY_ID: &str = "00000000-0000-7000-8000-000000000104";
const PRESET_TODOS_ID: &str = "00000000-0000-7000-8000-000000000105";
const CONTEXT_MIGRATION_ID: &str = "00000000-0000-7000-8000-000000000106";

struct PresetTarget {
    id: &'static str,
    title: &'static str,
    projection: &'static str,
    position: i64,
    window: Option<&'static str>,
    icon: &'static str,
    listed: bool,
}

const PRESETS: [PresetTarget; 4] = [
    PresetTarget {
        id: PRESET_RECENT_ID,
        title: "最近",
        projection: "sys/timeline",
        position: -40,
        window: None,
        icon: "recent",
        listed: true,
    },
    PresetTarget {
        id: PRESET_TODAY_ID,
        title: "今日",
        projection: "sys/timeline",
        position: -30,
        window: Some("today"),
        icon: "today",
        listed: true,
    },
    PresetTarget {
        id: PRESET_TODOS_ID,
        title: "待办",
        projection: "synap.workspace/todos",
        position: -20,
        window: None,
        icon: "todos",
        listed: true,
    },
    PresetTarget {
        id: PRESET_ATTENTION_ID,
        title: "待处理",
        projection: "synap.workspace/attention",
        position: -10,
        window: None,
        icon: "attention",
        listed: false,
    },
];

/// 可选预设的失败不等于库坏了；只有存储层故障必须上抛。
fn is_storage_fault(err: &EngineError) -> bool {
    matches!(err, EngineError::Store(_))
}

fn preset_issue(subject: &str, message: &str) -> Issue {
    Issue {
        subject: subject.to_owned(),
        message: message.to_owned(),
    }
}

fn builtin_entity(raw: &str) -> EntityId {
    raw.parse().expect("builtin page id")
}

/// Host-protected workspace page ids: the current presets plus the retired
/// all-contexts page that legacy vaults still migrate away.
fn protected_preset_ids() -> Vec<EntityId> {
    PRESETS
        .iter()
        .map(|page| builtin_entity(page.id))
        .chain(std::iter::once(builtin_entity(PRESET_CONTEXTS_ID)))
        .collect()
}

fn preset_args(target: &PresetTarget) -> CanonicalValue {
    synap_runtime::from_json(&serde_json::json!({
        "title": target.title, "projection": target.projection, "position": target.position,
        "window": target.window, "listed": target.listed, "icon": target.icon,
    }))
    .expect("builtin page arguments")
}

/// 只有固定 ID、旧版出厂字段和创世时钟同时匹配，才允许改动。Schema 自动升级
/// 沿用旧时钟；用户写入即便把标题改回原样，也不会再次成为出厂值。
fn seed_page(
    engine: &mut Engine,
    schema: &VersionedName,
    id: &str,
    target: Option<&PresetTarget>,
) -> Result<(), EngineError> {
    let entity = builtin_entity(id);
    let view = engine.volume().view(MAIN_ROOT)?;
    let heads = view.heads(&entity)?;
    if heads.is_empty() {
        if let Some(target) = target {
            engine.ensure_preset(entity, schema, &preset_args(target))?;
        }
        return Ok(());
    }
    let [hash] = heads.as_slice() else {
        return Err(EngineError::MultipleHeads {
            entity,
            heads: heads.len(),
        });
    };
    let head = view
        .block(hash)?
        .ok_or(EngineError::EntityNotFound(entity))?;
    if head.header.is_tombstone {
        return Ok(());
    }
    if head.header.schema_id != schema.name {
        return Err(EngineError::MigrationRequired {
            schema: schema.to_string(),
            reason: format!("preset belongs to {}", head.header.schema_id),
        });
    }
    let payload = CanonicalValue::decode(&head.payload)?;
    let fields = engine.registry().fields(schema, &payload)?;
    let text = |key: &str| match fields.get(key) {
        Some(CanonicalValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    if ["icon", "view_id", "entity", "prefix"]
        .iter()
        .any(|key| !matches!(fields.get(*key), None | Some(CanonicalValue::Null)))
    {
        return Ok(());
    }
    let (title, projection) = match target {
        Some(page) if id == PRESET_RECENT_ID => ("时间线", page.projection),
        Some(page) => (page.title, page.projection),
        None => ("全部情景", "synap.workspace/contexts"),
    };
    if text("title") != Some(title)
        || text("projection") != Some(projection)
        || text("window") != target.and_then(|page| page.window)
    {
        return Ok(());
    }
    let Some(CanonicalValue::Int(position)) = fields.get("position") else {
        return Ok(());
    };
    let Some(CanonicalValue::Bool(listed)) = fields.get("listed") else {
        return Ok(());
    };
    let original = match id {
        PRESET_RECENT_ID => *position == -30 && *listed,
        PRESET_ATTENTION_ID => *position == -20 && *listed,
        PRESET_CONTEXTS_ID => *position == -10 && *listed,
        _ => false,
    };
    let daily = target.is_some_and(|p| p.position == *position && p.listed == *listed);
    if !original && !daily {
        return Ok(());
    }
    let genesis = synap_core::Hlc {
        physical_ms: 0,
        logical: 0,
        node_id: 0,
    };
    if head.header.hlc != genesis {
        // 老版本先写入「日常」再收起待处理。只认从无标签创世块出发的那一步，
        // 跳过其后的确定性 Schema 升级；多一次用户写入就不自动处理。
        if !original
            || id == PRESET_CONTEXTS_ID
            || !matches!(
                payload.get("tags").and_then(|tags| tags.get("tags")),
                Some(CanonicalValue::List(tags)) if matches!(tags.as_slice(), [CanonicalValue::String(s)] if s == "日常")
            )
        {
            return Ok(());
        }
        let mut cursor = head;
        loop {
            let [parent] = cursor.header.parents.as_slice() else {
                return Ok(());
            };
            let Some(previous) = view.block(parent)? else {
                return Ok(());
            };
            if previous.header.hlc == genesis {
                if CanonicalValue::decode(&previous.payload)?
                    .get("tags")
                    .is_some()
                {
                    return Ok(());
                }
                break;
            }
            if previous.header.hlc != cursor.header.hlc || cursor.header.author.is_some() {
                return Ok(());
            }
            cursor = previous;
        }
    }
    drop(view);
    engine.migrate_preset(entity, *hash, schema, target.map(preset_args).as_ref())
}

fn context_page_id(context: EntityId) -> EntityId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"synap.workspace/page@2/context");
    hasher.update(context.as_bytes());
    let hash = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash.as_bytes()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    EntityId::try_from_bytes(bytes).expect("context page id has v7 bits")
}

fn migrate_context_pages(engine: &mut Engine) -> Result<Vec<Issue>, EngineError> {
    let mut issues = Vec::new();
    let marker_schema =
        VersionedName::parse(PAGE_MIGRATION_SCHEMA).expect("builtin page migration schema");
    if engine.registry().schema_revision(&marker_schema).is_none() {
        return Ok(vec![preset_issue(
            "context pages",
            "schema synap.workspace/page_migration@1 is not installed; existing contexts are not registered",
        )]);
    }
    let marker_id = builtin_entity(CONTEXT_MIGRATION_ID);
    let view = engine.volume().view(MAIN_ROOT)?;
    if !view.heads(&marker_id)?.is_empty() {
        return Ok(Vec::new());
    }
    let page_schema = VersionedName::parse(PAGE_SCHEMA).expect("builtin page schema");
    // 复用两个已有索引，不遍历业务实体、也不按具体 Schema 判断情景。
    let contexts = engine.rows_at(MAIN_ROOT, "synap.workspace/contexts", None, usize::MAX)?;
    let mut mapped = std::collections::BTreeSet::new();
    if !contexts.is_empty() {
        for page in engine.rows_at(MAIN_ROOT, "synap.workspace/all_pages", None, usize::MAX)? {
            if let Some(id) = page["entity"]["$ref"].as_str() {
                mapped.insert(id.to_owned());
            }
        }
    }
    for (index, row) in contexts.iter().enumerate() {
        let Some(id) = row["id"]["$ref"].as_str() else {
            continue;
        };
        if mapped.contains(id) {
            continue;
        }
        let context: EntityId = id.parse().expect("typed context reference");
        if view.heads(&context)?.len() != 1 {
            continue;
        }
        let title = row["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("情景");
        let page_id = context_page_id(context);
        let args = synap_runtime::from_json(&serde_json::json!({
            "title": title,
            "position": (index as i64) * 10,
            "listed": true,
            "icon": "context",
            "entity": {"$ref": context.to_string()},
        }))
        .expect("context page arguments");
        match engine.ensure_preset(page_id, &page_schema, &args) {
            Ok(()) => {}
            Err(err) if is_storage_fault(&err) => return Err(err),
            Err(err) => issues.push(preset_issue(
                &format!("context page {page_id}"),
                &err.to_string(),
            )),
        }
    }

    // 已登记的页在重试时由 all_pages 去重；失败时不能提前写完成标记。
    if !issues.is_empty() {
        return Ok(issues);
    }
    let marker_args = synap_runtime::from_json(&serde_json::json!({ "version": 1 }))
        .expect("builtin page migration arguments");
    match engine.ensure_preset(marker_id, &marker_schema, &marker_args) {
        Ok(()) => {}
        Err(err) if is_storage_fault(&err) => return Err(err),
        Err(err) => issues.push(preset_issue(
            &format!("context migration {CONTEXT_MIGRATION_ID}"),
            &err.to_string(),
        )),
    }
    Ok(issues)
}

/// 补种工作区预设、迁移旧版预设页，并一次性登记既有情景的实体页。
///
/// 新库写入最近/今日/待办/待处理；旧库只在预设实体还没有头块时补缺，已有页面
/// 经 Schema `upgrade` 原地升级，用户选择（标题、顺序、是否列出、数据源和删除）
/// 都不改写。既有情景的登记由固定标记保证只做一次，跨设备按内容确定性收敛。
fn seed_workspace_pages(engine: &mut Engine) -> Result<Vec<Issue>, EngineError> {
    let schema = VersionedName::parse(PAGE_SCHEMA).expect("builtin page schema");
    if engine.registry().schema_revision(&schema).is_none() {
        return Ok(vec![preset_issue(
            "preset workspace pages",
            "schema synap.workspace/page@2 is not installed; sidebar presets are skipped",
        )]);
    }
    let mut issues = Vec::new();
    let presets = PRESETS
        .iter()
        .map(|page| (page.id, Some(page)))
        .chain(std::iter::once((PRESET_CONTEXTS_ID, None)));
    for (id, target) in presets {
        match seed_page(engine, &schema, id, target) {
            Ok(()) => {}
            Err(err) if is_storage_fault(&err) => return Err(err),
            Err(err) => issues.push(preset_issue(&format!("preset {id}"), &err.to_string())),
        }
    }
    match migrate_context_pages(engine) {
        Ok(context_issues) => issues.extend(context_issues),
        Err(err) if is_storage_fault(&err) => return Err(err),
        Err(err) => issues.push(preset_issue("context pages", &err.to_string())),
    }
    Ok(issues)
}

/// `describe`/`catalog` 的 `issues` 是客户端和维护命令的问题入口。启动时补种/迁移
/// 的可选预设问题并进同一份清单，不另开一套。
fn append_startup_issues(value: &mut serde_json::Value, startup: &Mutex<Vec<Issue>>) {
    let Ok(issues) = startup.lock() else {
        return;
    };
    if issues.is_empty() {
        return;
    }
    let Some(list) = value
        .get_mut("issues")
        .and_then(|issues| issues.as_array_mut())
    else {
        return;
    };
    for issue in issues.iter() {
        list.push(serde_json::json!({
            "subject": issue.subject,
            "message": issue.message,
        }));
    }
}

fn read_custody(engine: &Engine) -> Result<String, String> {
    match engine.volume().custody().map_err(|err| err.to_string())? {
        synap_store::MasterCustody::Embedded => Ok("embedded".to_owned()),
        synap_store::MasterCustody::External => Ok("external".to_owned()),
    }
}

fn read_volume_bytes(engine: &Engine) -> Result<u64, String> {
    engine
        .volume()
        .volume_bytes()
        .map_err(|err| err.to_string())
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

fn draft_command(
    engine: &mut Engine,
    command: DraftCommand,
) -> Result<serde_json::Value, LibraryError> {
    match command {
        DraftCommand::Open => engine
            .open_draft()
            .map(|id| serde_json::json!({ "id": id }))
            .map_err(engine_error),
        DraftCommand::List => engine
            .list_drafts()
            .map(|ids| serde_json::json!({ "drafts": ids }))
            .map_err(engine_error),
        DraftCommand::Discard { id } => engine
            .discard_draft(&id)
            .map(|()| serde_json::json!({ "ok": true }))
            .map_err(engine_error),
        DraftCommand::Undo { id, n } => engine
            .undo_draft(&id, n.unwrap_or(1))
            .map(|()| serde_json::json!({ "ok": true }))
            .map_err(engine_error),
        DraftCommand::Changeset { id, limit } => engine.changeset(&id, limit).map_err(engine_error),
        DraftCommand::ApplyIfCurrent { id, rebase, root } => {
            // Reviewed publish. The comparison and the publication run in this
            // one engine job, so no other draft write can slip between them.
            // The reviewer decides `rebase`: a plain review leaves it off, so a
            // moved main is a conflict instead of a silent replay.
            let current = engine
                .volume()
                .draft_record(&id)
                .map_err(|err| engine_error(err.into()))?;
            if current.hash().hex() != root {
                return Err(LibraryError::draft_changed(&id));
            }
            // `apply_draft` re-checks the base/main relation inside the store
            // write transaction. A rebase is only allowed when the review that
            // produced the token already acknowledged main had moved.
            apply_result(engine, &id, rebase)
        }
        DraftCommand::Batch { id, ops } => batch_in(engine, &id, ops),
    }
}

fn apply_result(
    engine: &mut Engine,
    draft: &str,
    rebase: bool,
) -> Result<serde_json::Value, LibraryError> {
    match engine.apply_draft(draft, rebase) {
        Ok(synap_runtime::DraftApply::Applied) => Ok(serde_json::json!({ "applied": true })),
        Ok(synap_runtime::DraftApply::Warning { entities }) => {
            Ok(serde_json::json!({ "applied": false, "warning": entities }))
        }
        // The store rejects the publish for exactly one reason: main moved
        // after the review and the caller did not confirm a replay.
        Err(EngineError::Store(
            StoreError::ExpectedRootMismatch { .. } | StoreError::DraftStale,
        )) => Err(LibraryError::main_moved(draft)),
        Err(err) => Err(engine_error(err)),
    }
}

fn batch_in(
    engine: &mut Engine,
    draft: &str,
    ops: serde_json::Value,
) -> Result<serde_json::Value, LibraryError> {
    let ops: Vec<synap_runtime::BatchOp> = match ops {
        serde_json::Value::Array(_) => serde_json::from_value(ops).map_err(|err| {
            LibraryError::invalid(format!("batch ops must be an array of operations: {err}"))
        })?,
        _ => {
            return Err(LibraryError::invalid(
                "batch ops must be an array of operations",
            ))
        }
    };
    engine.batch_in_draft(draft, ops).map_err(engine_error)
}

/// 显式点名草稿时，空 id 与纯空白都是调用错误，绝不悄悄退回 main。
/// 规则只有 [`synap_surface::draft_target`] 一份，这里只补 `String` 所有权。
fn draft_target(draft: Option<&str>) -> Result<Option<String>, LibraryError> {
    shared_draft_target(draft).map(|id| id.map(str::to_owned))
}

fn root_name(draft: Option<&str>) -> Cow<'static, str> {
    match draft {
        Some(id) => Cow::Owned(Volume::draft_root_name(id)),
        None => Cow::Borrowed(synap_store::MAIN_ROOT),
    }
}

const DECISION_SERVICE_SCHEMA: &str = "synap.settings/decision_service@1";
const DECISION_SERVICES_PROJECTION: &str = "synap.settings/decision_services";

fn invalid_decision_config() -> LibraryError {
    LibraryError::invalid("decision service configuration is invalid")
}

fn read_decision_service(engine: &Engine) -> Result<Option<DecisionService>, LibraryError> {
    let rows = engine
        .rows_at(
            synap_store::MAIN_ROOT,
            DECISION_SERVICES_PROJECTION,
            None,
            1,
        )
        .map_err(engine_error)?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let entity = row
        .get("id")
        .and_then(|id| id.get("$ref"))
        .and_then(serde_json::Value::as_str)
        .and_then(|text| text.parse::<EntityId>().ok())
        .ok_or_else(invalid_decision_config)?;
    let schema =
        VersionedName::parse(DECISION_SERVICE_SCHEMA).map_err(|_| invalid_decision_config())?;
    let revision = engine
        .registry()
        .schema_revision(&schema)
        .ok_or_else(invalid_decision_config)?;
    let view = engine
        .volume()
        .view(synap_store::MAIN_ROOT)
        .map_err(|err| engine_error(err.into()))?;
    let heads = view
        .heads(&entity)
        .map_err(|err| engine_error(err.into()))?;
    let [head] = heads.as_slice() else {
        return Err(invalid_decision_config());
    };
    let block = view
        .block(head)
        .map_err(|err| engine_error(err.into()))?
        .ok_or_else(invalid_decision_config)?;
    if block.header.is_tombstone
        || block.header.entity_id != entity
        || block.header.schema_id.as_str() != schema.name.as_str()
        || block.header.schema_version != revision
    {
        return Err(invalid_decision_config());
    }
    let payload = CanonicalValue::decode(&block.payload).map_err(|_| invalid_decision_config())?;
    let fields = engine
        .registry()
        .fields(&schema, &payload)
        .map_err(|_| invalid_decision_config())?;
    let text = |name: &str| match fields.get(name) {
        Some(CanonicalValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let endpoint = text("endpoint").ok_or_else(invalid_decision_config)?;
    let model = text("model").ok_or_else(invalid_decision_config)?;
    let api_key = text("api_key").ok_or_else(invalid_decision_config)?;
    if endpoint.trim().is_empty()
        || model.trim().is_empty()
        || (!api_key.is_empty() && api_key.trim().is_empty())
        || !matches!(fields.get("revision"), Some(CanonicalValue::Int(_)))
    {
        return Err(invalid_decision_config());
    }
    Ok(Some(DecisionService {
        endpoint: endpoint.to_owned(),
        model: model.to_owned(),
        api_key: api_key.to_owned(),
    }))
}

fn read_rows(
    engine: &Engine,
    projection: &str,
    key: Option<&[KeyScalar]>,
    limit: usize,
    draft: Option<&str>,
) -> Result<Vec<serde_json::Value>, LibraryError> {
    // 不知道的草稿先报草稿不存在，别让下一条查询说成“投影不存在”。
    if let Some(id) = draft {
        engine
            .volume()
            .draft_steps(id)
            .map_err(|err| engine_error(err.into()))?;
    }
    let root = root_name(draft);
    // 目标与投影先校验：不存在的投影不能因为空页变成一个成功结果。
    engine
        .projection_namespace_at(&root, projection)
        .ok_or_else(|| LibraryError::unknown_projection(projection))?;
    // `limit=0` 是唯一兼容的空页：目标与投影都已校验，错误不会被这个空页盖住。
    if limit == 0 {
        return Ok(Vec::new());
    }
    // 窗口上限只有 surface 一张表；库不悄悄截断也不返回空页。
    let limit = page_limit(Some(limit), DEFAULT_ROWS_LIMIT)?;
    let rows = engine
        .rows_at(&root, projection, key, limit)
        .map_err(engine_error)?;
    // 草稿读记下窗口和这一页：重放时只核这个窗口，别的修改不算相关。
    if let Some(id) = draft {
        engine
            .note_rows(id, projection, key, limit, &rows)
            .map_err(engine_error)?;
    }
    Ok(rows)
}

/// 把 `["fact", -1800000000000]` 变成排序键前缀的标量。
fn key_scalars(value: serde_json::Value) -> Result<Vec<KeyScalar>, LibraryError> {
    let bad = LibraryError::invalid;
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

    fn volume_bytes(&self) -> Result<Option<u64>, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::VolumeBytes(reply))
            .map_err(|_| "library thread stopped".to_owned())?;
        Ok(Some(
            rx.recv()
                .map_err(|_| "library thread stopped".to_owned())??,
        ))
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

    /// 开始和对端的 `blockset` 树比较。
    pub fn compare(&self, remote: Option<NodeHash>) -> Result<Progress, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::SyncCompare { remote, reply }, rx)
    }

    /// 把对端送来的节点交给进行中的比较。
    pub fn supply(
        &self,
        comparison: Comparison,
        nodes: NodeBlobs,
    ) -> Result<Progress, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::SyncSupply {
                comparison,
                nodes,
                reply,
            },
            rx,
        )
    }

    /// main 现在的 `blockset` 根，以及比 `base` 多出的身份。
    pub fn sync_since(&self, base: Option<NodeHash>) -> Result<MainSince, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::SyncSince { base, reply }, rx)
    }

    /// main 比每个 `bases` 各多出多少身份。
    pub fn sync_behind(&self, bases: Vec<Option<NodeHash>>) -> Result<MainBehind, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::SyncBehind { bases, reply }, rx)
    }

    /// 这些身份里 main 还没有的。
    pub fn sync_lacks(&self, ids: Vec<SyncId>) -> Result<Vec<SyncId>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::SyncLacks { ids, reply }, rx)
    }

    /// 本库设备的池存储密钥，由设备种子派生。
    pub fn pool_storage_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::PoolStorageKey(reply), rx)
    }

    /// 用现有内容密钥给 `peer` 做认证 HPKE 密封。
    pub fn seal_pool_key(
        &self,
        peer: synap_store::DeviceId,
        context: Vec<u8>,
    ) -> Result<Vec<u8>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::SealPoolKey {
                peer,
                context,
                reply,
            },
            rx,
        )
    }

    /// 同一次库线程操作读出，各部分说的是同一个 main。
    pub fn pool_snapshot(&self) -> Result<PoolSnapshot, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::PoolSnapshot(reply), rx)
    }

    /// 按身份取密文帧（relay 只见不透明字节）。
    pub fn sync_frames(&self, ids: &[SyncId]) -> Result<Vec<(SyncId, Vec<u8>)>, LibraryError> {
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
    pub fn ingest_frames(&self, frames: &[(SyncId, Vec<u8>)]) -> Result<usize, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::IngestFrames {
                frames: frames.to_vec(),
                reply,
            },
            rx,
        )
    }

    /// Pin one retrieval snapshot and optionally its published decision service.
    pub fn recall_snapshot(
        &self,
        draft: Option<&str>,
        with_decision: bool,
    ) -> Result<(synap_runtime::SearchSnapshot, Option<DecisionService>), LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::SearchSnapshot {
                draft: draft_target(draft)?,
                with_decision,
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
        self.read_group_in(queries, None)
    }

    /// Read the same keyed projection windows used by the client in a draft.
    pub fn read_group_in(
        &self,
        queries: &serde_json::Value,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::ReadGroup {
                draft: draft_target(draft)?,
                queries: queries.clone(),
                reply,
            },
            rx,
        )
    }
}

impl MainWatcher for EngineLibrary {
    fn subscribe_main(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.watch_tx.subscribe()
    }
}

fn compare_error(err: SyncError) -> LibraryError {
    match err {
        SyncError::Protocol(_) => LibraryError::new(400, err.to_string()),
        SyncError::TooLarge => LibraryError::new(413, err.to_string()),
        SyncError::Store(err) => store_error(err),
    }
}

fn store_error(err: StoreError) -> LibraryError {
    LibraryError::internal(err.to_string())
}

impl Library for EngineLibrary {
    fn metadata(
        &self,
        query: MetadataQuery,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError> {
        let draft = draft_target(draft)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Metadata {
                query,
                draft,
                reply,
            },
            rx,
        )
    }

    fn get_entity(&self, entity: &str) -> Result<serde_json::Value, LibraryError> {
        let entity = parse_entity(entity)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Get {
                entity,
                draft: None,
                reply,
            },
            rx,
        )
    }

    fn stage_remove_view(
        &self,
        draft: &str,
        view: &str,
    ) -> Result<serde_json::Value, LibraryError> {
        let view =
            VersionedName::parse(view).map_err(|err| LibraryError::invalid(err.to_string()))?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::RemoveView {
                draft: draft.to_owned(),
                view,
                reply,
            },
            rx,
        )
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
                draft: draft_target(draft)?,
                reply,
            },
            rx,
        )
    }

    fn create_entity(&self, schema: &str, args: serde_json::Value) -> Result<String, LibraryError> {
        let schema =
            VersionedName::parse(schema).map_err(|err| LibraryError::invalid(err.to_string()))?;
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
        let trait_id = synap_runtime::parse_trait(trait_name)
            .map_err(|err| LibraryError::invalid(err.to_string()))?;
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

    fn search(
        &self,
        query: &str,
        limit: usize,
        draft: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Search {
                query: query.into(),
                limit,
                draft: draft_target(draft)?,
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
        let schema =
            VersionedName::parse(schema).map_err(|err| LibraryError::invalid(err.to_string()))?;
        let args = object_args(args)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Create {
                schema,
                args,
                draft: draft_target(draft)?,
                reply,
            },
            rx,
        )
    }

    fn attach_in(
        &self,
        entity: &str,
        trait_name: &str,
        schema: Option<&str>,
        args: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<String, LibraryError> {
        let trait_id = synap_runtime::parse_trait(trait_name)
            .map_err(|err| LibraryError::invalid(err.to_string()))?;
        let schema = schema
            .map(VersionedName::parse)
            .transpose()
            .map_err(|err| LibraryError::invalid(err.to_string()))?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Attach {
                entity: parse_entity(entity)?,
                trait_id,
                schema,
                args: object_args(args)?,
                draft: draft_target(draft)?,
                reply,
            },
            rx,
        )
    }
    fn delete_in(&self, entity: &str, draft: Option<&str>) -> Result<(), LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Delete {
                entity: parse_entity(entity)?,
                draft: draft_target(draft)?,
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
        let trait_id = synap_runtime::parse_trait(trait_name)
            .map_err(|err| LibraryError::invalid(err.to_string()))?;
        let args = object_args(args)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Call {
                entity,
                trait_id,
                method: method.to_owned(),
                args,
                draft: draft_target(draft)?,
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
                draft: draft_target(draft)?,
                reply,
            },
            rx,
        )
    }

    fn read_group(&self, queries: serde_json::Value) -> Result<serde_json::Value, LibraryError> {
        EngineLibrary::read_group(self, &queries)
    }

    fn read_group_in(
        &self,
        queries: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError> {
        EngineLibrary::read_group_in(self, &queries, draft)
    }

    fn get_in(&self, entity: &str, draft: Option<&str>) -> Result<serde_json::Value, LibraryError> {
        let entity = parse_entity(entity)?;
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::Get {
                entity,
                draft: draft_target(draft)?,
                reply,
            },
            rx,
        )
    }

    fn get_many(
        &self,
        entities: &[String],
        expected_heads: &BTreeMap<String, Vec<String>>,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError> {
        let draft = draft_target(draft)?;
        if entities.is_empty() {
            return Err(LibraryError::invalid(
                "entities must contain at least one uuid v7",
            ));
        }
        if entities.len() > MAX_BATCH_ENTITIES {
            return Err(LibraryError::coded(
                413,
                ErrorCode::QueryTooLarge,
                format!("entities accepts at most {MAX_BATCH_ENTITIES} ids"),
            ));
        }
        let parsed: Vec<EntityId> = entities
            .iter()
            .map(|entity| parse_entity(entity))
            .collect::<Result<_, _>>()?;
        let requested: BTreeSet<EntityId> = parsed.iter().copied().collect();
        let mut checked: BTreeMap<EntityId, BTreeSet<BlockHash>> = BTreeMap::new();
        for (id_text, heads) in expected_heads {
            let id = parse_entity(id_text)?;
            if !requested.contains(&id) {
                return Err(LibraryError::invalid(format!(
                    "expected_heads names entity `{id_text}` that is not in entities"
                )));
            }
            let mut hashes = BTreeSet::new();
            for head in heads {
                let hash = parse_head_hash(head).ok_or_else(|| {
                    LibraryError::invalid(format!(
                        "expected_heads for `{id_text}` must contain 64-character hex block hashes"
                    ))
                })?;
                hashes.insert(hash);
            }
            if checked.insert(id, hashes).is_some() {
                return Err(LibraryError::invalid(format!(
                    "expected_heads repeats entity `{id_text}`"
                )));
            }
        }
        let (reply, rx) = mpsc::channel();
        self.ask(
            Job::GetMany {
                entities: parsed,
                expected_heads: checked,
                draft,
                reply,
            },
            rx,
        )
    }

    fn draft(&self, command: DraftCommand) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::Draft { command, reply }, rx)
    }

    fn writing(&self, command: WritingCommand) -> Result<serde_json::Value, LibraryError> {
        let (reply, rx) = mpsc::channel();
        self.ask(Job::Writing { command, reply }, rx)
    }
}

pub(crate) fn parse_entity(entity: &str) -> Result<EntityId, LibraryError> {
    entity
        .parse()
        .map_err(|_| LibraryError::invalid(format!("entity id `{entity}` is not a uuid v7")))
}

pub(crate) fn parse_head_hash(text: &str) -> Option<BlockHash> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut raw = [0u8; 32];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        raw[index] = (hi << 4) | lo;
    }
    Some(BlockHash::from_bytes(raw))
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn stopped() -> LibraryError {
    LibraryError::internal("library thread stopped")
}

pub(crate) fn object_args(value: serde_json::Value) -> Result<CanonicalValue, LibraryError> {
    if value.is_null() {
        return Ok(CanonicalValue::map());
    }
    if !value.is_object() {
        return Err(LibraryError::invalid("args must be a JSON object"));
    }
    synap_runtime::from_json(&value).map_err(LibraryError::invalid)
}

/// The one place an engine failure becomes a typed surface error. The reason
/// comes from the variant, never from a status code chosen afterwards.
/// 存储层说「这批帧不对」的那几种错是对端内容的问题，不能报成本机读写故障。
fn ingest_error(err: synap_runtime::EngineError) -> LibraryError {
    use StoreError::*;
    match &err {
        synap_runtime::EngineError::Store(
            Crypto(_) | Core(_) | BadFrame | SyncMismatch | MissingParent | ParentEntity
            | SchemaMismatch | MissingBlock,
        ) => LibraryError::new(422, err.to_string()),
        _ => engine_error(err),
    }
}

pub(crate) fn engine_error(err: synap_runtime::EngineError) -> LibraryError {
    let message = err.to_string();
    match &err {
        synap_runtime::EngineError::EntityNotFound(entity) => {
            LibraryError::not_found(format!("entity `{entity}` does not exist"))
        }
        synap_runtime::EngineError::UnknownSchema(name) => {
            LibraryError::not_found(format!("schema `{name}` is unknown"))
        }
        synap_runtime::EngineError::UnknownProjection(name) => LibraryError::coded(
            404,
            ErrorCode::UnknownProjection,
            format!("projection `{name}` is unknown"),
        )
        .with_details(serde_json::json!({ "projection": name.to_string() })),
        synap_runtime::EngineError::UnknownPlugin(name) => {
            LibraryError::not_found(format!("plugin `{name}` is unknown"))
        }
        synap_runtime::EngineError::UnknownView(name) => {
            LibraryError::not_found(format!("view `{name}` is unknown"))
        }
        synap_runtime::EngineError::Store(StoreError::DraftMissing(draft)) => {
            LibraryError::draft_missing(draft)
        }
        synap_runtime::EngineError::RuntimeDefinition(_)
        | synap_runtime::EngineError::Protected(_) => LibraryError::forbidden(message),
        synap_runtime::EngineError::Deleted(_) => {
            LibraryError::coded(409, ErrorCode::Internal, message)
        }
        synap_runtime::EngineError::MultipleHeads { .. }
        | synap_runtime::EngineError::MigrationRequired { .. }
        | synap_runtime::EngineError::PluginConflict(_) => {
            LibraryError::coded(409, ErrorCode::Internal, message)
        }
        synap_runtime::EngineError::Store(
            StoreError::ExpectedRootMismatch { .. } | StoreError::DraftStale,
        ) => LibraryError::coded(409, ErrorCode::MainMoved, message),
        synap_runtime::EngineError::AmbiguousSchema(_)
        | synap_runtime::EngineError::Plugin(_)
        | synap_runtime::EngineError::Draft(_)
        | synap_runtime::EngineError::InvalidInput(_)
        | synap_runtime::EngineError::Codec(_)
        | synap_runtime::EngineError::ImportRefused(_) => LibraryError::invalid(message),
        synap_runtime::EngineError::TooLarge(_) => {
            LibraryError::coded(413, ErrorCode::QueryTooLarge, message)
        }
        synap_runtime::EngineError::Writing(reason) => crate::writing::conflict(reason),
        synap_runtime::EngineError::AppliedReload { .. } => LibraryError::applied_reload(message),
        synap_runtime::EngineError::Store(_)
        | synap_runtime::EngineError::Pool(_)
        | synap_runtime::EngineError::Worker(_)
        | synap_runtime::EngineError::Io(_) => LibraryError::internal(message),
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
///
/// 这是一次性的离线访问：装定义、开库，但**不**补种预设、不跑旧页面迁移，因此不会因为
/// 打开而写 main。需要预设工作的是 [`open_session`]。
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
    engine.protect_pages(protected_preset_ids());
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

    /// Publish a draft the way a reviewer does: read the changeset root first,
    /// then apply exactly that root.
    fn apply_reviewed(library: &EngineLibrary, id: &str, rebase: bool) -> serde_json::Value {
        let review = library
            .draft(DraftCommand::Changeset {
                id: id.to_owned(),
                limit: DEFAULT_ROWS_LIMIT,
            })
            .expect("changeset before apply");
        let root = review["root"].as_str().expect("reviewed root").to_owned();
        library
            .draft(DraftCommand::ApplyIfCurrent {
                id: id.to_owned(),
                rebase,
                root,
            })
            .expect("apply")
    }

    /// 不经过 `open_session` 的预设补种，直接打开引擎，用来构造旧库和冲突场景。
    fn open_engine(dir: &Path) -> Engine {
        let opened = vault::open_or_create(dir, "legacy").unwrap();
        let sources = plugin_sources(dir).unwrap();
        let borrowed: Vec<&[u8]> = sources.iter().map(Vec::as_slice).collect();
        Engine::open(opened.into_volume(), &borrowed, 0).unwrap()
    }

    /// 旧版 workspace 插件写进盘的 page payload：`title` 分区 + `$self`，没有 tags 分区。
    fn legacy_page_args(title: &str, projection: &str, position: i64) -> serde_json::Value {
        serde_json::json!({
            "title": { "title": title },
            "$self": { "projection": projection, "position": position, "listed": true },
        })
    }

    fn commit_page_block(
        engine: &mut Engine,
        id: &str,
        payload: serde_json::Value,
        parents: Vec<synap_core::BlockHash>,
        hlc: synap_core::Hlc,
    ) {
        let schema = VersionedName::parse(PAGE_SCHEMA).unwrap();
        let revision = engine.registry().schema_revision(&schema).unwrap();
        let block = synap_core::Block {
            header: synap_core::BlockHeader {
                entity_id: id.parse().unwrap(),
                parents,
                schema_id: synap_core::SchemaId::parse("synap.workspace/page").unwrap(),
                schema_version: revision,
                hlc,
                author: None,
                is_tombstone: false,
            },
            payload: synap_runtime::from_json(&payload).unwrap().encode(),
        };
        engine
            .volume()
            .commit(
                synap_store::MAIN_ROOT,
                None,
                synap_store::CommitBatch::of_blocks(vec![block]),
            )
            .unwrap();
    }

    fn genesis_clock() -> synap_core::Hlc {
        synap_core::Hlc {
            physical_ms: 0,
            logical: 0,
            node_id: 0,
        }
    }

    /// 造一个升级前的库：三条旧版预设都是创世块，没有 tags 槽。
    fn legacy_vault(dir: &Path) {
        let mut engine = open_engine(dir);
        for (id, title, projection, position) in [
            (
                "00000000-0000-7000-8000-000000000101",
                "时间线",
                "sys/timeline",
                -30,
            ),
            (
                "00000000-0000-7000-8000-000000000102",
                "待处理",
                "synap.workspace/attention",
                -20,
            ),
            (
                "00000000-0000-7000-8000-000000000103",
                "全部情景",
                "synap.workspace/contexts",
                -10,
            ),
        ] {
            commit_page_block(
                &mut engine,
                id,
                legacy_page_args(title, projection, position),
                Vec::new(),
                genesis_clock(),
            );
        }
        drop(engine);
    }

    #[test]
    fn workspace_presets_seed_once_and_user_edits_survive_reopen() {
        use serde_json::json;
        const RECENT: &str = "00000000-0000-7000-8000-000000000101";
        const TODAY: &str = "00000000-0000-7000-8000-000000000104";
        const TODOS: &str = "00000000-0000-7000-8000-000000000105";
        let dir = temp_dir();
        let all = json!({
            "all": {"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":20}}
        });
        let root_after_edits;
        {
            let library = open_session(&dir.0, "presets").unwrap().library;
            let rows = library.read_group(&all).unwrap()["results"]["all"]["rows"]
                .as_array()
                .unwrap()
                .clone();
            assert_eq!(rows.len(), 4, "新库应只生成四条预设页");
            let titles: Vec<_> = rows
                .iter()
                .map(|row| row["value"]["title"].as_str().unwrap())
                .collect();
            assert_eq!(titles, vec!["最近", "今日", "待办", "待处理"]);
            assert_eq!(rows[0]["value"]["icon"], "recent");
            assert_eq!(rows[0]["value"]["listed"], true);
            assert_eq!(rows[1]["value"]["icon"], "today");
            assert_eq!(rows[1]["value"]["window"], "today");
            assert_eq!(rows[2]["value"]["icon"], "todos");
            assert_eq!(rows[3]["value"]["icon"], "attention");
            assert_eq!(rows[3]["value"]["listed"], false);
            for row in &rows {
                assert!(row["value"]["id"]["$ref"].is_string(), "{row:?}");
                assert!(row["value"].get("tags").is_none(), "{row:?}");
            }
            // 用户隐藏、改名；受保护的预设不能被删除，重开时都不能被预设补种或迁移复写。
            library
                .call_entity(
                    RECENT,
                    "synap.workspace/Page@2",
                    "set_listed",
                    json!({"listed": false}),
                )
                .unwrap();
            library
                .call_entity(
                    TODOS,
                    "std/Titled@1",
                    "set_title",
                    json!({"title":"我的待办"}),
                )
                .unwrap();
            let error = library
                .delete_in(TODAY, None)
                .expect_err("预设页受保护，不能删除");
            assert!(error.message.contains("protected"), "{error:?}");
            root_after_edits = library.root().unwrap();
        }
        for round in 0..2 {
            let library = open_session(&dir.0, "presets").unwrap().library;
            assert_eq!(
                library.root().unwrap(),
                root_after_edits,
                "第 {round} 次重开是常规启动，不应写 main"
            );
            let recent = library.get_entity(RECENT).unwrap();
            assert_eq!(recent["fields"]["listed"], false);
            assert_eq!(recent["fields"]["title"], "最近");
            assert!(recent["traits"].get("std/Tagged@1").is_none());
            assert_eq!(
                library.get_entity(TODOS).unwrap()["fields"]["title"],
                "我的待办"
            );
            assert_eq!(library.get_entity(TODAY).unwrap()["deleted"], false);
            let visible = library.read_group(&all).unwrap()["results"]["all"]["rows"]
                .as_array()
                .unwrap()
                .clone();
            assert_eq!(visible.len(), 4);
            let titles: Vec<_> = visible
                .iter()
                .map(|row| row["value"]["title"].as_str().unwrap())
                .collect();
            assert_eq!(titles, vec!["最近", "今日", "我的待办", "待处理"]);
            drop(library);
        }
    }

    #[test]
    fn legacy_workspace_presets_migrate_once_and_leave_user_pages_alone() {
        use serde_json::json;
        const RECENT: &str = "00000000-0000-7000-8000-000000000101";
        const ATTENTION: &str = "00000000-0000-7000-8000-000000000102";
        const CONTEXTS: &str = "00000000-0000-7000-8000-000000000103";
        let dir = temp_dir();
        legacy_vault(&dir.0);
        let all = json!({
            "all": {"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":20}}
        });
        let root_after_migration;
        let user_page;
        {
            let library = open_session(&dir.0, "legacy").unwrap().library;
            user_page = library
                .create_entity(
                    "synap.workspace/page@2",
                    json!({"title":"时间线","projection":"sys/timeline","position":5}),
                )
                .unwrap();
            let recent = library.get_entity(RECENT).unwrap();
            assert_eq!(recent["fields"]["title"], "最近");
            assert_eq!(recent["fields"]["icon"], "recent");
            assert_eq!(recent["fields"]["position"], -40);
            assert_eq!(recent["fields"]["listed"], true);
            let attention = library.get_entity(ATTENTION).unwrap();
            assert_eq!(attention["fields"]["title"], "待处理");
            assert_eq!(attention["fields"]["icon"], "attention");
            assert_eq!(attention["fields"]["position"], -10);
            assert_eq!(attention["fields"]["listed"], false);
            assert_eq!(library.get_entity(CONTEXTS).unwrap()["deleted"], true);
            for id in [RECENT, ATTENTION, user_page.as_str()] {
                let entity = library.get_entity(id).unwrap();
                assert!(entity["traits"].get("std/Tagged@1").is_none(), "{entity}");
                assert!(entity["fields"].get("tags").is_none(), "{entity}");
            }
            let rows = library.read_group(&all).unwrap()["results"]["all"]["rows"]
                .as_array()
                .unwrap()
                .clone();
            let titles: Vec<_> = rows
                .iter()
                .map(|row| row["value"]["title"].as_str().unwrap())
                .collect();
            assert_eq!(
                titles,
                vec!["最近", "今日", "待办", "待处理", "时间线"],
                "三条旧预设升级成四条加上用户页，下线页不再出现"
            );
            assert_eq!(rows[1]["value"]["icon"], "today");
            assert_eq!(rows[2]["value"]["icon"], "todos");
            for row in &rows {
                assert!(row["value"].get("tags").is_none(), "{row:?}");
            }
            // 迁移后的用户改名也不能被再次迁移覆盖。
            library
                .call_entity(
                    RECENT,
                    "std/Titled@1",
                    "set_title",
                    json!({"title":"我的最近"}),
                )
                .unwrap();
            root_after_migration = library.root().unwrap();
        }
        for round in 0..2 {
            let library = open_session(&dir.0, "legacy").unwrap().library;
            assert_eq!(
                library.root().unwrap(),
                root_after_migration,
                "第 {round} 次重开不应再迁移"
            );
            let user = library.get_entity(&user_page).unwrap();
            assert_eq!(user["deleted"], false, "同名用户页不能被当成旧预设");
            assert_eq!(user["fields"]["title"], "时间线");
            assert_eq!(
                library.get_entity(RECENT).unwrap()["fields"]["title"],
                "我的最近"
            );
            assert_eq!(
                library.get_entity(ATTENTION).unwrap()["fields"]["listed"],
                false
            );
            drop(library);
        }
    }

    #[test]
    fn interrupted_legacy_migration_resumes_without_duplicate_writes() {
        use serde_json::json;
        let dir = temp_dir();
        legacy_vault(&dir.0);
        // 模拟旧版迁移写完 tags 就被中断：102 还没收起，103 也还没下线。
        {
            let mut engine = open_engine(&dir.0);
            let parents: Vec<_> = {
                let view = engine.volume().view(MAIN_ROOT).unwrap();
                [
                    "00000000-0000-7000-8000-000000000101",
                    "00000000-0000-7000-8000-000000000102",
                ]
                .into_iter()
                .map(|id| {
                    let entity: EntityId = id.parse().unwrap();
                    view.heads(&entity).unwrap()[0]
                })
                .collect()
            };
            for (index, (id, title, projection, position)) in [
                (
                    "00000000-0000-7000-8000-000000000101",
                    "时间线",
                    "sys/timeline",
                    -30,
                ),
                (
                    "00000000-0000-7000-8000-000000000102",
                    "待处理",
                    "synap.workspace/attention",
                    -20,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                commit_page_block(
                    &mut engine,
                    id,
                    json!({
                        "title": {"title": title},
                        "$self": {"projection": projection, "position": position, "listed": true},
                        "tags": {"tags": ["日常"]},
                    }),
                    vec![parents[index]],
                    synap_core::Hlc {
                        physical_ms: 1,
                        logical: 0,
                        node_id: 7,
                    },
                );
            }
            drop(engine);
        }
        let root_after;
        {
            let library = open_session(&dir.0, "interrupted").unwrap().library;
            let attention = library
                .get_entity("00000000-0000-7000-8000-000000000102")
                .unwrap();
            assert_eq!(
                attention["fields"]["listed"], false,
                "中断在收尾那一步时，重开要补齐"
            );
            assert_eq!(attention["fields"]["title"], "待处理");
            assert!(attention["traits"].get("std/Tagged@1").is_none());
            assert_eq!(
                library
                    .get_entity("00000000-0000-7000-8000-000000000101")
                    .unwrap()["fields"]["title"],
                "最近"
            );
            assert_eq!(
                library
                    .get_entity("00000000-0000-7000-8000-000000000103")
                    .unwrap()["deleted"],
                true
            );
            root_after = library.root().unwrap();
        }
        let library = open_session(&dir.0, "interrupted").unwrap().library;
        assert_eq!(library.root().unwrap(), root_after, "补齐后重开不应再写");
    }

    #[test]
    fn conflicted_preset_does_not_block_the_library() {
        use serde_json::json;
        const TIMELINE: &str = "00000000-0000-7000-8000-000000000101";
        let dir = temp_dir();
        legacy_vault(&dir.0);
        {
            let mut engine = open_engine(&dir.0);
            let timeline: EntityId = TIMELINE.parse().unwrap();
            let genesis = engine
                .volume()
                .view(synap_store::MAIN_ROOT)
                .unwrap()
                .heads(&timeline)
                .unwrap()[0];
            for (logical, title) in [(0u16, "时间线"), (1u16, "时间线冲突")] {
                commit_page_block(
                    &mut engine,
                    TIMELINE,
                    legacy_page_args(title, "sys/timeline", -30),
                    vec![genesis],
                    synap_core::Hlc {
                        physical_ms: 1,
                        logical,
                        node_id: 7,
                    },
                );
            }
            drop(engine);
        }
        let library = open_session(&dir.0, "conflicted").unwrap().library;
        let context = library
            .create_entity("std/context@1", json!({"title":"普通实体"}))
            .unwrap();
        assert_eq!(
            library.get_entity(&context).unwrap()["fields"]["title"],
            "普通实体"
        );
        let error = library
            .call_entity(
                TIMELINE,
                "synap.workspace/Page@2",
                "set_listed",
                json!({"listed": false}),
            )
            .unwrap_err();
        assert!(error.message.contains("heads"), "{error:?}");
    }

    #[test]
    fn missing_workspace_plugin_reports_issue_but_keeps_other_entities() {
        use serde_json::json;
        let dir = temp_dir();
        let opened = vault::open_or_create(&dir.0, "bare").unwrap();
        let sources = [STDLIB.as_bytes()];
        let mut engine = Engine::open(opened.into_volume(), &sources, 0).unwrap();
        let issues = seed_workspace_pages(&mut engine).unwrap();
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].subject.contains("preset"));
        assert!(issues[0].message.contains("synap.workspace/page@2"));
        let schema = VersionedName::parse("std/context@1").unwrap();
        let args = synap_runtime::from_json(&json!({"title":"仍可用"})).unwrap();
        let context = engine.create(&schema, &args).unwrap();
        assert!(engine.get_entity(context).is_ok());
    }

    #[test]
    fn unreadable_preset_is_reported_without_blocking_the_library() {
        use serde_json::json;
        const TIMELINE: &str = "00000000-0000-7000-8000-000000000101";
        let dir = temp_dir();
        {
            let engine = open_engine(&dir.0);
            let schema = VersionedName::parse(PAGE_SCHEMA).unwrap();
            let revision = engine.registry().schema_revision(&schema).unwrap();
            let block = synap_core::Block {
                header: synap_core::BlockHeader {
                    entity_id: TIMELINE.parse().unwrap(),
                    parents: Vec::new(),
                    schema_id: synap_core::SchemaId::parse("synap.workspace/page").unwrap(),
                    schema_version: revision,
                    hlc: genesis_clock(),
                    author: None,
                    is_tombstone: false,
                },
                payload: b"not-a-page".to_vec(),
            };
            engine
                .volume()
                .commit(
                    synap_store::MAIN_ROOT,
                    None,
                    synap_store::CommitBatch::of_blocks(vec![block]),
                )
                .unwrap();
            drop(engine);
        }
        let library = open_session(&dir.0, "corrupt").unwrap().library;
        let desc = library.metadata(MetadataQuery::Describe, None).unwrap();
        let issues = desc["issues"].as_array().unwrap();
        assert!(
            issues
                .iter()
                .any(|issue| issue["subject"] == json!(format!("preset {TIMELINE}"))),
            "启动时的预设问题要出现在 describe 的 issues 里: {issues:?}"
        );
        let context = library
            .create_entity("std/context@1", json!({"title":"仍可用"}))
            .unwrap();
        assert_eq!(
            library.get_entity(&context).unwrap()["fields"]["title"],
            "仍可用"
        );
    }

    #[test]
    fn pages_are_registered_in_the_draft_and_survive_reopen() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "pages").unwrap().library;
        let query = json!({"pages": {"projection":"synap.workspace/pages"}});
        let snapshot = library.read_group(&query).unwrap();
        let defaults = snapshot["results"]["pages"]["rows"].as_array().unwrap();
        assert_eq!(defaults.len(), 3);
        let timeline = defaults[0]["value"]["id"]["$ref"].as_str().unwrap();
        assert_eq!(defaults[0]["value"]["title"], "最近");
        library
            .call_entity(
                timeline,
                "synap.workspace/Page@2",
                "set_listed",
                json!({"listed":false}),
            )
            .unwrap();

        let draft = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let page = library
            .create_in(
                "synap.workspace/page@2",
                json!({"title":"记录","projection":"sys/timeline","position":10}),
                Some(&draft),
            )
            .unwrap();
        let staged = library.read_group_in(&query, Some(&draft)).unwrap();
        let rows = staged["results"]["pages"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows[2]["key"].is_string());
        assert_eq!(rows[2]["value"]["id"]["$ref"], page);
        assert_eq!(
            library.read_group(&query).unwrap()["results"]["pages"]["rows"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        apply_reviewed(&library, &draft, false);
        drop(library);
        let library = open_session(&dir.0, "pages").unwrap().library;
        assert_eq!(
            library.read_group(&query).unwrap()["results"]["pages"]["rows"]
                .as_array()
                .unwrap(),
            rows
        );
    }

    #[test]
    fn workspace_attention_contains_only_unfinished_items_with_reasons() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "attention").unwrap().library;
        let source = r#"
            plugin "inbox_test" { api = 1 }
            schema "inbox_test/task" {
              compose = { title = "std/Title@1", check = "std/Check@1", attention = "std/Attention@1" },
              args = { title = "text", reason = "text", done = "bool" },
              construct = function(a)
                return { title = a.title, reason = a.reason, done = a.done,
                         since = { physical_ms = 120, logical = 0, node_id = 1 } }
              end,
            }
        "#;
        library.plugin(source, true, None).unwrap();
        for (title, reason, done) in [
            ("检查车票", "待确认", false),
            ("已处理", "待确认", true),
            ("无提醒", "", false),
        ] {
            library
                .create_entity(
                    "inbox_test/task@1",
                    json!({ "title": title, "reason": reason, "done": done }),
                )
                .unwrap();
        }
        let result = library.read_group(&json!({
            "attention": {"projection":"synap.workspace/attention", "window":{"kind":"page","limit":5}}
        })).unwrap();
        let rows = result["results"]["attention"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["value"]["title"], "检查车票");
        assert_eq!(rows[0]["value"]["reason"], "待确认");
    }

    #[test]
    fn workspace_directory_and_capture_share_context_membership() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "mobile").unwrap().library;
        let context = library
            .create_entity("std/context@1", json!({"title":"旅行"}))
            .unwrap();
        let result = library.read_group(&json!({
            "contexts":{"projection":"synap.workspace/contexts","window":{"kind":"page","limit":5}},
            "attention":{"projection":"synap.workspace/attention","window":{"kind":"page","limit":5}}
        })).unwrap();
        assert_eq!(
            result["results"]["contexts"]["rows"][0]["value"],
            json!({
                "id": {"$ref": context},
                "title": "旅行",
                "body": "",
                "member_count": 0
            })
        );
        library
            .call_entity(
                &context,
                "std/Tagged@1",
                "set_tags",
                json!({"tags": ["出行"]}),
            )
            .unwrap();
        let tagged = library
            .read_group(&json!({
                "contexts":{"projection":"synap.workspace/contexts","window":{"kind":"page","limit":5}}
            }))
            .unwrap();
        assert_eq!(
            tagged["results"]["contexts"]["rows"][0]["value"]["tags"],
            json!(["出行"])
        );
        assert_eq!(result["results"]["attention"]["rows"], json!([]));
        let draft = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let note = library
            .create_in(
                "synap.workspace/note@1",
                json!({"title":"车票","text":"机场线"}),
                Some(&draft),
            )
            .unwrap();
        library
            .call_in(
                &context,
                "std/Context@1",
                "add_member",
                json!({"member":{"$ref":note}}),
                Some(&draft),
            )
            .unwrap();
        assert!(library.get_entity(&note).is_err());
        assert_eq!(apply_reviewed(&library, &draft, false)["applied"], true);
        assert_eq!(
            library.get_entity(&context).unwrap()["traits"]["std/Context@1"]["members"][0]["$ref"],
            note
        );
    }

    #[test]
    fn daily_pages_todos_and_listed_toggle_live_in_db() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "desktop").unwrap().library;

        let initial = library
            .read_group(&json!({
                "pages": {"projection": "synap.workspace/pages", "window": {"kind": "page", "limit": 20}},
                "all_pages": {"projection": "synap.workspace/all_pages", "window": {"kind": "page", "limit": 20}}
            }))
            .unwrap();
        let listed = initial["results"]["pages"]["rows"].as_array().unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0]["value"]["title"], "最近");
        assert_eq!(listed[0]["value"]["projection"], "sys/timeline");
        assert_eq!(listed[0]["value"]["icon"], "recent");
        assert_eq!(listed[0]["value"]["position"], -40);
        assert_eq!(listed[0]["value"]["listed"], true);
        assert_eq!(listed[1]["value"]["title"], "今日");
        assert_eq!(listed[1]["value"]["projection"], "sys/timeline");
        assert_eq!(listed[1]["value"]["window"], "today");
        assert_eq!(listed[1]["value"]["icon"], "today");
        assert_eq!(listed[1]["value"]["position"], -30);
        assert_eq!(listed[2]["value"]["title"], "待办");
        assert_eq!(listed[2]["value"]["projection"], "synap.workspace/todos");
        assert_eq!(listed[2]["value"]["icon"], "todos");
        assert_eq!(listed[2]["value"]["position"], -20);
        for row in listed {
            assert!(row["value"].get("tags").is_none(), "{row:?}");
            assert!(row["value"]["id"]["$ref"].is_string(), "{row:?}");
            assert!(row["value"].get("entity").is_none(), "{row:?}");
            assert!(row["value"].get("prefix").is_none(), "{row:?}");
        }

        let all = initial["results"]["all_pages"]["rows"].as_array().unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all[3]["value"]["title"], "待处理");
        assert_eq!(all[3]["value"]["icon"], "attention");
        for index in 0..3 {
            assert_eq!(
                listed[index]["value"], all[index]["value"],
                "pages 与 all_pages 行形状一致"
            );
        }
        assert_eq!(all[3]["value"]["position"], -10);
        assert_eq!(all[3]["value"]["listed"], false);
        let attention_id = all[3]["value"]["id"]["$ref"].as_str().unwrap().to_owned();

        library
            .call_entity(
                &attention_id,
                "synap.workspace/Page@2",
                "set_listed",
                json!({"listed": true}),
            )
            .unwrap();
        let after_enable = library
            .read_group(&json!({
                "pages": {"projection": "synap.workspace/pages", "window": {"kind": "page", "limit": 20}}
            }))
            .unwrap();
        assert_eq!(
            after_enable["results"]["pages"]["rows"]
                .as_array()
                .unwrap()
                .len(),
            4
        );

        let source = r#"
            plugin "todo_test" { api = 1 }
            schema "todo_test/item" {
              compose = { title = "std/Title@1", check = "std/Check@1", tags = "std/Tags@1?" },
              args = { title = "text", done = "bool", tags = "[string]?" },
              construct = function(a)
                return { title = a.title, done = a.done, tags = a.tags or {} }
              end,
            }
        "#;
        library.plugin(source, true, None).unwrap();
        library
            .create_entity(
                "todo_test/item@1",
                json!({"title": "买牛奶", "done": false, "tags": ["生活"]}),
            )
            .unwrap();
        library
            .create_entity(
                "todo_test/item@1",
                json!({"title": "已完成事项", "done": true}),
            )
            .unwrap();
        let todos = library
            .read_group(&json!({
                "todos": {"projection": "synap.workspace/todos", "window": {"kind": "page", "limit": 10}}
            }))
            .unwrap();
        let rows = todos["results"]["todos"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["value"]["title"], "买牛奶");
        assert_eq!(rows[0]["value"]["tags"], json!(["生活"]));
    }

    #[test]
    fn old_vault_upgrades_workspace_and_migrates_daily_pages() {
        use serde_json::json;
        let dir = temp_dir();
        let old_std = include_str!("../../synap-runtime/stdlib/std.lua")
            .replace("    tags = \"std/Tags@1?\",\n", "")
            .replace(" 可选分组标签", "")
            .replace(" 可选标签", "");
        let old_std = old_std
            .split("-- 允许对未携带初始标签的旧情景随时打标签")
            .next()
            .unwrap();
        let old_workspace = r#"
plugin "synap.workspace" { api = 1 }
schema "synap.workspace/note" {
  compose = { title = "std/Title@1", body = "std/Text@1" },
  args = { title = "text", text = "text" },
  construct = function(a) return { title = a.title, body = a.text } end,
}
projection "synap.workspace/contexts" {
  from = "std/Context@1",
  map = function(t)
    local title = t.Titled and t.Titled.title or ""
    return { title }, { id = t.id, title = title }
  end,
  index = true,
}
projection "synap.workspace/attention" {
  from = "std/Attention@1",
  filter = function(t) return t.Attention.reason ~= "" and not (t.Checkable and t.Checkable.done) end,
  map = function(t)
    return { t.Attention.since.physical_ms }, { id = t.id, title = t.Titled and t.Titled.title or "", reason = t.Attention.reason }
  end,
  index = true,
}
trait "synap.workspace/Page@1" {
  read = { projection = "text", position = "i64", view_id = "text?", listed = "bool" },
  write = {
    configure = { args = { projection = "text", position = "i64", view_id = "text?" } },
    set_listed = { args = { listed = "bool" } },
  },
}
schema "synap.workspace/page" {
  compose = { title = "std/Title@1" },
  fields = { projection = "text", position = "i64", view_id = "text?", listed = "bool" },
  args = { title = "text", projection = "text", position = "i64?", view_id = "text?" },
  construct = function(a)
    if a.title == "" or a.projection == "" then error("page requires title and projection") end
    return { title = a.title, projection = a.projection, position = a.position or 0,
             view_id = a.view_id, listed = true }
  end,
}
impl "synap.workspace/Page@1" {
  schema = "synap.workspace/page@1",
  extract = function(r)
    return { projection = r.projection, position = r.position, view_id = r.view_id, listed = r.listed }
  end,
  configure = function(r, a)
    if a.projection == "" then error("page requires projection") end
    r.projection, r.position, r.view_id = a.projection, a.position, a.view_id
    return r
  end,
  set_listed = function(r, a) r.listed = a.listed return r end,
}
projection "synap.workspace/pages" {
  from = "synap.workspace/Page@1",
  filter = function(t) return t.Page.listed end,
  map = function(t)
    return { t.Page.position, t.id }, { id = t.id, title = t.Titled.title,
      projection = t.Page.projection, view_id = t.Page.view_id }
  end,
  index = true,
}
"#;
        {
            let opened = vault::open_or_create(&dir.0, "old").unwrap();
            let mut engine = Engine::open(
                opened.into_volume(),
                &[old_std.as_bytes(), old_workspace.as_bytes()],
                0,
            )
            .unwrap();
            let page_schema = VersionedName::parse("synap.workspace/page@1").unwrap();
            for (id, title, proj, pos) in [
                (
                    "00000000-0000-7000-8000-000000000101",
                    "时间线",
                    "sys/timeline",
                    -30,
                ),
                (
                    "00000000-0000-7000-8000-000000000102",
                    "待处理",
                    "synap.workspace/attention",
                    -20,
                ),
                (
                    "00000000-0000-7000-8000-000000000103",
                    "全部情景",
                    "synap.workspace/contexts",
                    -10,
                ),
            ] {
                let args = synap_runtime::from_json(&json!({
                    "title": title, "projection": proj, "position": pos
                }))
                .unwrap();
                engine
                    .ensure_preset(id.parse().unwrap(), &page_schema, &args)
                    .unwrap();
            }
            assert!(engine.issues().is_empty(), "{:?}", engine.issues());

            // 模拟 e00e1b0 之前写入盘的旧版单 Trait 投影定义块（无 traits 长度前缀），
            // 确保升级时既不会阻塞其它插件安装，也不会丢掉投影。
            let mut legacy_proj = Vec::new();
            let push_str = |buf: &mut Vec<u8>, s: &str| {
                buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
                buf.extend_from_slice(s.as_bytes());
            };
            push_str(&mut legacy_proj, "synap-def-v1");
            push_str(&mut legacy_proj, "synap.workspace");
            push_str(&mut legacy_proj, "projection");
            push_str(&mut legacy_proj, "synap.workspace/pages");
            push_str(&mut legacy_proj, "synap.workspace/Page");
            legacy_proj.extend_from_slice(&1u16.to_le_bytes());
            legacy_proj.extend_from_slice(&1u32.to_le_bytes());
            push_str(&mut legacy_proj, "map");
            push_str(
                &mut legacy_proj,
                "function(t) return { t.Page.position, t.id }, { id = t.id, title = t.Titled.title, projection = t.Page.projection, view_id = t.Page.view_id } end",
            );
            let legacy_id: synap_core::EntityId =
                "00000000-0000-7000-8000-000000000999".parse().unwrap();
            let block = synap_core::Block {
                header: synap_core::BlockHeader {
                    entity_id: legacy_id,
                    parents: Vec::new(),
                    schema_id: synap_core::SchemaId::parse("sys/definition").unwrap(),
                    schema_version: synap_core::BlockHash::ZERO,
                    hlc: synap_core::Hlc {
                        physical_ms: 0,
                        logical: 0,
                        node_id: 0,
                    },
                    author: None,
                    is_tombstone: false,
                },
                payload: legacy_proj,
            };
            let hash = block.hash().unwrap();
            let mut batch = synap_store::CommitBatch::default();
            batch
                .defs
                .push((b"projection synap.workspace/pages".to_vec(), Some(hash)));
            batch.blocks.push(block);
            engine
                .volume()
                .commit(synap_store::MAIN_ROOT, None, batch)
                .unwrap();
        }

        let library = open_session(&dir.0, "old").unwrap().library;
        let desc = library.metadata(MetadataQuery::Describe, None).unwrap();
        let issues = desc["issues"].as_array().unwrap();
        assert!(issues.is_empty(), "upgrade issues: {issues:?}");
        let pages = library
            .read_group(&json!({
                "pages": {"projection": "synap.workspace/pages", "window": {"kind": "page", "limit": 20}},
                "all": {"projection": "synap.workspace/all_pages", "window": {"kind": "page", "limit": 20}}
            }))
            .unwrap();
        let listed = pages["results"]["pages"]["rows"].as_array().unwrap();
        let titles: Vec<_> = listed
            .iter()
            .map(|r| r["value"]["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, vec!["最近", "今日", "待办"]);
        assert_eq!(listed[0]["value"]["icon"], "recent");
        assert_eq!(listed[1]["value"]["icon"], "today");
        assert_eq!(listed[2]["value"]["icon"], "todos");
        for row in listed {
            assert!(row["value"].get("tags").is_none(), "{row:?}");
        }
        let all = pages["results"]["all"]["rows"].as_array().unwrap();
        assert_eq!(all.len(), 4);
        let attention = all
            .iter()
            .find(|r| r["value"]["title"] == "待处理")
            .unwrap();
        assert_eq!(attention["value"]["listed"], false);
        assert_eq!(attention["value"]["icon"], "attention");
        assert!(attention["value"].get("tags").is_none());
    }

    #[test]
    fn page_protocol_roundtrips_prefix_and_rejects_invalid_sources() {
        use serde_json::{json, Value};
        let dir = temp_dir();
        let library = open_session(&dir.0, "page-protocol").unwrap().library;
        let context = library
            .create_entity("std/context@1", json!({"title":"咖啡"}))
            .unwrap();
        let ref_page = library
            .create_entity(
                "synap.workspace/page@2",
                json!({
                    "title":"成员集合",
                    "projection":"synap.workspace/members",
                    "prefix":[true, 3, "x", {"$ref": context}],
                    "position":12,
                    "icon":"filter",
                    "view_id":"row",
                }),
            )
            .unwrap();
        let empty_prefix = library
            .create_entity(
                "synap.workspace/page@2",
                json!({
                    "title":"空前缀",
                    "projection":"sys/timeline",
                    "prefix":[],
                }),
            )
            .unwrap();
        let entity_page = library
            .create_entity(
                "synap.workspace/page@2",
                json!({
                    "title":"旅行",
                    "entity":{"$ref": context},
                    "icon":"context",
                    "position":20,
                }),
            )
            .unwrap();
        let rows = library
            .read_group(&json!({
                "all":{"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":50}}
            }))
            .unwrap()["results"]["all"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        let row_of = |id: &str| {
            rows.iter()
                .find(|row| row["value"]["id"]["$ref"] == json!(id))
                .cloned()
                .unwrap()
        };
        let row = row_of(&ref_page);
        assert_eq!(row["value"]["id"], json!({"$ref": ref_page}));
        assert_eq!(row["value"]["title"], "成员集合");
        assert_eq!(row["value"]["projection"], "synap.workspace/members");
        assert_eq!(
            row["value"]["prefix"],
            json!([true, 3, "x", {"$ref": context}])
        );
        assert_eq!(row["value"]["position"], 12);
        assert_eq!(row["value"]["listed"], true);
        assert_eq!(row["value"]["icon"], "filter");
        assert_eq!(row["value"]["view_id"], "row");
        assert!(row["value"].get("window").is_none(), "{row}");
        assert!(row["value"].get("entity").is_none(), "{row}");
        assert!(row["value"].get("tags").is_none(), "{row}");
        assert!(row_of(&empty_prefix)["value"].get("prefix").is_none());
        let entity = row_of(&entity_page);
        assert_eq!(entity["value"]["entity"], json!({"$ref": context}));
        assert!(entity["value"].get("projection").is_none(), "{entity}");
        assert!(entity["value"].get("prefix").is_none(), "{entity}");
        assert_eq!(entity["value"]["icon"], "context");

        library
            .call_entity(
                &ref_page,
                "synap.workspace/Page@2",
                "set_position",
                json!({"position": 7}),
            )
            .unwrap();
        library
            .call_entity(
                &ref_page,
                "synap.workspace/Page@2",
                "set_listed",
                json!({"listed": false}),
            )
            .unwrap();
        let stored = library.get_entity(&ref_page).unwrap();
        assert_eq!(stored["fields"]["position"], 7);
        assert_eq!(stored["fields"]["listed"], false);
        assert_eq!(stored["traits"]["synap.workspace/Page@2"]["position"], 7);
        let listed = library
            .read_group(&json!({
                "pages":{"projection":"synap.workspace/pages","window":{"kind":"page","limit":50}}
            }))
            .unwrap()["results"]["pages"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert!(listed
            .iter()
            .all(|row| row["value"]["id"]["$ref"] != json!(ref_page)));

        let invalid = |args: Value| {
            library
                .create_entity("synap.workspace/page@2", args)
                .unwrap_err()
        };
        for args in [
            json!({"title":"无来源"}),
            json!({"title":"双来源","projection":"sys/timeline","entity":{"$ref": context}}),
            json!({"title":"空投影","projection":""}),
            json!({"title":"","projection":"sys/timeline"}),
            json!({"title":"带实体前缀","entity":{"$ref": context},"prefix":["x"]}),
            json!({"title":"带实体窗口","entity":{"$ref": context},"window":"today"}),
            json!({"title":"前缀窗口","projection":"sys/timeline","window":"today","prefix":["x"]}),
            json!({"title":"空前缀窗口","projection":"sys/timeline","window":"today","prefix":[]}),
            json!({"title":"错误窗口","projection":"sys/timeline","window":"week"}),
            json!({"title":"错误窗口投影","projection":"synap.workspace/todos","window":"today"}),
            json!({"title":"空前缀分量","projection":"sys/timeline","prefix":["x", null]}),
            json!({"title":"浮点前缀","projection":"sys/timeline","prefix":[1.5]}),
            json!({"title":"映射前缀","projection":"sys/timeline","prefix":[{"x":1}]}),
        ] {
            let error = invalid(args);
            assert!(
                error.message.contains("page")
                    || error.message.contains("prefix")
                    || error.message.contains("window")
                    || error.message.contains("projection"),
                "{error:?}"
            );
        }
        let today_page = library
            .create_entity(
                "synap.workspace/page@2",
                json!({"title":"另一今日","projection":"sys/timeline","window":"today"}),
            )
            .unwrap();
        assert!(library.get_entity(&today_page).is_ok());
    }

    #[test]
    fn page_upgrade_preserves_fields_and_drops_tags() {
        use serde_json::json;
        let dir = temp_dir();
        let old_workspace = r#"
plugin "synap.workspace" { api = 1 }
trait "synap.workspace/Page@1" {
  read = { projection = "text", position = "i64", view_id = "text?", window = "text?", listed = "bool" },
  write = { set_listed = { args = { listed = "bool" } } },
}
schema "synap.workspace/page" {
  compose = { title = "std/Title@1", tags = "std/Tags@1?" },
  fields = { projection = "text", position = "i64", view_id = "text?", window = "text?", listed = "bool" },
  args = { title = "text", projection = "text", position = "i64?", view_id = "text?", window = "text?", tags = "[string]?", listed = "bool?" },
  construct = function(a)
    if a.title == "" or a.projection == "" then error("page requires title and projection") end
    return { title = a.title, tags = a.tags or {}, projection = a.projection,
             position = a.position or 0, view_id = a.view_id, window = a.window,
             listed = a.listed ~= false }
  end,
}
impl "synap.workspace/Page@1" {
  schema = "synap.workspace/page@1",
  extract = function(r)
    return { projection = r.projection, position = r.position, view_id = r.view_id,
             window = r.window, listed = r.listed }
  end,
  set_listed = function(r, a) r.listed = a.listed return r end,
}
"#;
        let old_id;
        let legacy_id;
        {
            let opened = vault::open_or_create(&dir.0, "old-page").unwrap();
            let mut engine = Engine::open(
                opened.into_volume(),
                &[STDLIB.as_bytes(), old_workspace.as_bytes()],
                0,
            )
            .unwrap();
            let schema = VersionedName::parse("synap.workspace/page@1").unwrap();
            let args = synap_runtime::from_json(&json!({
                "title":"旧页", "projection":"sys/timeline", "position":3,
                "view_id":"row", "window":"today", "listed":false, "tags":["日常"],
            }))
            .unwrap();
            old_id = engine.create(&schema, &args).unwrap();
            let args = synap_runtime::from_json(&json!({
                "title":"旧无窗", "projection":"synap.workspace/todos",
                "position":4, "tags":[],
            }))
            .unwrap();
            legacy_id = engine.create(&schema, &args).unwrap();
            drop(engine);
        }
        let library = open_session(&dir.0, "new-page").unwrap().library;
        let old = library.get_entity(&old_id.to_string()).unwrap();
        assert_eq!(old["deleted"], false);
        assert_eq!(old["fields"]["title"], "旧页");
        assert_eq!(old["fields"]["projection"], "sys/timeline");
        assert_eq!(old["fields"]["position"], 3);
        assert_eq!(old["fields"]["view_id"], "row");
        assert_eq!(old["fields"]["window"], "today");
        assert_eq!(old["fields"]["listed"], false);
        assert!(old["fields"].get("icon").is_none(), "{old}");
        assert!(old["fields"].get("entity").is_none(), "{old}");
        assert!(old["fields"].get("prefix").is_none(), "{old}");
        assert!(old["fields"].get("tags").is_none(), "{old}");
        assert!(old["traits"].get("std/Tagged@1").is_none(), "{old}");
        assert_eq!(old["traits"]["synap.workspace/Page@2"]["title"], "旧页");
        let legacy = library.get_entity(&legacy_id.to_string()).unwrap();
        assert_eq!(legacy["fields"]["title"], "旧无窗");
        assert_eq!(legacy["fields"]["projection"], "synap.workspace/todos");
        assert_eq!(legacy["fields"]["position"], 4);
        assert_eq!(legacy["fields"]["listed"], true);
        assert!(legacy["fields"].get("window").is_none(), "{legacy}");
        assert!(legacy["fields"].get("tags").is_none(), "{legacy}");
        let rows = library
            .read_group(&json!({
                "all":{"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":50}}
            }))
            .unwrap()["results"]["all"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        for id in [old_id, legacy_id] {
            let row = rows
                .iter()
                .find(|row| row["value"]["id"]["$ref"] == json!(id.to_string()))
                .unwrap();
            assert!(row["value"].get("tags").is_none(), "{row}");
        }
        let old_row = rows
            .iter()
            .find(|row| row["value"]["id"]["$ref"] == json!(old_id.to_string()))
            .unwrap();
        assert_eq!(old_row["value"]["window"], "today");
        assert_eq!(old_row["value"]["view_id"], "row");
        assert_eq!(old_row["value"]["listed"], false);
    }

    #[test]
    fn current_workspace_factory_presets_upgrade_once_and_drop_tags() {
        use serde_json::json;
        let dir = temp_dir();
        let mut engine = open_engine(&dir.0);
        for (id, title, projection, position, window, listed) in [
            (
                "00000000-0000-7000-8000-000000000101",
                "时间线",
                "sys/timeline",
                -40,
                None,
                true,
            ),
            (
                "00000000-0000-7000-8000-000000000104",
                "今日",
                "sys/timeline",
                -30,
                Some("today"),
                true,
            ),
            (
                "00000000-0000-7000-8000-000000000105",
                "待办",
                "synap.workspace/todos",
                -20,
                None,
                true,
            ),
            (
                "00000000-0000-7000-8000-000000000102",
                "待处理",
                "synap.workspace/attention",
                -10,
                None,
                false,
            ),
        ] {
            commit_page_block(
                &mut engine,
                id,
                json!({
                    "title": {"title": title},
                    "$self": {
                        "projection": projection,
                        "position": position,
                        "window": window,
                        "listed": listed,
                    },
                    "tags": {"tags": ["日常"]},
                }),
                Vec::new(),
                genesis_clock(),
            );
        }
        drop(engine);
        let root;
        {
            let library = open_session(&dir.0, "current-factory").unwrap().library;
            let rows = library
                .read_group(&json!({
                    "all":{"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":20}}
                }))
                .unwrap()["results"]["all"]["rows"]
                .as_array()
                .unwrap()
                .clone();
            let titles: Vec<_> = rows
                .iter()
                .map(|row| row["value"]["title"].as_str().unwrap())
                .collect();
            assert_eq!(titles, vec!["最近", "今日", "待办", "待处理"]);
            assert_eq!(rows[0]["value"]["icon"], "recent");
            assert_eq!(rows[0]["value"]["position"], -40);
            assert_eq!(rows[1]["value"]["icon"], "today");
            assert_eq!(rows[1]["value"]["window"], "today");
            assert_eq!(rows[2]["value"]["icon"], "todos");
            assert_eq!(rows[3]["value"]["icon"], "attention");
            assert_eq!(rows[3]["value"]["position"], -10);
            assert_eq!(rows[3]["value"]["listed"], false);
            for row in &rows {
                assert!(row["value"].get("tags").is_none(), "{row}");
            }
            for id in [
                "00000000-0000-7000-8000-000000000101",
                "00000000-0000-7000-8000-000000000102",
                "00000000-0000-7000-8000-000000000104",
                "00000000-0000-7000-8000-000000000105",
            ] {
                let entity = library.get_entity(id).unwrap();
                assert!(entity["traits"].get("std/Tagged@1").is_none(), "{entity}");
                assert!(entity["fields"].get("tags").is_none(), "{entity}");
            }
            root = library.root().unwrap();
        }
        let library = open_session(&dir.0, "current-factory").unwrap().library;
        assert_eq!(library.root().unwrap(), root, "工厂预设只迁移一次");
    }

    #[test]
    fn user_modified_old_presets_are_preserved() {
        use serde_json::json;
        let dir = temp_dir();
        let mut engine = open_engine(&dir.0);
        commit_page_block(
            &mut engine,
            "00000000-0000-7000-8000-000000000101",
            json!({
                "title": {"title": "我的时间线"},
                "$self": {"projection": "sys/timeline", "position": -30, "listed": true},
            }),
            Vec::new(),
            genesis_clock(),
        );
        commit_page_block(
            &mut engine,
            "00000000-0000-7000-8000-000000000102",
            json!({
                "title": {"title": "待处理"},
                "$self": {"projection": "synap.workspace/attention", "position": -20, "listed": false},
            }),
            Vec::new(),
            genesis_clock(),
        );
        commit_page_block(
            &mut engine,
            "00000000-0000-7000-8000-000000000104",
            json!({
                "title": {"title": "今日"},
                "$self": {"projection": "sys/timeline", "position": -30, "window": "today", "listed": false},
                "tags": {"tags": ["日常"]},
            }),
            Vec::new(),
            genesis_clock(),
        );
        commit_page_block(
            &mut engine,
            "00000000-0000-7000-8000-000000000105",
            json!({
                "title": {"title": "待办"},
                "$self": {
                    "projection": "synap.workspace/todos",
                    "position": -20,
                    "listed": true,
                    "view_id": "card",
                },
            }),
            Vec::new(),
            genesis_clock(),
        );
        commit_page_block(
            &mut engine,
            "00000000-0000-7000-8000-000000000103",
            json!({
                "title": {"title": "我的全部情景"},
                "$self": {"projection": "synap.workspace/contexts", "position": -10, "listed": true},
            }),
            Vec::new(),
            genesis_clock(),
        );
        drop(engine);
        let root;
        {
            let library = open_session(&dir.0, "user-presets").unwrap().library;
            let recent = library
                .get_entity("00000000-0000-7000-8000-000000000101")
                .unwrap();
            assert_eq!(recent["fields"]["title"], "我的时间线");
            assert_eq!(recent["fields"]["position"], -30);
            assert_eq!(recent["fields"]["listed"], true);
            assert!(recent["fields"].get("icon").is_none(), "{recent}");
            let attention = library
                .get_entity("00000000-0000-7000-8000-000000000102")
                .unwrap();
            assert_eq!(attention["fields"]["position"], -20);
            assert_eq!(attention["fields"]["listed"], false);
            assert!(attention["fields"].get("icon").is_none(), "{attention}");
            let today = library
                .get_entity("00000000-0000-7000-8000-000000000104")
                .unwrap();
            assert_eq!(today["fields"]["title"], "今日");
            assert_eq!(today["fields"]["listed"], false);
            assert!(today["fields"].get("icon").is_none(), "{today}");
            let todos = library
                .get_entity("00000000-0000-7000-8000-000000000105")
                .unwrap();
            assert_eq!(todos["fields"]["title"], "待办");
            assert_eq!(todos["fields"]["view_id"], "card");
            assert!(todos["fields"].get("icon").is_none(), "{todos}");
            let contexts = library
                .get_entity("00000000-0000-7000-8000-000000000103")
                .unwrap();
            assert_eq!(contexts["fields"]["title"], "我的全部情景");
            assert_eq!(contexts["deleted"], false);
            root = library.root().unwrap();
        }
        let library = open_session(&dir.0, "user-presets").unwrap().library;
        assert_eq!(
            library.root().unwrap(),
            root,
            "用户修改过的旧预设不能被重写"
        );
    }

    #[test]
    fn existing_contexts_register_once_without_new_contexts() {
        use serde_json::json;
        let dir = temp_dir();
        let travel;
        let work;
        let learn;
        let manual;
        {
            let mut engine = open_engine(&dir.0);
            let context_schema = VersionedName::parse("std/context@1").unwrap();
            travel = engine
                .create(
                    &context_schema,
                    &synap_runtime::from_json(&json!({"title":"旅行"})).unwrap(),
                )
                .unwrap();
            work = engine
                .create(
                    &context_schema,
                    &synap_runtime::from_json(&json!({"title":"工作"})).unwrap(),
                )
                .unwrap();
            let custom = r#"
plugin "test.context" { api = 1 }
schema "test.context/board" {
  compose = { title = "std/Title@1", members = "std/Members@1" },
  args = { title = "text" },
  construct = function(a) return { title = a.title, members = {} } end,
}
"#;
            engine.plugin_via_draft(custom.as_bytes(), true).unwrap();
            let board = VersionedName::parse("test.context/board@1").unwrap();
            learn = engine
                .create(
                    &board,
                    &synap_runtime::from_json(&json!({"title":"学习"})).unwrap(),
                )
                .unwrap();
            let page_schema = VersionedName::parse("synap.workspace/page@2").unwrap();
            manual = engine
                .create(
                    &page_schema,
                    &synap_runtime::from_json(&json!({
                        "title":"手动旅行",
                        "entity":{"$ref": travel.to_string()},
                        "position":100,
                    }))
                    .unwrap(),
                )
                .unwrap();
            drop(engine);
        }
        let library = open_session(&dir.0, "context-pages").unwrap().library;
        let rows = library
            .read_group(&json!({
                "all":{"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":50}}
            }))
            .unwrap()["results"]["all"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(rows.len(), 7, "{rows:?}");
        let travel_pages: Vec<_> = rows
            .iter()
            .filter(|row| row["value"]["entity"] == json!({"$ref": travel.to_string()}))
            .collect();
        assert_eq!(travel_pages.len(), 1, "已有实体页不重复登记");
        assert_eq!(
            travel_pages[0]["value"]["id"]["$ref"],
            json!(manual.to_string())
        );
        let context_pages: Vec<_> = rows
            .iter()
            .filter(|row| row["value"]["icon"] == "context")
            .collect();
        assert!(
            context_pages
                .iter()
                .any(|row| row["value"]["title"] == "工作"
                    && row["value"]["entity"] == json!({"$ref": work.to_string()})),
            "{rows:?}"
        );
        assert!(
            context_pages
                .iter()
                .any(|row| row["value"]["title"] == "学习"
                    && row["value"]["entity"] == json!({"$ref": learn.to_string()})),
            "{rows:?}"
        );
        assert!(context_pages
            .iter()
            .all(|row| row["value"]["listed"] == true));
        library
            .create_entity("std/context@1", json!({"title":"后来"}))
            .unwrap();
        let root = library.root().unwrap();
        drop(library);
        let library = open_session(&dir.0, "context-pages").unwrap().library;
        assert_eq!(library.root().unwrap(), root, "重开不再登记新情景");
        let rows = library
            .read_group(&json!({
                "all":{"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":50}}
            }))
            .unwrap()["results"]["all"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(rows.len(), 7);
        assert!(rows.iter().all(|row| row["value"]["title"] != "后来"));
    }

    #[test]
    fn invalid_page_sources_fail_closed_in_pages_directory() {
        use serde_json::json;
        let dir = temp_dir();
        let invalid_id = "00000000-0000-7000-8000-000000000201";
        let invalid_window = "00000000-0000-7000-8000-000000000202";
        {
            let mut engine = open_engine(&dir.0);
            commit_page_block(
                &mut engine,
                invalid_id,
                json!({
                    "title": {"title": "坏投影"},
                    "$self": {"projection": "", "position": 0, "listed": true},
                }),
                Vec::new(),
                genesis_clock(),
            );
            commit_page_block(
                &mut engine,
                invalid_window,
                json!({
                    "title": {"title": "坏窗口"},
                    "$self": {"projection": "sys/timeline", "position": 0, "window": "week", "listed": true},
                }),
                Vec::new(),
                genesis_clock(),
            );
            drop(engine);
        }
        let library = open_session(&dir.0, "invalid-pages").unwrap().library;
        let rows = library
            .read_group(&json!({
                "all":{"projection":"synap.workspace/all_pages","window":{"kind":"page","limit":50}}
            }))
            .unwrap()["results"]["all"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert!(rows
            .iter()
            .all(|row| row["value"]["id"]["$ref"] != json!(invalid_id)));
        assert!(rows
            .iter()
            .all(|row| row["value"]["id"]["$ref"] != json!(invalid_window)));
        let context = library
            .create_entity("std/context@1", json!({"title":"仍可用"}))
            .unwrap();
        assert_eq!(
            library.get_entity(&context).unwrap()["fields"]["title"],
            "仍可用"
        );
    }

    #[test]
    fn model_service_survives_reopen_and_binds_key_to_endpoint() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "test").unwrap().library;
        let id = library
            .create_entity(
                "synap.settings/model_service@1",
                json!({"base_url":"https://a.example","model":"first","api_key":"test-value"}),
            )
            .unwrap();
        library
            .call_entity(
                &id,
                "synap.settings/ModelService@1",
                "configure",
                json!({"base_url":"https://a.example","model":"second"}),
            )
            .unwrap();
        assert!(library
            .call_entity(
                &id,
                "synap.settings/ModelService@1",
                "configure",
                json!({"base_url":"https://b.example","model":"second"})
            )
            .is_err());
        drop(library);
        let library = open_session(&dir.0, "test").unwrap().library;
        let result = library
            .read_group(
                &json!({"service":{"projection":"synap.settings/model_services",
            "window":{"kind":"page","limit":1}}}),
            )
            .unwrap();
        assert_eq!(
            result["results"]["service"]["rows"][0]["value"]["id"]["$ref"],
            id
        );
        let entity = library.get_entity(&id).unwrap();
        assert_eq!(entity["fields"]["model"], "second");
        assert_eq!(entity["fields"]["api_key"], "test-value");
    }

    #[test]
    fn decision_service_survives_reopen_and_stays_separate_from_chat() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "test").unwrap().library;
        library
            .create_entity(
                "synap.settings/model_service@1",
                json!({"base_url":"https://chat.example","model":"chat","api_key":"chat-value"}),
            )
            .unwrap();
        let (_, decision) = library.recall_snapshot(None, true).unwrap();
        assert!(
            decision.is_none(),
            "chat settings are not decision settings"
        );
        let id = library
            .create_entity(
                "synap.settings/decision_service@1",
                json!({
                    "endpoint":"https://decision.example/v1/score",
                    "model":"first",
                    "api_key":"test-value"
                }),
            )
            .unwrap();
        drop(library);
        let library = open_session(&dir.0, "test").unwrap().library;
        let (_, decision) = library.recall_snapshot(None, true).unwrap();
        let decision = decision.unwrap();
        assert_eq!(decision.endpoint, "https://decision.example/v1/score");
        assert_eq!(decision.model, "first");
        assert_eq!(decision.api_key, "test-value");
        let (_, decision) = library.recall_snapshot(None, false).unwrap();
        assert!(decision.is_none());
        let rows = library
            .rows("synap.settings/decision_services", None, 1)
            .unwrap();
        assert_eq!(rows[0]["id"]["$ref"], id);
        assert_eq!(rows[0]["model"], "first");
        assert_eq!(rows[0]["revision"], json!(1));
        assert!(rows[0].get("endpoint").is_none());
        assert!(rows[0].get("api_key").is_none());
        let chat = library
            .rows("synap.settings/model_services", None, 1)
            .unwrap();
        assert_eq!(chat[0]["model"], "chat");

        let draft = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        library
            .create_in(
                "synap.settings/decision_service@1",
                json!({
                    "endpoint":"https://draft.example/v1/score",
                    "model":"draft",
                    "api_key":"draft-value"
                }),
                Some(&draft),
            )
            .unwrap();
        let (_, decision) = library.recall_snapshot(Some(&draft), true).unwrap();
        assert_eq!(
            decision.unwrap().endpoint,
            "https://decision.example/v1/score",
            "decision settings always come from main"
        );
    }

    #[test]
    fn decision_service_binds_key_to_endpoint_and_tracks_revision() {
        use serde_json::json;
        let dir = temp_dir();
        let library = open_session(&dir.0, "test").unwrap().library;
        assert!(library
            .create_entity(
                "synap.settings/decision_service@1",
                json!({"endpoint":"   ","model":"m","api_key":"test-value"}),
            )
            .is_err());
        assert!(library
            .create_entity(
                "synap.settings/decision_service@1",
                json!({"endpoint":"https://a.example/v1","model":" "}),
            )
            .is_err());
        let id = library
            .create_entity(
                "synap.settings/decision_service@1",
                json!({"endpoint":"https://a.example/v1","model":"first","api_key":"test-value"}),
            )
            .unwrap();
        let configure =
            |args| library.call_entity(&id, "synap.settings/DecisionService@1", "configure", args);
        configure(json!({"endpoint":"https://a.example/v1","model":"second"})).unwrap();
        let (_, decision) = library.recall_snapshot(None, true).unwrap();
        let decision = decision.unwrap();
        assert_eq!(decision.model, "second");
        assert_eq!(decision.api_key, "test-value");
        let rows = library
            .rows("synap.settings/decision_services", None, 1)
            .unwrap();
        assert_eq!(rows[0]["revision"], json!(2));

        let rejected =
            configure(json!({"endpoint":"https://b.example/v1","model":"second"})).unwrap_err();
        assert!(!rejected.message.contains("test-value"));
        let (_, decision) = library.recall_snapshot(None, true).unwrap();
        assert_eq!(decision.unwrap().endpoint, "https://a.example/v1");

        configure(json!({
            "endpoint":"https://b.example/v1",
            "model":"third",
            "api_key":"other-value"
        }))
        .unwrap();
        configure(json!({
            "endpoint":"https://c.example/v1",
            "model":"third",
            "api_key":""
        }))
        .unwrap();
        let (_, decision) = library.recall_snapshot(None, true).unwrap();
        let decision = decision.unwrap();
        assert_eq!(decision.endpoint, "https://c.example/v1");
        assert_eq!(decision.model, "third");
        assert_eq!(decision.api_key, "");
        let rows = library
            .rows("synap.settings/decision_services", None, 1)
            .unwrap();
        assert_eq!(rows[0]["revision"], json!(4));
        let entity = library.get_entity(&id).unwrap();
        assert_eq!(entity["fields"]["api_key"], "");
        let traits = &entity["traits"]["synap.settings/DecisionService@1"];
        assert_eq!(traits["endpoint"], "https://c.example/v1");
        assert!(traits.get("api_key").is_none());
    }

    #[test]
    fn model_service_and_lens_are_readable_after_frame_sync() {
        use serde_json::json;
        let left = temp_dir();
        let right = temp_dir();
        let sender = synap_store::Volume::create(
            &left.0.join(vault::VOLUME_FILE),
            synap_store::MasterCustody::Embedded,
        )
        .unwrap();
        let mut receiver = synap_store::Volume::create(
            &right.0.join(vault::VOLUME_FILE),
            synap_store::MasterCustody::Embedded,
        )
        .unwrap();
        let wrapped = sender
            .volume
            .export_content_key(&receiver.volume.device_id())
            .unwrap();
        receiver
            .volume
            .install_content_key(&receiver.master, &sender.volume.device_id(), &wrapped)
            .unwrap();
        drop(sender);
        drop(receiver);
        for dir in [&left, &right] {
            crate::config::VaultConfig::init(
                &dir.0,
                &crate::config::VaultConfig::new("test".into(), 0),
            )
            .unwrap();
        }
        let sender = open_session(&left.0, "test").unwrap().library;
        let receiver = open_session(&right.0, "test").unwrap().library;
        let id = sender
            .create_entity(
                "synap.settings/model_service@1",
                json!({"base_url":"https://example.test", "model":"m", "api_key":"test-value"}),
            )
            .unwrap();
        let lens = sender
            .create_entity(
                "synap.settings/view_preference@1",
                json!({"scope":"layout/sys/timeline", "choice":"row"}),
            )
            .unwrap();
        sender
            .call_entity(
                &lens,
                "synap.settings/ViewPreference@1",
                "select",
                json!({"choice":"card"}),
            )
            .unwrap();
        receiver
            .ingest_frames(&sender.sync_frames(&sender.sync_leaves().unwrap()).unwrap())
            .unwrap();
        assert_eq!(
            receiver.get_entity(&id).unwrap()["fields"]["api_key"],
            "test-value"
        );
        let page = receiver
            .read_group(
                &json!({"choice":{"projection":"synap.settings/view_preferences",
            "prefix":["layout/sys/timeline"],"window":{"kind":"page","limit":1}}}),
            )
            .unwrap();
        assert_eq!(
            page["results"]["choice"]["rows"][0]["value"]["choice"],
            "card"
        );
    }

    #[test]
    fn a_plugin_installed_through_the_library_is_usable_and_survives_restart() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "test").expect("open");
        let library = session.library;
        let guide = synap_runtime::AUTHORING_GUIDE;

        let checked = library.plugin(guide, false, None).expect("check");
        assert!(
            checked["steps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|step| step["tool"] == "plugin" && step["ok"] == true),
            "{checked}"
        );
        assert!(library
            .create_entity("me.course/grade@1", serde_json::json!({}))
            .is_err());

        let installed = library.plugin(guide, true, None).expect("install");
        assert!(
            installed["steps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|step| step["ok"] == true),
            "{installed}"
        );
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
        library
            .plugin(&edited, true, None)
            .expect("additive install");
        drop(library);

        let session = open_session(&dir.0, "test").expect("reopen");
        let described = session
            .library
            .metadata(MetadataQuery::Describe, None)
            .unwrap();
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
        let opened = library.draft(DraftCommand::Open).expect("open draft");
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
            .draft(DraftCommand::Changeset {
                id: id.clone(),
                limit: 20,
            })
            .expect("changeset after staging");
        assert_eq!(
            staged["entities"]["created"], 0,
            "definitions are not entities: {staged}"
        );
        assert!(
            !staged["definitions"].as_array().unwrap().is_empty(),
            "{staged}"
        );

        let in_draft = library
            .metadata(MetadataQuery::Describe, Some(&id))
            .expect("describe draft");
        assert!(
            in_draft["schemas"]
                .as_array()
                .unwrap()
                .iter()
                .any(|schema| schema["id"] == "me.course/grade@1"),
            "draft sees its own schema"
        );
        let main = library
            .metadata(MetadataQuery::Describe, None)
            .expect("describe main");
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
            .draft(DraftCommand::Changeset {
                id: id.clone(),
                limit: 20,
            })
            .expect("changeset after create");
        assert_eq!(
            with_entity["entities"]["created"], 1,
            "one real entity was created: {with_entity}"
        );
        assert_eq!(
            with_entity["entities"]["sample"][0]["after"]["$self"]["score"], 42.0,
            "{with_entity}"
        );

        apply_reviewed(&library, &id, true);
        let main = library
            .metadata(MetadataQuery::Describe, None)
            .expect("describe main after apply");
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
        let opened = library.draft(DraftCommand::Open).expect("open draft");
        let id = opened["id"].as_str().unwrap().to_owned();
        library
            .create_in(
                "me.course/grade@1",
                serde_json::json!({ "title": "algebra", "score": 42, "credits": 3 }),
                Some(&id),
            )
            .expect("construct in draft");
        assert!(
            library
                .rows("me.course/failing", None, 10)
                .unwrap()
                .is_empty(),
            "main does not see the draft"
        );
        assert_eq!(
            library
                .rows_in("me.course/failing", None, 10, Some(&id))
                .unwrap()
                .len(),
            1
        );
        let applied = apply_reviewed(&library, &id, true);
        assert_eq!(applied["applied"], true, "{applied}");
        assert_eq!(
            library.rows("me.course/failing", None, 10).unwrap().len(),
            1
        );
    }

    #[test]
    fn batch_runs_as_one_draft_command_and_lands_only_on_apply() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "test").expect("open");
        let library = session.library;
        library
            .plugin(synap_runtime::AUTHORING_GUIDE, true, None)
            .expect("install");
        let id = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let ops = serde_json::json!([
            { "op": "construct", "bind": "first", "schema": "me.course/grade@1",
              "args": { "title": "algebra", "score": 42, "credits": 3 } },
            { "op": "construct", "schema": "me.course/grade@1",
              "args": { "title": "geometry", "score": 11, "credits": 3 } },
        ]);
        let report = library
            .draft(DraftCommand::Batch {
                id: id.clone(),
                ops,
            })
            .expect("batch into the draft");
        assert_eq!(report["results"].as_array().unwrap().len(), 2, "{report}");
        assert!(
            library
                .rows("me.course/failing", None, 10)
                .unwrap()
                .is_empty(),
            "a batch never publishes on its own"
        );
        assert_eq!(
            library
                .rows_in("me.course/failing", None, 10, Some(&id))
                .unwrap()
                .len(),
            2,
            "both constructed grades fail"
        );
        let staged = library
            .draft(DraftCommand::Changeset {
                id: id.clone(),
                limit: 20,
            })
            .expect("changeset");
        assert_eq!(staged["entities"]["created"], 2, "{staged}");
        apply_reviewed(&library, &id, true);
        assert_eq!(
            library.rows("me.course/failing", None, 10).unwrap().len(),
            2
        );
    }

    #[test]
    fn an_unknown_draft_is_an_error_and_an_empty_id_never_means_main() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "test").expect("open");
        let library = session.library;

        let missing = library
            .draft(DraftCommand::Changeset {
                id: "no-such-draft".to_owned(),
                limit: 20,
            })
            .expect_err("unknown draft");
        assert_eq!(missing.status, 404, "{missing:?}");

        let unknown = library
            .draft(DraftCommand::Discard {
                id: "no-such-draft".to_owned(),
            })
            .expect_err("unknown draft");
        assert_eq!(unknown.status, 404, "{unknown:?}");

        let empty = library
            .create_in("me.course/grade@1", serde_json::json!({}), Some(""))
            .expect_err("an empty id is not main");
        assert_eq!(empty.status, 400, "{empty:?}");

        // 草稿开着也照常报错：不是所有“不认识的 id”都能变成 main。
        let opened = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let unknown = library
            .draft(DraftCommand::Undo {
                id: "missing".to_owned(),
                n: Some(1),
            })
            .expect_err("unknown draft");
        assert_eq!(unknown.status, 404, "{unknown:?}");
        assert!(
            library
                .draft(DraftCommand::Changeset {
                    id: opened,
                    limit: 20,
                })
                .is_ok(),
            "the real draft is still usable"
        );
    }

    #[test]
    fn protected_workspace_presets_are_advertised_and_cannot_be_deleted() {
        use serde_json::json;
        const RECENT: &str = "00000000-0000-7000-8000-000000000101";
        const ATTENTION: &str = "00000000-0000-7000-8000-000000000102";
        const CONTEXTS: &str = "00000000-0000-7000-8000-000000000103";
        const TODAY: &str = "00000000-0000-7000-8000-000000000104";
        const TODOS: &str = "00000000-0000-7000-8000-000000000105";
        let dir = temp_dir();
        let library = open_session(&dir.0, "protected").unwrap().library;
        let expected: BTreeSet<String> = [RECENT, ATTENTION, CONTEXTS, TODAY, TODOS]
            .into_iter()
            .map(str::to_owned)
            .collect();
        for query in [MetadataQuery::Catalog, MetadataQuery::Describe] {
            let metadata = library.metadata(query, None).unwrap();
            let listed: BTreeSet<String> = metadata["protected_pages"]
                .as_array()
                .unwrap_or_else(|| panic!("protected_pages missing: {metadata}"))
                .iter()
                .map(|id| id.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(listed, expected, "{metadata}");
        }
        let root = library.root().unwrap();

        let error = library
            .delete_in(RECENT, None)
            .expect_err("main delete of protected preset");
        assert_eq!(error.status, 403, "{error:?}");
        assert!(error.message.contains("protected"), "{error:?}");
        assert!(error.message.contains(RECENT), "{error:?}");
        assert_eq!(library.root().unwrap(), root);
        assert_eq!(library.get_entity(RECENT).unwrap()["deleted"], false);

        let draft = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let error = library
            .delete_in(TODAY, Some(&draft))
            .expect_err("draft delete of protected preset");
        assert!(error.message.contains("protected"), "{error:?}");
        assert_eq!(library.root().unwrap(), root);
        assert_eq!(library.get_entity(TODAY).unwrap()["deleted"], false);
        let changes = library
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: 10,
            })
            .unwrap();
        assert_eq!(changes["entities"]["deleted"], 0, "{changes}");

        let error = library
            .draft(DraftCommand::Batch {
                id: draft,
                ops: json!([{ "op": "delete", "entity": TODOS }]),
            })
            .expect_err("batch delete of protected preset");
        assert!(error.message.contains("batch op 0"), "{error:?}");
        assert!(error.message.contains("protected"), "{error:?}");
        assert_eq!(library.root().unwrap(), root);
        assert_eq!(library.get_entity(TODOS).unwrap()["deleted"], false);
    }

    #[test]
    fn renamed_protected_preset_can_hide_and_restore_but_not_delete() {
        use serde_json::json;
        const RECENT: &str = "00000000-0000-7000-8000-000000000101";
        const TODOS: &str = "00000000-0000-7000-8000-000000000105";
        let dir = temp_dir();
        let library = open_session(&dir.0, "preset-edits").unwrap().library;
        library
            .call_entity(
                TODOS,
                "std/Titled@1",
                "set_title",
                json!({"title":"我的待办"}),
            )
            .unwrap();
        library
            .call_entity(
                TODOS,
                "synap.workspace/Page@2",
                "set_listed",
                json!({"listed": false}),
            )
            .unwrap();
        let hidden = library.get_entity(TODOS).unwrap();
        assert_eq!(hidden["fields"]["title"], "我的待办");
        assert_eq!(hidden["fields"]["listed"], false);
        let root = library.root().unwrap();
        let error = library
            .delete_in(TODOS, None)
            .expect_err("renamed hidden preset is still protected");
        assert!(error.message.contains("protected"), "{error:?}");
        assert_eq!(library.root().unwrap(), root);

        library
            .call_entity(
                TODOS,
                "synap.workspace/Page@2",
                "set_listed",
                json!({"listed": true}),
            )
            .unwrap();
        let restored = library.get_entity(TODOS).unwrap();
        assert_eq!(restored["deleted"], false);
        assert_eq!(restored["fields"]["title"], "我的待办");
        assert_eq!(restored["fields"]["listed"], true);

        // Same source projection as the recent preset, but a custom page id.
        let custom = library
            .create_entity(
                "synap.workspace/page@2",
                json!({
                    "title": "自定义时间线",
                    "projection": "sys/timeline",
                    "position": 5,
                }),
            )
            .unwrap();
        library.delete_entity(&custom).unwrap();
        assert_eq!(library.get_entity(&custom).unwrap()["deleted"], true);
        assert_eq!(library.get_entity(RECENT).unwrap()["deleted"], false);
    }

    #[test]
    fn vault_facts_report_open_volume_bytes_without_backups() {
        let dir = temp_dir();
        let session = open_session(&dir.0, "size").unwrap();
        let volume = dir.0.join(vault::VOLUME_FILE);
        let expected = std::fs::metadata(&volume).unwrap().len();
        assert_eq!(session.library.volume_bytes().unwrap(), Some(expected));

        std::fs::write(dir.0.join("volume.bak"), vec![0u8; 128 * 1024]).unwrap();
        std::fs::create_dir_all(dir.0.join("backup")).unwrap();
        std::fs::write(dir.0.join("backup").join("volume"), vec![1u8; 256 * 1024]).unwrap();
        assert_eq!(
            session.library.volume_bytes().unwrap(),
            Some(std::fs::metadata(&volume).unwrap().len())
        );
        session.library.close();
    }
}
