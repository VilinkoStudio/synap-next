//! `synap-surface`: the neutral contract between the node's surfaces and the
//! opened vault.
//!
//! `synap-http` (App REST), `synap-mcp` (AI tools) and `synap-bridge` (FFI)
//! all speak these types. This crate has no server, routing or protocol code.

use std::sync::Arc;
use std::time::SystemTime;

/// 已经打开的库，给控制面看一眼。具体读写仍由节点进程持有。
pub trait VaultFacts: Send + Sync {
    /// 主根的哈希（hex）。还没有提交过时是 `None`。
    fn root(&self) -> Result<Option<String>, String>;
    /// 主密钥放在哪：`embedded` 或 `external`。
    fn custody(&self) -> Result<String, String>;
}

/// Metadata read at one target. The catalog is a summary; only Describe includes
/// every definition's details and the plugin authoring guide.
#[derive(Debug)]
pub enum MetadataQuery {
    Catalog,
    Schema(String),
    Trait(String),
    Projection(String),
    View(String),
    Component(String),
    PluginSource(String),
    Describe,
}

/// The closed wire vocabulary of draft lifecycle actions.
///
/// This is the single list. MCP's `action`, the CLI's `draft <action>` argument
/// and the App REST routes all name actions through this type; no surface keeps
/// its own string table. Wire strings are the lowercase names below and do not
/// change when variants are reordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DraftAction {
    /// Open a draft and return its id.
    Open,
    /// List the ids of open drafts.
    List,
    /// Show one draft's changeset.
    Changeset,
    /// Step one draft's log back.
    Undo,
    /// Publish one draft to main.
    Apply,
    /// Drop one draft.
    Discard,
    /// Write a batch of operations into one draft atomically.
    Batch,
}

impl DraftAction {
    /// Every action, in the order the catalog advertises them.
    pub const ALL: [DraftAction; 7] = [
        DraftAction::Open,
        DraftAction::List,
        DraftAction::Changeset,
        DraftAction::Undo,
        DraftAction::Apply,
        DraftAction::Discard,
        DraftAction::Batch,
    ];

    /// The wire string (and CLI argument) of this action.
    pub fn as_str(self) -> &'static str {
        match self {
            DraftAction::Open => "open",
            DraftAction::List => "list",
            DraftAction::Changeset => "changeset",
            DraftAction::Undo => "undo",
            DraftAction::Apply => "apply",
            DraftAction::Discard => "discard",
            DraftAction::Batch => "batch",
        }
    }

    /// Parse a wire string. Unknown spellings are `None`, never a panic.
    pub fn parse(text: &str) -> Option<Self> {
        DraftAction::ALL
            .into_iter()
            .find(|action| action.as_str() == text)
    }
}

impl std::fmt::Display for DraftAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One draft lifecycle operation, already validated.
///
/// Callers build it with [`DraftCommand::from_parts`], which is the only place
/// that decides whether a command has the ids and arguments it needs. A
/// validated command can still name an unknown draft id; the library reports
/// that as a normal error rather than panicking.
#[derive(Debug, Clone, PartialEq)]
pub enum DraftCommand {
    /// Open a draft.
    Open,
    /// List open drafts.
    List,
    /// One draft's changeset, with at most `limit` entity samples.
    Changeset { id: String, limit: usize },
    /// Step one draft back by `n` steps (`None` means one).
    Undo { id: String, n: Option<u32> },
    /// Publish one draft, replaying the log when main moved if `rebase`.
    Apply { id: String, rebase: bool },
    /// Publish only the draft root inspected by the caller.
    ApplyIfCurrent {
        id: String,
        rebase: bool,
        root: String,
    },
    /// Drop one draft.
    Discard { id: String },
    /// Atomically write `ops` into one draft (006 §13.5).
    Batch { id: String, ops: serde_json::Value },
}

impl DraftCommand {
    /// Validate surface arguments into one command.
    ///
    /// `id` is required by every action except `open` and `list`; an explicitly
    /// empty id is an error, never a silent switch to main. `ops` is required
    /// by `batch` and ignored by the others.
    pub fn from_parts(
        action: DraftAction,
        id: Option<&str>,
        n: Option<u32>,
        rebase: bool,
        limit: usize,
        ops: Option<serde_json::Value>,
    ) -> Result<Self, LibraryError> {
        fn required_id(id: Option<&str>) -> Result<String, LibraryError> {
            match id {
                None => Err(invalid("draft id is required")),
                Some("") => Err(invalid("draft id must not be empty")),
                Some(id) => Ok(id.to_owned()),
            }
        }
        Ok(match action {
            DraftAction::Open => DraftCommand::Open,
            DraftAction::List => DraftCommand::List,
            DraftAction::Changeset => DraftCommand::Changeset {
                id: required_id(id)?,
                limit,
            },
            DraftAction::Undo => DraftCommand::Undo {
                id: required_id(id)?,
                n,
            },
            DraftAction::Apply => DraftCommand::Apply {
                id: required_id(id)?,
                rebase,
            },
            DraftAction::Discard => DraftCommand::Discard {
                id: required_id(id)?,
            },
            DraftAction::Batch => DraftCommand::Batch {
                id: required_id(id)?,
                ops: ops.ok_or_else(|| invalid("draft batch needs ops"))?,
            },
        })
    }

    /// Which lifecycle action this command performs.
    pub fn action(&self) -> DraftAction {
        match self {
            DraftCommand::Open => DraftAction::Open,
            DraftCommand::List => DraftAction::List,
            DraftCommand::Changeset { .. } => DraftAction::Changeset,
            DraftCommand::Undo { .. } => DraftAction::Undo,
            DraftCommand::Apply { .. } | DraftCommand::ApplyIfCurrent { .. } => DraftAction::Apply,
            DraftCommand::Discard { .. } => DraftAction::Discard,
            DraftCommand::Batch { .. } => DraftAction::Batch,
        }
    }
}

