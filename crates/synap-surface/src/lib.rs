//! `synap-surface`: the neutral contract between the node's surfaces and the
//! opened vault.
//!
//! `synap-http` (App REST), `synap-mcp` (AI tools) and `synap-bridge` (FFI)
//! all speak these types. This crate has no server, routing or protocol code.

use std::sync::Arc;
use std::time::SystemTime;

/// 已经打开的库，给控制面看一眼。具体读写仍由节点进程持有。
pub trait VaultFacts: Send + Sync {
    /// 本机到达序号的末端。还没有块时是 0。
    fn tip(&self) -> Result<u64, String>;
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

    /// 试一个插件源码；`install` 为真且试过了就装进库里并重开。
    fn plugin(&self, source: &str, install: bool) -> Result<serde_json::Value, LibraryError>;
}

/// 库拒绝了这次调用。`status` 是 surface 要回给客户端的 HTTP 状态码。
#[derive(Debug)]
pub struct LibraryError {
    /// HTTP 状态码，例如 400、404、409、500。
    pub status: u16,
    /// 给人看的原因。
    pub message: String,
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
