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

/// 节点进程里那把库。各 surface 不关心它是不是 `Engine`。
pub trait Library: VaultFacts {
    /// 按 Schema 造一条实体，返回它的 id。
    fn create_entity(&self, schema: &str, args: serde_json::Value) -> Result<String, LibraryError>;

    /// 对一条实体调用 Trait 写方法。
    fn call_entity(
        &self,
        entity: &str,
        trait_name: &str,
        method: &str,
        args: serde_json::Value,
    ) -> Result<(), LibraryError>;

    /// 按投影名字读一页覆盖值。`key` 给排序键前缀（JSON 标量数组），只读这一段。
    fn rows(
        &self,
        projection: &str,
        key: Option<serde_json::Value>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, LibraryError>;

    /// 库里的全部定义、实体数、问题和写插件的说明。AI 的汇总入口。
    fn describe(&self) -> Result<serde_json::Value, LibraryError>;

    /// 同一份汇总，读的是 `draft` 那份根。空就是 main。
    fn describe_in(&self, draft: Option<&str>) -> Result<serde_json::Value, LibraryError>;

    /// UI 的启动目录：一行清单 + 问题 + 迁移状态，不带完整字段类型与写作指南。
    fn catalog(&self) -> Result<serde_json::Value, LibraryError>;

    /// 一个 Schema 的完整定义（`ns/name@major`）：组件组合、字段、`construct` 输入面、能力。
    fn schema_info(&self, name: &str) -> Result<serde_json::Value, LibraryError>;

    /// 一个 Trait 的完整定义（`ns/name@major`）：读取形状、写方法签名与文档。
    fn trait_info(&self, name: &str) -> Result<serde_json::Value, LibraryError>;

    /// 一个投影的静态位置：名字、所属插件、数据源 Trait。
    fn projection_info(&self, name: &str) -> Result<serde_json::Value, LibraryError>;

    /// 一条实体的字段、能力值和版本历史。
    fn get_entity(&self, entity: &str) -> Result<serde_json::Value, LibraryError>;

    /// 试一个插件源码。不带 `install` 时装进临时草稿，返回变更集后丢掉。
    /// 带 `install` 时开草稿、装上、应用。失败则 main 不变。
    ///
    /// `draft` 指向一份已开的草稿时，`install = true` 把定义装进这份草稿并
    /// 记一步，main 不变；那份草稿随后可以 `describe_in`、`create_in` 验证，
    /// 再 `apply`。`install = false` 与 `draft` 无关，只在临时草稿里检查。
    fn plugin(
        &self,
        source: &str,
        install: bool,
        draft: Option<&str>,
    ) -> Result<serde_json::Value, LibraryError>;

    /// 在草稿里造实体。`draft` 为空就是 main。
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
    fn read_group(
        &self,
        queries: serde_json::Value,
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

    /// 草稿操作：`open` / `changeset` / `undo` / `apply` / `discard` / `list`。
    fn draft(
        &self,
        action: &str,
        id: Option<&str>,
        n: Option<u32>,
        rebase: bool,
        limit: usize,
    ) -> Result<serde_json::Value, LibraryError>;

    /// 原子批量写入一份草稿（006 §13.5）：`ops` 是操作数组的 JSON，
    /// 后一步可用 `{"$batch": name}` 引用前面 `bind` 的实体；整批记一步。
    fn batch(&self, draft: &str, ops: serde_json::Value) -> Result<serde_json::Value, LibraryError>;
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
