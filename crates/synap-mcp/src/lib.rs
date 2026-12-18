//! `synap-mcp`: the AI-facing tool surface.
//!
//! One process, one vault, a listener dedicated to MCP. The tools never mirror
//! the App REST routes: each one exists to save round trips or encode a
//! workflow, and the catalog itself lives in `synap-tools`.

mod mcp;

use std::sync::Arc;

pub use mcp::NodeMcp;

use axum::Router;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use synap_surface::NodeState;

/// Router for the MCP listener. Mounted at `/mcp`.
pub fn build_router(state: Arc<NodeState>, recall: Option<synap_recall::Recall>) -> Router {
    let service: StreamableHttpService<NodeMcp, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(NodeMcp::new(state.clone(), recall.clone())),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    Router::new().nest_service("/mcp", service)
}
