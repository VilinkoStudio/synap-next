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
    /// 当前打开卷文件的磁盘字节数。实现未提供时为 `None`。
    fn volume_bytes(&self) -> Result<Option<u64>, String> {
        Ok(None)
    }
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
    /// Publish only the draft root inspected by the caller.
    ///
    /// This is the only publish path: a review token is mandatory, so no
    /// surface can publish whatever the draft happens to contain now.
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
    /// empty (or blank) id is an error, never a silent switch to main. `ops` is
    /// required by `batch`; `root` by `apply` (the reviewed draft root) and
    /// ignored by the others.
    ///
    /// Target resolution goes through [`required_draft_id`], the same entry the
    /// read/write surfaces use, so `drafts` and the entity routes cannot drift.
    pub fn from_parts(
        action: DraftAction,
        id: Option<&str>,
        n: Option<u32>,
        rebase: bool,
        limit: usize,
        root: Option<&str>,
        ops: Option<serde_json::Value>,
    ) -> Result<Self, LibraryError> {
        fn required_id(id: Option<&str>) -> Result<String, LibraryError> {
            required_draft_id(id).map(str::to_owned)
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
            DraftAction::Apply => DraftCommand::ApplyIfCurrent {
                id: required_id(id)?,
                rebase,
                root: root
                    .filter(|root| !root.trim().is_empty())
                    .ok_or_else(|| {
                        invalid("expected_root is required to publish a reviewed draft")
                    })?
                    .to_owned(),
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
            DraftCommand::ApplyIfCurrent { .. } => DraftAction::Apply,
            DraftCommand::Discard { .. } => DraftAction::Discard,
            DraftCommand::Batch { .. } => DraftAction::Batch,
        }
    }
}

/// Resolve the draft target of one surface call.
///
/// This is the only rule every surface applies before touching the library:
/// a **missing** argument (`None`) means main; an explicitly empty **or
/// whitespace-only** string is a caller error and never a request for main.
/// A valid id is returned exactly as given — it is never trimmed, so
/// `" d1 "` cannot alias the draft named `d1`.
///
/// ```
/// use synap_surface::draft_target;
///
/// assert_eq!(draft_target(None).unwrap(), None);
/// assert_eq!(draft_target(Some("d1")).unwrap(), Some("d1"));
/// assert_eq!(draft_target(Some(" d1 ")).unwrap(), Some(" d1 "));
///
/// for blank in ["", "   "] {
///     let err = draft_target(Some(blank)).unwrap_err();
///     assert_eq!(err.status, 400);
///     assert_eq!(err.message, "draft id must not be empty");
/// }
/// ```
pub fn draft_target(draft: Option<&str>) -> Result<Option<&str>, LibraryError> {
    match draft {
        None => Ok(None),
        Some(id) if id.trim().is_empty() => Err(invalid("draft id must not be empty")),
        Some(id) => Ok(Some(id)),
    }
}

/// Resolve a draft id the caller must name, e.g. `drafts/<id>` path segments.
///
/// `None` is "you forgot the id" (`400`); a blank string is an empty target
/// (`400`); anything else is the exact id. See [`draft_target`].
pub fn required_draft_id(id: Option<&str>) -> Result<&str, LibraryError> {
    match draft_target(id)? {
        Some(id) => Ok(id),
        None => Err(invalid("draft id is required")),
    }
}

fn invalid(message: impl Into<String>) -> LibraryError {
    LibraryError::invalid(message)
}

/// Query window limits: one table for every surface.
///
/// `limit` is a row count, not a byte budget. An omitted limit uses the
/// operation default; more than [`MAX_PAGE_LIMIT`] is an `invalid_query`
/// error, never a silent clamp. `0` is only the legacy "empty page" request
/// that HTTP/FFI still accept on main; the library itself rejects it so no
/// new surface grows another empty-page dialect.
pub const DEFAULT_ROWS_LIMIT: usize = 50;
/// Default `search` result count.
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
/// Default number of entity samples in a draft changeset.
pub const DEFAULT_CHANGESET_LIMIT: usize = 20;
/// Upper bound for one query window (same value the runtime enforces).
pub const MAX_PAGE_LIMIT: usize = 1000;
/// Maximum number of entity ids one batch entity lookup accepts.
pub const MAX_BATCH_ENTITIES: usize = 32;

