//! MCP 工具面：只给 AI 用的契约，跑在自己的 listener 上。
//!
//! App 的 REST 与 FFI 在 `synap-http` / `synap-bridge`，两边不共享形状。
//!
//! 设计规则（见 crate 根文档）：**MCP 不镜像 HTTP**。tool 面向上下文——
//! 组合、稠密、自描述，目标是智能体用最少的 round trip 从“理解”走到“动手”。
//! 工具按一次会话的顺序排：`describe`（定义、实体数、问题和写插件的说明一次带回）
//! → `get` / `query`（读一条、读一个投影）→ `construct` / `attach` / `call`（经沙箱的写入）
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
    execute::ToolCall, AttachArgs, CallArgs, ConstructArgs, DescribeArgs, DraftArgs, GetArgs,
    PluginArgs, QueryArgs, RecallArgs, SearchArgs, StatusArgs,
};

use synap_surface::NodeState;

#[derive(Debug, Clone)]
pub struct NodeMcp {
    state: Arc<NodeState>,
    recall: Option<synap_recall::Recall>,
    tool_router: ToolRouter<Self>,
}

impl NodeMcp {
    pub fn new(state: Arc<NodeState>, recall: Option<synap_recall::Recall>) -> Self {
        Self {
            tool_router: Self::tool_router(),
            state,
            recall,
        }
    }
}

impl NodeMcp {
    /// Run one decoded call through the shared execution mapping.
    ///
    /// The blocking library work goes to the blocking pool; this method only
    /// frames the result as the MCP text block. Argument decoding, the
    /// success/error envelope and the T4 projection all live in
    /// [`synap_tools::execute`], shared with the in-process host.
    async fn with_call(&self, call: ToolCall) -> Result<String, String> {
        let library = self
            .state
            .library
            .clone()
            .ok_or_else(|| "no vault is open on this node".to_owned())?;
        let result =
            tokio::task::spawn_blocking(move || synap_tools::execute::run(library.as_ref(), call))
                .await
                .map_err(|err| err.to_string())?;
        match result {
            Ok(value) => serde_json::to_string(&value).map_err(|err| err.to_string()),
            Err(err) if err.committed => Err(format!(
                "{} (the write is committed; do not retry it)",
                err.message
            )),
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
        self.with_call(ToolCall::Describe { draft }).await
    }

    #[tool(description = descriptions::GET)]
    async fn get(
        &self,
        Parameters(GetArgs {
            entity,
            entities,
            expected_heads,
            draft,
        }): Parameters<GetArgs>,
    ) -> Result<String, String> {
        self.with_call(ToolCall::Get(GetArgs {
            entity,
            entities,
            expected_heads,
            draft,
        }))
        .await
    }

    #[tool(description = descriptions::SEARCH)]
    async fn search(&self, Parameters(args): Parameters<SearchArgs>) -> Result<String, String> {
        self.with_call(ToolCall::Search(args)).await
    }

    #[tool(description = descriptions::RECALL)]
    async fn recall(&self, Parameters(args): Parameters<RecallArgs>) -> Result<String, String> {
        let recall = self
            .recall
            .as_ref()
            .ok_or("recall is unavailable on this node")?;
        let mut value = recall.run(args).await?;
        synap_tools::redact::redact_result("recall", &mut value);
        serde_json::to_string(&value).map_err(|err| err.to_string())
    }

    #[tool(description = descriptions::QUERY)]
    async fn query(
        &self,
        Parameters(QueryArgs {
            projection,
            limit,
            key,
            window,
            direction,
            range,
            text_prefix,
            draft,
        }): Parameters<QueryArgs>,
    ) -> Result<String, String> {
        self.with_call(ToolCall::Query(Box::new(QueryArgs {
            projection,
            limit,
            key,
            window,
            direction,
            range,
            text_prefix,
            draft,
        })))
        .await
    }

    #[tool(description = descriptions::CONSTRUCT)]
    async fn construct(
        &self,
        Parameters(ConstructArgs {
            schema,
            args,
            draft,
        }): Parameters<ConstructArgs>,
    ) -> Result<String, String> {
        self.with_call(ToolCall::Construct(ConstructArgs {
            schema,
            args,
            draft,
        }))
        .await
    }

    #[tool(description = descriptions::ATTACH)]
    async fn attach(
        &self,
        Parameters(AttachArgs {
            entity,
            trait_id,
            schema,
            args,
            draft,
        }): Parameters<AttachArgs>,
    ) -> Result<String, String> {
        self.with_call(ToolCall::Attach(AttachArgs {
            entity,
            trait_id,
            schema,
            args,
            draft,
        }))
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
        self.with_call(ToolCall::Call(CallArgs {
            entity,
            trait_id,
            method,
            args,
            draft,
        }))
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
        self.with_call(ToolCall::Plugin(PluginArgs {
            source,
            install,
            draft,
        }))
        .await
    }

    #[tool(description = descriptions::DRAFT)]
    async fn draft(&self, Parameters(args): Parameters<DraftArgs>) -> Result<String, String> {
        let command = args.command().map_err(|err| err.message)?;
        self.with_call(ToolCall::Draft(command)).await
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
