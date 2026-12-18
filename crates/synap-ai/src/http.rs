//! `ToolHost` over the node's HTTP API. This is the reference transport for
//! `synap-eval`; the host's AI panel uses an
//! in-process implementation of the same trait.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::Url;
use serde_json::Value;
use synap_surface::{DraftCommand, ErrorCode};
use synap_tools::{
    AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError, ToolHost,
};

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

    fn url(&self, path: &str, draft: Option<&str>) -> Result<Url, ToolError> {
        let mut url = Url::parse(&format!("{}{}", self.base, path))
            .map_err(|error| ToolError::new(error.to_string()))?;
        if let Some(draft) = draft {
            url.query_pairs_mut().append_pair("draft", draft);
        }
        Ok(url)
    }

    async fn get_json(&self, path: &str) -> Result<Value, ToolError> {
        self.get_url(self.url(path, None)?).await
    }

    async fn get_url(&self, url: Url) -> Result<Value, ToolError> {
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
            // The node's error envelope carries the reason; keep its code and
            // committed flag instead of deriving them from the status.
            if let Ok(body) = serde_json::from_str::<Value>(&text) {
                if let Some(error) = body.get("error") {
                    return Err(ToolError {
                        status: Some(status.as_u16()),
                        code: error["code"].as_str().and_then(ErrorCode::parse),
                        committed: error["committed"].as_bool().unwrap_or(false),
                        message: error["message"].as_str().map(str::to_owned).unwrap_or(text),
                    });
                }
            }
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

    async fn describe_in(&self, draft: Option<&str>) -> Result<Value, ToolError> {
        match draft {
            Some(id) => self.get_url(self.url("/v1/describe", Some(id))?).await,
            None => self.describe().await,
        }
    }

    async fn search(&self, args: synap_tools::SearchArgs) -> Result<Value, ToolError> {
        let mut url = self.url("/v1/search", args.draft.as_deref())?;
        url.query_pairs_mut().append_pair("q", &args.query);
        if let Some(limit) = args.limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
        }
        Ok(self.get_url(url).await?["results"].take())
    }

    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError> {
        if args.window.is_some()
            || args.direction.is_some()
            || args.range.is_some()
            || args.text_prefix.is_some()
        {
            let draft = args.draft.clone();
            let queries = synap_tools::execute::window_query(args)?;
            let body = serde_json::json!({"queries": queries, "draft": draft});
            let out = self.post_json("/v1/read", &body).await?;
            return synap_tools::execute::window_result(out);
        }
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
            if let Some(draft) = &args.draft {
                query.append_pair("draft", draft);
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
        match (&args.entity, &args.entities, &args.expected_heads) {
            (Some(entity), None, None) => {
                let mut url = self.entity_url(entity, None)?;
                if let Some(draft) = &args.draft {
                    url.query_pairs_mut().append_pair("draft", draft);
                }
                self.get_url(url).await
            }
            (None, Some(_), _) => {
                let body = serde_json::to_value(args).map_err(|e| ToolError::new(e.to_string()))?;
                self.post_json("/v1/read/entities", &body).await
            }
            _ => Err(ToolError::status(
                400,
                "provide either entity or entities with optional expected_heads",
            )),
        }
    }

    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError> {
        let body = serde_json::json!({ "schema": args.schema, "args": args.args });
        let url = self.url("/v1/entities", args.draft.as_deref())?;
        let response = self
            .client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        self.decode(response).await
    }

    async fn attach(&self, args: AttachArgs) -> Result<Value, ToolError> {
        let mut body = serde_json::json!({ "trait": args.trait_id, "args": args.args });
        if let Some(schema) = args.schema {
            body["schema"] = Value::String(schema);
        }
        let mut url = self.entity_url(&args.entity, Some("attachments"))?;
        if let Some(draft) = &args.draft {
            url.query_pairs_mut().append_pair("draft", draft);
        }
        let response = self
            .client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        self.decode(response).await
    }

    async fn call(&self, args: CallArgs) -> Result<Value, ToolError> {
        let body = serde_json::json!({
            "trait": args.trait_id,
            "method": args.method,
            "args": args.args,
        });
        let mut url = self.entity_url(&args.entity, Some("calls"))?;
        if let Some(draft) = &args.draft {
            url.query_pairs_mut().append_pair("draft", draft);
        }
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
        let url = self.url("/v1/plugins", args.draft.as_deref())?;
        let response = self
            .client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
        self.decode(response).await
    }

    async fn draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
        match command {
            DraftCommand::Open => self.post_json("/v1/drafts", &serde_json::json!({})).await,
            DraftCommand::List => self.get_json("/v1/drafts").await,
            DraftCommand::Changeset { id, limit } => {
                self.get_url(self.url(&format!("/v1/drafts/{id}?limit={limit}"), None)?)
                    .await
            }
            DraftCommand::Undo { id, n } => {
                self.post_json(
                    &format!("/v1/drafts/{id}/undo"),
                    &serde_json::json!({ "n": n }),
                )
                .await
            }
            DraftCommand::ApplyIfCurrent { id, rebase, root } => {
                self.post_json(
                    &format!("/v1/drafts/{id}/apply"),
                    &serde_json::json!({ "rebase": rebase, "expected_root": root }),
                )
                .await
            }
            DraftCommand::Discard { id } => {
                let url = self.url(&format!("/v1/drafts/{id}"), None)?;
                let response = self
                    .client
                    .delete(url)
                    .send()
                    .await
                    .map_err(|error| ToolError::new(format!("cannot reach node: {error}")))?;
                self.decode(response).await
            }
            DraftCommand::Batch { id, ops } => {
                self.post_json(
                    &format!("/v1/drafts/{id}/batch"),
                    &serde_json::json!({ "ops": ops }),
                )
                .await
            }
        }
    }
}