/// Resolve one `limit` argument with the shared default and upper bound.
///
/// A missing limit becomes `default`. Zero and anything above
/// [`MAX_PAGE_LIMIT`] are rejected: the only zero-limit page is the explicit
/// HTTP/FFI main compatibility branch, which never reaches the library.
pub fn page_limit(limit: Option<usize>, default: usize) -> Result<usize, LibraryError> {
    let limit = limit.unwrap_or(default);
    if limit == 0 {
        return Err(invalid("limit must be at least 1"));
    }
    if limit > MAX_PAGE_LIMIT {
        return Err(invalid(format!("limit must be at most {MAX_PAGE_LIMIT}")));
    }
    Ok(limit)
}

/// One surface operation and where it is really available.
///
/// The table is the single declaration behind `GET /v1/capabilities`,
/// `bridge_capabilities` and the client's `capabilities()`. `main`/`draft`
/// say which targets the operation accepts; the host flags say which surface
/// implements it today. A `false` is a promise: that host rejects the
/// operation instead of quietly narrowing it (for example an AI tool never
/// deletes an entity directly, only through a reviewed draft batch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Capability {
    /// Stable operation name (`rows`, `search`, `draft.apply`, …).
    pub operation: &'static str,
    /// Accepts main as its target.
    pub main: bool,
    /// Accepts one explicit draft as its target.
    pub draft: bool,
    /// Implemented by the App REST surface (`synap-http`).
    pub http: bool,
    /// Implemented by the FFI bridge (`synap-bridge`).
    pub ffi: bool,
    /// Implemented by the `synap-node` CLI.
    pub node: bool,
    /// Implemented as a tool for agents (`synap-tools`).
    pub ai: bool,
}

impl Capability {
    /// The targets this operation accepts, in the shared order.
    pub fn targets(&self) -> Vec<&'static str> {
        let mut targets = Vec::new();
        if self.main {
            targets.push("main");
        }
        if self.draft {
            targets.push("draft");
        }
        targets
    }

    /// The hosts that implement this operation, in the shared order.
    pub fn hosts(&self) -> Vec<&'static str> {
        let mut hosts = Vec::new();
        for (enabled, name) in [
            (self.http, "http"),
            (self.ffi, "ffi"),
            (self.node, "node"),
            (self.ai, "ai"),
        ] {
            if enabled {
                hosts.push(name);
            }
        }
        hosts
    }
}

const fn capability(
    operation: &'static str,
    main: bool,
    draft: bool,
    hosts: [bool; 4],
) -> Capability {
    Capability {
        operation,
        main,
        draft,
        http: hosts[0],
        ffi: hosts[1],
        node: hosts[2],
        ai: hosts[3],
    }
}

/// Every operation the application contract exposes, with its real targets
/// and hosts. Keep this table and the call sites in sync; the surfaces test
/// the rows they own against actual calls.
pub const CAPABILITIES: [Capability; 24] = [
    capability("status", true, false, [true, true, true, true]),
    capability("read", true, true, [true, true, false, false]),
    capability("watch", true, false, [true, true, false, false]),
    capability("search", true, true, [true, true, false, true]),
    capability("rows", true, true, [true, true, true, true]),
    capability("get", true, true, [true, true, true, true]),
    capability("get_many", true, true, [true, false, false, true]),
    capability("create", true, true, [true, true, true, true]),
    capability("attach", true, true, [true, false, true, true]),
    capability("call", true, true, [true, true, true, true]),
    // The AI tools delete only through a reviewed `draft.batch`.
    capability("delete", true, true, [true, true, true, false]),
    capability("describe", true, true, [true, true, true, true]),
    capability("catalog", true, true, [true, true, false, false]),
    capability("definition", true, true, [true, true, false, false]),
    capability("plugin", true, true, [true, true, true, true]),
    capability("draft.open", false, false, [true, true, true, true]),
    capability("draft.list", false, false, [true, true, true, true]),
    capability("draft.changeset", false, false, [true, true, true, true]),
    capability("draft.undo", false, false, [true, true, true, true]),
    capability("draft.apply", false, true, [true, true, true, true]),
    capability("draft.discard", false, false, [true, true, true, true]),
    capability("draft.batch", false, false, [true, true, true, true]),
    // Unsaved writing is private to the person typing: no node CLI, no AI.
    capability("writing", true, false, [true, true, false, false]),
    capability("vault.maintenance", true, false, [false, true, true, false]),
];

