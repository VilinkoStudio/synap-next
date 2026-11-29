//! `ToolHost` over the node's HTTP API. This is the reference transport for
//! `synap-agent` and the evaluation harness; the host's AI panel uses an
//! in-process implementation of the same trait.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::Url;
use serde_json::Value;
use synap_tools::{CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError, ToolHost};

/// A node reachable over HTTP.
#[derive(Debug, Clone)]
pub struct HttpToolHost {
    base: String,
    client: reqwest::Client,
}

impl HttpToolHost {
    /// Point at a running node, e.g. `http://127.0.0.1:8790`.
    pub fn new(base: impl Into<String>) -> Result<Self, ToolError> {
        Self::with_timeout(base, Duration::from_secs(300))
    }

    /// Same, with a per-request deadline. The agent wraps every call in its
    /// own timeout too; this bounds a host used directly.
    pub fn with_timeout(base: impl Into<String>, timeout: Duration) -> Result<Self, ToolError> {
        let base = base.into();
        let parsed = Url::parse(&base)
            .map_err(|error| ToolError::new(format!("node url `{base}` is invalid: {error}")))?;
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| ToolError::new(format!("cannot build http client: {error}")))?;
        Ok(Self {
            base: parsed.as_str().trim_end_matches('/').to_owned(),
            client,
        })
    }

    fn entity_url(&self, entity: &str, suffix: Option<&str>) -> Result<Url, ToolError> {
        let mut url = Url::parse(&format!("{}/v1/entities", self.base))
            .map_err(|error| ToolError::new(error.to_string()))?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| ToolError::new("node url cannot take path segments"))?;
            segments.push(entity);
            if let Some(suffix) = suffix {
                segments.push(suffix);
            }
        }
        Ok(url)
    }

    async fn get_json(&self, path: &str) -> Result<Value, ToolError> {
        let url = format!("{}{}", self.base, path);
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        self.decode(response).await
    }

    async fn post_json(&self, path: &str, body: &Value) -> Result<Value, ToolError> {
        let url = format!("{}{}", self.base, path);
        let response = self
            .client
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        self.decode(response).await
    }

    async fn decode(&self, response: reqwest::Response) -> Result<Value, ToolError> {
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| ToolError::new(format!("cannot read node response: {error}")))?;
        if !status.is_success() {
            return Err(ToolError::status(status.as_u16(), text));
        }
        serde_json::from_str(&text)
            .map_err(|error| ToolError::new(format!("node returned non-JSON: {error}: {text}")))
    }
}

#[async_trait]
impl ToolHost for HttpToolHost {
    async fn status(&self) -> Result<Value, ToolError> {
        self.get_json("/v1/status").await
    }

    async fn describe(&self) -> Result<Value, ToolError> {
        self.get_json("/v1/describe").await
    }

    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError> {
        let mut url = Url::parse(&format!("{}/v1/rows", self.base))
            .map_err(|error| ToolError::new(error.to_string()))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("projection", &args.projection);
            if let Some(limit) = args.limit {
                query.append_pair("limit", &limit.to_string());
            }
            if let Some(key) = &args.key {
                query.append_pair("key", &serde_json::to_string(key).unwrap_or_default());
            }
        }
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        let body = self.decode(response).await?;
        Ok(body.get("rows").cloned().unwrap_or(body))
    }

    async fn get(&self, args: GetArgs) -> Result<Value, ToolError> {
        self.get_json(&format!("/v1/entities/{}", args.entity))
            .await
    }

    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError> {
        let body = serde_json::json!({ "schema": args.schema, "args": args.args });
        self.post_json("/v1/entities", &body).await
    }

    async fn call(&self, args: CallArgs) -> Result<Value, ToolError> {
        let body = serde_json::json!({
            "trait": args.trait_id,
            "method": args.method,
            "args": args.args,
        });
        let url = self.entity_url(&args.entity, Some("calls"))?;
        let response = self
            .client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        self.decode(response).await
    }

    async fn plugin(&self, args: PluginArgs) -> Result<Value, ToolError> {
        let body = serde_json::json!({ "source": args.source, "install": args.install });
        self.post_json("/v1/plugins", &body).await
    }
}
