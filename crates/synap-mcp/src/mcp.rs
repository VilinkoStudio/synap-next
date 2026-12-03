//! MCP 工具面：只给 AI 用的契约，跑在自己的 listener 上。
//!
//! App 的 REST 与 FFI 在 `synap-http` / `synap-bridge`，两边不共享形状。
//!
//! 设计规则（见 crate 根文档）：**MCP 不镜像 HTTP**。tool 面向上下文——
//! 组合、稠密、自描述，目标是智能体用最少的 round trip 从“理解”走到“动手”。
//! 工具按一次会话的顺序排：`describe`（定义、实体数、问题和写插件的说明一次带回）
//! → `get` / `query`（读一条、读一个投影）→ `construct` / `call`（经沙箱的写入）
//! → `plugin`（试一个插件对现有数据的影响，确认后装进库）。
//! 错误以 `is_error` 返回，正文是给模型看的原因。

use std::sync::Arc;

use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router, ServerHandler,
};

use synap_tools::descriptions;
use synap_tools::{
    CallArgs, ConstructArgs, DescribeArgs, DraftArgs, GetArgs, PluginArgs, QueryArgs, StatusArgs,
};

use synap_surface::{Library, LibraryError, NodeState};

#[derive(Debug, Clone)]
pub struct NodeMcp {
    state: Arc<NodeState>,
    tool_router: ToolRouter<Self>,
}

impl NodeMcp {
    pub fn new(state: Arc<NodeState>) -> Self {
        Self {
            tool_router: Self::tool_router(),
            state,
        }
    }
}

impl NodeMcp {
    /// 库调用会阻塞到引擎线程做完，放到阻塞线程池里等。
    async fn with_library<T, F>(&self, run: F) -> Result<String, String>
    where
        T: serde::Serialize + Send + 'static,
        F: FnOnce(&dyn Library) -> Result<T, LibraryError> + Send + 'static,
    {
        let library = self
            .state
            .library
            .clone()
            .ok_or_else(|| "no vault is open on this node".to_owned())?;
        let result = tokio::task::spawn_blocking(move || run(library.as_ref()))
            .await
            .map_err(|err| err.to_string())?;
        match result {
            Ok(value) => serde_json::to_string(&value).map_err(|err| err.to_string()),
            Err(err) => Err(err.message),
        }
    }
}

#[tool_router]
impl NodeMcp {
    #[tool(description = descriptions::DESCRIBE)]
    async fn describe(
        &self,
        Parameters(DescribeArgs { draft }): Parameters<DescribeArgs>,
    ) -> Result<String, String> {
        self.with_library(move |library| library.describe_in(draft.as_deref()))
            .await
    }

    #[tool(description = descriptions::GET)]
    async fn get(
        &self,
        Parameters(GetArgs { entity, draft }): Parameters<GetArgs>,
    ) -> Result<String, String> {
        self.with_library(move |library| library.get_in(&entity, draft.as_deref()))
            .await
    }

    #[tool(description = descriptions::QUERY)]
    async fn query(
        &self,
        Parameters(QueryArgs {
            projection,
            limit,
            key,
            draft,
        }): Parameters<QueryArgs>,
    ) -> Result<String, String> {
        let limit = limit.unwrap_or(50).clamp(1, 1000);
        self.with_library(move |library| library.rows_in(&projection, key, limit, draft.as_deref()))
            .await
    }

    #[tool(description = descriptions::CONSTRUCT)]
    async fn construct(
        &self,
        Parameters(ConstructArgs { schema, args, draft }): Parameters<ConstructArgs>,
    ) -> Result<String, String> {
        self.with_library(move |library| {
            library
                .create_in(&schema, args, draft.as_deref())
                .map(|id| serde_json::json!({ "id": id }))
        })
        .await
    }

    #[tool(description = descriptions::CALL)]
    async fn call(
        &self,
        Parameters(CallArgs {
            entity,
            trait_id,
            method,
            args,
            draft,
        }): Parameters<CallArgs>,
    ) -> Result<String, String> {
        self.with_library(move |library| {
            library
                .call_in(&entity, &trait_id, &method, args, draft.as_deref())
                .map(|()| serde_json::json!({ "ok": true }))
        })
        .await
    }

    #[tool(description = descriptions::PLUGIN)]
    async fn plugin(
        &self,
        Parameters(PluginArgs {
            source,
            install,
            draft,
        }): Parameters<PluginArgs>,
    ) -> Result<String, String> {
        self.with_library(move |library| library.plugin(&source, install, draft.as_deref()))
            .await
    }

    #[tool(description = descriptions::DRAFT)]
    async fn draft(
        &self,
        Parameters(DraftArgs {
            action,
            id,
            n,
            rebase,
            limit,
            ops,
        }): Parameters<DraftArgs>,
    ) -> Result<String, String> {
        let limit = limit.unwrap_or(20);
        if action == "batch" {
            let Some(id) = id else {
                return Err("draft batch needs id".to_owned());
            };
            let Some(ops) = ops else {
                return Err("draft batch needs ops".to_owned());
            };
            return self
                .with_library(move |library| library.batch(&id, ops))
                .await;
        }
        self.with_library(move |library| library.draft(&action, id.as_deref(), n, rebase, limit))
            .await
    }

    #[tool(description = descriptions::STATUS)]
    async fn status(&self, Parameters(StatusArgs {}): Parameters<StatusArgs>) -> String {
        let mut body = serde_json::json!({
            "service": "synap-node",
            "version": env!("CARGO_PKG_VERSION"),
            "server_name": self.state.server_name,
            "data_dir": self.state.data_dir,
            "uptime_ms": synap_surface::uptime_ms(&self.state),
        });
        if let Some(vault) = &self.state.library {
            match (vault.root(), vault.custody()) {
                (Ok(root), Ok(custody)) => {
                    body["root"] = serde_json::json!(root);
                    body["custody"] = serde_json::json!(custody);
                }
                (Err(err), _) | (_, Err(err)) => {
                    body["vault_error"] = serde_json::json!(err);
                }
            }
        }
        body.to_string()
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for NodeMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}