/// The capability table on the shared wire shape.
///
/// ```json
/// {"operations":[{"operation":"rows","targets":["main","draft"],
///                 "hosts":["http","ffi","node","ai"]}, …]}
/// ```
pub fn capabilities() -> serde_json::Value {
    let operations: Vec<serde_json::Value> = CAPABILITIES
        .iter()
        .map(|cap| {
            serde_json::json!({
                "operation": cap.operation,
                "targets": cap.targets(),
                "hosts": cap.hosts(),
            })
        })
        .collect();
    serde_json::json!({ "operations": operations })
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
    fn stage_remove_view(&self, draft: &str, view: &str)
        -> Result<serde_json::Value, LibraryError>;

    /// 在草稿里造实体。`draft` 为 `None` 才是 main；显式空 id 是 400。
    fn create_in(
        &self,
        schema: &str,
        args: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<String, LibraryError>;

    /// 给来源附加独立的能力实体，返回新实体的 ID。多个提供者时才需要指定 schema。
    fn attach_in(
        &self,
        entity: &str,
        trait_name: &str,
        schema: Option<&str>,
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
    fn read_group(&self, queries: serde_json::Value) -> Result<serde_json::Value, LibraryError> {
        self.read_group_in(queries, None)
    }

    /// 同一整组快照读，但落在 `draft` 指向的根上（`None` 是 main）。
    ///
    /// HTTP 的 `POST /v1/read`、FFI 的 `bridge_read` 与各自的 `rows`
    /// 共用这一入口，草稿窗口不会再走另一套实现。
    fn read_group_in(
        &self,
        queries: serde_json::Value,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError>;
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

    /// Batch read one to [`MAX_BATCH_ENTITIES`] entities from one snapshot.
    ///
    /// `entities` are UUIDv7 strings, returned in the same order (duplicates
    /// included). `expected_heads`, when present, maps an id in this request
    /// to the exact set of head hashes (64-character hex, as in recall
    /// `heads`). A non-empty map key outside `entities`, a malformed id or
    /// head hash rejects the whole call as invalid input.
    ///
    /// Returns `{"snapshot": "<root hex>", "results": [...]}`:
    /// - `{"id", "status": "ok", "entity": <get shape>}`
    /// - `{"id", "status": "missing"}`
    /// - `{"id", "status": "changed", "heads": [<hex>, ...]}` without the
    ///   entity text when the current head set differs from `expected_heads`
    /// - `{"id", "status": "error", "message": "entity could not be read"}`
    ///
    /// An unknown `draft` is `draft_missing`; more than
    /// [`MAX_BATCH_ENTITIES`] ids or a result over 1 MiB is rejected. The
    /// default rejects implementations that cannot pin one snapshot; there is
    /// no per-entity fallback.
    fn get_many(
        &self,
        entities: &[String],
        expected_heads: &std::collections::BTreeMap<String, Vec<String>>,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError> {
        let _ = (entities, expected_heads, draft);
        Err(LibraryError::forbidden(
            "batch entity lookup is not supported by this library",
        ))
    }

    /// 草稿生命周期：开、列、变更集、退回、应用、丢弃、批量写入。
    ///
    /// 参数已经过 [`DraftCommand::from_parts`] 校验；未知 id 是普通错误，
    /// 不会 panic，也不会退回 main。
    fn draft(&self, command: DraftCommand) -> Result<serde_json::Value, LibraryError>;

    /// 工作稿：自动保存、恢复、放弃和正式保存一份还没写完的正文。
    ///
    /// 默认拒绝：只有真正持有库的实现才有地方安全地存它。
    fn writing(&self, command: WritingCommand) -> Result<serde_json::Value, LibraryError> {
        let _ = command;
        Err(LibraryError::forbidden(
            "unsaved writing is not supported by this library",
        ))
    }
}

/// One command on the writings of `owner`, on the shared wire shape
/// (`POST /v1/writings` and the FFI `bridge_writing`).
///
/// A writing is text a person has not saved yet. It lives in the vault file of
/// the machine that holds the library, outside every tree: its pages are
/// encrypted, it is never synced or exported, and it never reaches main until
/// [`WritingCommand::Publish`]. `owner` keeps the installations that share one
/// node from listing each other's text; it is not an access check, whoever may
/// call this surface may name any owner.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WritingCommand {
    /// Everything not settled yet, most recent first: `{"writings":[…]}`.
    /// Stale settled receipts are cleaned up while listing.
    List { owner: String },
    /// Autosave. `expected` is the revision the caller last saw, 0 at first.
    /// Returns `{"revision"}`. Repeating the same body and target at the same
    /// or the immediately preceding revision returns the stored revision.
    ///
    /// After settlement this is a [`ErrorCode::WritingConflict`]: the conflict
    /// carries a receipt only when `expected` is the settled revision, because
    /// only the caller that submitted that revision may adopt the receipt.
    Put {
        owner: String,
        id: String,
        expected: u64,
        body: String,
        #[serde(default)]
        target: serde_json::Value,
    },
    /// Give it up. A late `put` can no longer bring it back.
    ///
    /// `expected` is required: a discard at another revision of an open writing
    /// is `moved`, so a stale window cannot remove work saved since it last
    /// looked. Discarding an already settled writing is idempotent. `expected:
    /// 0` without a stored writing records a tombstone; a non-zero expectation
    /// without one is `moved` with revision 0.
    Discard {
        owner: String,
        id: String,
        expected: u64,
    },
    /// Save revision `revision` to main, once. Returns `{"entity","head"}`;
    /// repeating the call at the settled revision returns the same receipt. A
    /// different revision after settlement is `settled` without a receipt.
    Publish {
        owner: String,
        id: String,
        revision: u64,
        write: WritingWrite,
    },
}

/// What a formal save writes. The body comes from the stored writing; a
/// receipt never contains the body or the host target, only `entity` and `head`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WritingWrite {
    /// Construct one record, optionally as a member of `context`.
    Create {
        schema: String,
        #[serde(default)]
        args: serde_json::Value,
        #[serde(default)]
        context: Option<String>,
    },
    /// Replace the body of `entity`, if it is still the one at `base`.
    Edit { entity: String, base: String },
}

impl WritingCommand {
    /// The one parser both transports use.
    pub fn parse(value: serde_json::Value) -> Result<Self, LibraryError> {
        serde_json::from_value(value)
            .map_err(|err| LibraryError::invalid(format!("writing command: {err}")))
    }
}

/// The closed set of error codes every surface puts on its wire.
///
/// HTTP, WS, FFI and MCP read the same code. A code comes from the failure
/// itself (the library knows whether a draft moved or a projection is stale);
/// no surface derives a reason from an HTTP status after the fact. New codes
/// are additive: a client that does not know one treats it like `internal`,
/// never like an empty result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The caller's arguments are incomplete or malformed.
    InvalidQuery,
    /// No projection by that name on the selected root.
    UnknownProjection,
    /// The row cursor belongs to an older projection revision.
    StaleCursor,
    /// The query group exceeds a row or byte budget.
    QueryTooLarge,
    /// The draft changed after the caller reviewed its root.
    DraftChanged,
    /// Main moved after the review; a plain apply refuses to replay.
    MainMoved,
    /// No open draft by that id.
    DraftMissing,
    /// The addressed entity or definition does not exist.
    NotFound,
    /// The selected root does not allow this definition or write.
    Forbidden,
    /// No vault is open on this node.
    NotOpen,
    /// A writing (unsaved text) was refused; `details.reason` says why. The
    /// text and the record it aims at are both untouched.
    WritingConflict,
    /// The draft was applied to main, but reloading the new main failed.
    /// The write is committed: do not retry it as a write.
    AppliedReload,
    /// Anything the library could not classify.
    Internal,
}

impl ErrorCode {
    /// The stable wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidQuery => "invalid_query",
            ErrorCode::UnknownProjection => "unknown_projection",
            ErrorCode::StaleCursor => "stale_cursor",
            ErrorCode::QueryTooLarge => "query_too_large",
            ErrorCode::DraftChanged => "draft_changed",
            ErrorCode::MainMoved => "main_moved",
            ErrorCode::DraftMissing => "draft_missing",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::NotOpen => "not_open",
            ErrorCode::WritingConflict => "writing_conflict",
            ErrorCode::AppliedReload => "applied_reload",
            ErrorCode::Internal => "internal",
        }
    }

    /// Parse a wire string. Unknown spellings are `None`; callers that only
    /// forward a code from another layer fall back to `Internal`.
    pub fn parse(text: &str) -> Option<Self> {
        [
            ErrorCode::InvalidQuery,
            ErrorCode::UnknownProjection,
            ErrorCode::StaleCursor,
            ErrorCode::QueryTooLarge,
            ErrorCode::DraftChanged,
            ErrorCode::MainMoved,
            ErrorCode::DraftMissing,
            ErrorCode::NotFound,
            ErrorCode::Forbidden,
            ErrorCode::NotOpen,
            ErrorCode::WritingConflict,
            ErrorCode::AppliedReload,
            ErrorCode::Internal,
        ]
        .into_iter()
        .find(|code| code.as_str() == text)
    }

    /// The default code for a status when the producer has nothing better.
    pub fn from_status(status: u16) -> Self {
        match status {
            400 => ErrorCode::InvalidQuery,
            403 => ErrorCode::Forbidden,
            404 => ErrorCode::NotFound,
            409 => ErrorCode::StaleCursor,
            413 => ErrorCode::QueryTooLarge,
            503 => ErrorCode::NotOpen,
            _ => ErrorCode::Internal,
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 库拒绝了这次调用。`status` 是 surface 要回给客户端的 HTTP 状态码，
/// `code` 是同一个失败在 HTTP / WS / FFI 上的稳定原因。
#[derive(Debug, Clone)]
pub struct LibraryError {
    /// HTTP 状态码，例如 400、404、409、500。
    pub status: u16,
    /// 稳定的错误码；不从 `status` 反推原因。
    pub code: ErrorCode,
    /// 给人看的原因。
    pub message: String,
    /// 结构化上下文，例如草稿 id 或投影名。
    pub details: Option<serde_json::Value>,
    /// 不改参数、稍后重试可能成功（瞬时失败）。
    pub retryable: bool,
    /// 调用报错但写入已经提交，不能把它当作“没发生”再写一次。
    pub committed: bool,
}

impl LibraryError {
    /// Build one failure from a status and message, using the status default
    /// code. Prefer the named constructors below where the reason is known.
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        let code = ErrorCode::from_status(status);
        Self {
            status,
            code,
            message: message.into(),
            details: None,
            retryable: has_default_retry(status, code),
            committed: false,
        }
    }

    /// Build one failure with an explicit code.
    pub fn coded(status: u16, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: None,
            retryable: has_default_retry(status, code),
            committed: false,
        }
    }

    /// Attach structured context (draft id, projection name, …).
    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }

    /// A caller-side argument error (`400`).
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::coded(400, ErrorCode::InvalidQuery, message)
    }

    /// No projection by that name on the selected root (`404`).
    pub fn unknown_projection(projection: &str) -> Self {
        Self::coded(
            404,
            ErrorCode::UnknownProjection,
            format!("projection `{projection}` is unknown"),
        )
        .with_details(serde_json::json!({ "projection": projection }))
    }

    /// One draft id that is not open (`404`).
    pub fn draft_missing(draft: &str) -> Self {
        Self::coded(
            404,
            ErrorCode::DraftMissing,
            format!("draft `{draft}` does not exist"),
        )
        .with_details(serde_json::json!({ "draft": draft }))
    }

    /// The reviewed root is no longer the draft's root (`409`).
    pub fn draft_changed(draft: &str) -> Self {
        Self::coded(
            409,
            ErrorCode::DraftChanged,
            "draft changed after review; review it again",
        )
        .with_details(serde_json::json!({ "draft": draft }))
    }

    /// Main moved after the review and the caller did not confirm a replay
    /// (`409`).
    pub fn main_moved(draft: &str) -> Self {
        Self::coded(
            409,
            ErrorCode::MainMoved,
            "main moved after review; review it again or confirm a rebase",
        )
        .with_details(serde_json::json!({ "draft": draft }))
    }

    /// A stale projection cursor (`409`).
    pub fn stale_cursor(message: impl Into<String>) -> Self {
        Self::coded(409, ErrorCode::StaleCursor, message)
    }

    /// A missing entity or definition (`404`).
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::coded(404, ErrorCode::NotFound, message)
    }

    /// The selected root refuses this call (`403`).
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::coded(403, ErrorCode::Forbidden, message)
    }

    /// No vault is open (`503`).
    pub fn not_open() -> Self {
        Self::coded(503, ErrorCode::NotOpen, "library is not open")
    }

    /// Unclassified failure (`500`), retryable by default.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::coded(500, ErrorCode::Internal, message)
    }

    /// The draft reached main but reloading it failed (`500`). The write is
    /// committed and must not be retried as a write.
    pub fn applied_reload(message: impl Into<String>) -> Self {
        let mut err = Self::coded(500, ErrorCode::AppliedReload, message);
        err.committed = true;
        err.retryable = false;
        err
    }

    /// The wire shape shared by HTTP bodies, WS error frames and FFI errors:
    /// `{"error":{"code","message","retryable","committed"[,"details"]}}`.
    pub fn to_json(&self) -> serde_json::Value {
        let mut error = serde_json::json!({
            "code": self.code.as_str(),
            "message": self.message,
            "retryable": self.retryable,
            "committed": self.committed,
        });
        if let Some(details) = &self.details {
            error["details"] = details.clone();
        }
        serde_json::json!({ "error": error })
    }
}

fn has_default_retry(status: u16, code: ErrorCode) -> bool {
    status >= 500 && code == ErrorCode::Internal
}

/// 状态码到默认错误码的映射。只有没有领域原因的生产者（例如 WS 帧参数错误）
/// 才用它；`LibraryError` 自带 `code`，不从状态反推。
pub fn error_code(status: u16) -> &'static str {
    ErrorCode::from_status(status).as_str()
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