fn invalid(message: &str) -> LibraryError {
    LibraryError {
        status: 400,
        message: message.to_owned(),
    }
}

/// 节点进程里那把库。各 surface 不关心它是不是 `Engine`。
pub trait Library: VaultFacts {
    /// 按 Schema 造一条实体，返回它的 id。
    fn create_entity(&self, schema: &str, args: serde_json::Value) -> Result<String, LibraryError>;

    /// Append a tombstone on main.
    fn delete_entity(&self, entity: &str) -> Result<(), LibraryError> {
        self.delete_in(entity, None)
    }

    /// Append a tombstone on main or the specified draft.
    fn delete_in(&self, entity: &str, draft: Option<&str>) -> Result<(), LibraryError>;

    /// 对一条实体调用 Trait 写方法。
    fn call_entity(
        &self,
        entity: &str,
        trait_name: &str,
        method: &str,
        args: serde_json::Value,
    ) -> Result<(), LibraryError>;

    /// Search user text on main or one explicit draft.
    fn search(
        &self,
        query: &str,
        limit: usize,
        draft: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, LibraryError>;

    /// 按投影名字读一页覆盖值。`key` 给排序键前缀（JSON 标量数组），只读这一段。
    fn rows(
        &self,
        projection: &str,
        key: Option<serde_json::Value>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, LibraryError>;

    /// Observe the definitions and counts at main (`None`) or one explicit draft.
    fn metadata(
        &self,
        query: MetadataQuery,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError>;

    /// 一条实体的字段、能力值和版本历史。
    fn get_entity(&self, entity: &str) -> Result<serde_json::Value, LibraryError>;

    /// 试一个插件源码。不带 `install` 时装进临时草稿，返回变更集后丢掉。
    /// 带 `install` 时开草稿、装上、应用。失败则 main 不变。
    ///
    /// `draft` 指向一份已开的草稿时，`install = true` 把定义装进这份草稿并
    /// 记一步，main 不变；那份草稿随后可以 `metadata`、`create_in` 验证，
    /// 再 `draft` 应用。`install = false` 与 `draft` 无关，只在临时草稿里检查。
    fn plugin(
        &self,
        source: &str,
        install: bool,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError>;

    /// Stage removal of one view and return the changeset for review.
    fn stage_remove_view(&self, draft: &str, view: &str) -> Result<serde_json::Value, LibraryError>;

    /// 在草稿里造实体。`draft` 为 `None` 才是 main；显式空 id 是 400。
    fn create_in(
        &self,
        schema: &str,
        args: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<String, LibraryError>;

    /// 在草稿里调写方法。
    fn call_in(
        &self,
        entity: &str,
        trait_name: &str,
        method: &str,
        args: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<(), LibraryError>;
    /// 一份查询、整组快照读（`POST /v1/read` 与 `WS /v1/watch` 共用）。
    /// `queries` 是请求体里的 `queries` 对象；返回含 `snapshot` 与 `results` 的整组结果。
    fn read_group(&self, queries: serde_json::Value) -> Result<serde_json::Value, LibraryError>;
    /// 读投影。`draft` 指向那份草稿的根。
    fn rows_in(
        &self,
        projection: &str,
        key: Option<serde_json::Value>,
        limit: usize,
        draft: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, LibraryError>;

    /// 读一条实体。
    fn get_in(&self, entity: &str, draft: Option<&str>) -> Result<serde_json::Value, LibraryError>;

    /// 草稿生命周期：开、列、变更集、退回、应用、丢弃、批量写入。
    ///
    /// 参数已经过 [`DraftCommand::from_parts`] 校验；未知 id 是普通错误，
    /// 不会 panic，也不会退回 main。
    fn draft(&self, command: DraftCommand) -> Result<serde_json::Value, LibraryError>;
}

/// 库拒绝了这次调用。`status` 是 surface 要回给客户端的 HTTP 状态码。
#[derive(Debug)]
pub struct LibraryError {
    /// HTTP 状态码，例如 400、404、409、500。
    pub status: u16,
    /// 给人看的原因。
    pub message: String,
}

/// 状态码到 `{"error":{"code"}}` 的唯一映射。HTTP 与 WS 共用这一张表，
/// 不在各 surface 里各写一套；未列出的状态一律为 `internal`。
pub fn error_code(status: u16) -> &'static str {
    match status {
        400 => "invalid_query",
        404 => "unknown_projection",
        409 => "stale_cursor",
        413 => "query_too_large",
        _ => "internal",
    }
}

/// 节点运行态。库在 `serve` 里打开，挂到这里给 App HTTP 和 MCP 共用。
#[derive(Clone)]
pub struct NodeState {
    pub server_name: String,
    pub data_dir: String,
    pub started_at_ms: u64,
    pub library: Option<Arc<dyn Library>>,
}

impl std::fmt::Debug for NodeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeState")
            .field("server_name", &self.server_name)
            .field("data_dir", &self.data_dir)
            .field("started_at_ms", &self.started_at_ms)
            .field("library", &self.library.is_some())
            .finish()
    }
}

impl NodeState {
    pub fn new(server_name: String, data_dir: String) -> Self {
        Self {
            server_name,
            data_dir,
            started_at_ms: now_ms(),
            library: None,
        }
    }

    /// 挂上已经打开的库。请求在库自己的锁后面串行执行。
    pub fn with_library(mut self, library: Arc<dyn Library>) -> Self {
        self.library = Some(library);
        self
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 从节点启动到现在经过的毫秒数。
pub fn uptime_ms(state: &NodeState) -> u64 {
    now_ms().saturating_sub(state.started_at_ms)
}
