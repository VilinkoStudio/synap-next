//! One evaluation session: a bounded agent run whose events stay in memory,
//! plus the read-only tool host used by graded read phases.
//!
//! A session is self-contained: its vault is temporary, its events are
//! returned to the caller, and the harness writes the batch's single flat
//! trace. Nothing is written to disk here.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use synap_ai::agent::{AgentEvent, AgentOutcome};
use synap_ai::model::Usage;
use synap_ai::Agent;
use synap_surface::DraftCommand;
use synap_tools::{
    names, specs, AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError,
    ToolHost, ToolSpec,
};
use tokio::sync::mpsc;

use crate::recall::{SubmissionClient, SUBMIT_TOOL};

/// Events buffered before the collector drains; same depth as the batch run.
const EVENT_CHANNEL: usize = 64;

/// Result of one bounded agent run, with its event trace in memory.
#[derive(Debug, Clone)]
pub(crate) struct SessionRun {
    /// What the run did. Valid on failure too, so metrics survive.
    pub outcome: AgentOutcome,
    /// `None` when the model finished; the failure otherwise.
    pub error: Option<String>,
    /// Everything the run emitted, in order, collected while it ran.
    pub events: Vec<AgentEvent>,
}

impl SessionRun {
    /// True when the wall-clock deadline, not the model, ended the run.
    pub(crate) fn timed_out(&self) -> bool {
        self.error
            .as_deref()
            .is_some_and(|message| message.contains("(timeout_s)"))
    }

    /// Tool results the agent saw as failures.
    pub(crate) fn tool_errors(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, AgentEvent::ToolResult { ok: false, .. }))
            .count()
    }
}

/// Run one prompt under a wall-clock deadline, collecting events in memory.
///
/// Semantics match `batch`: the agent's own model/tool timeouts still apply,
/// and when the outer deadline wins, progress is counted from the events that
/// already arrived instead of reporting zeros that contradict the trace.
pub(crate) async fn run_session(agent: &Agent, prompt: String, timeout: Duration) -> SessionRun {
    let (events_tx, mut events_rx) = mpsc::channel(EVENT_CHANNEL);
    let collector = tokio::spawn(async move {
        let mut collected = Vec::new();
        while let Some(event) = events_rx.recv().await {
            collected.push(event);
        }
        collected
    });
    let result =
        tokio::time::timeout(timeout, agent.run_with_events(prompt, Some(events_tx))).await;
    let events = collector.await.unwrap_or_default();
    match result {
        Ok(run) => SessionRun {
            outcome: run.outcome,
            error: run.error.as_ref().map(ToString::to_string),
            events,
        },
        Err(_) => {
            let (turns, tool_calls) = count_progress(&events);
            SessionRun {
                outcome: AgentOutcome {
                    text: String::new(),
                    turns,
                    tool_calls,
                    usage: Usage::default(),
                },
                error: Some(format!(
                    "run timed out after {}s (timeout_s)",
                    timeout.as_secs()
                )),
                events,
            }
        }
    }
}

/// Turns and tool calls visible in the trace so far. Used when the outer
/// timeout drops the run before `AgentOutcome` exists.
fn count_progress(events: &[AgentEvent]) -> (usize, usize) {
    let turns = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::Turn { .. }))
        .count();
    let tool_calls = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::ToolCall { .. }))
        .count();
    (turns, tool_calls)
}

/// A read-only view of the committed main vault, plus the evaluation-only
/// submit tool.
///
/// The wrapped host may know about drafts and writes; this wrapper refuses
/// both. Only `status`, `describe`, `query` and `get` reach it, `query` and
/// `get` are rejected when they name a draft, and every write tool is a tool
/// error. The submit tool is dispatched to [`SubmissionClient`]; it exists
/// only for this evaluation.
pub(crate) struct RecallHost {
    inner: Arc<dyn ToolHost>,
    submission: SubmissionClient,
}

impl RecallHost {
    /// Wrap a vault host and the endpoint that grades submitted answers.
    pub(crate) fn new(inner: Arc<dyn ToolHost>, submission: SubmissionClient) -> Self {
        Self { inner, submission }
    }

    /// What the model sees: main reads, then the typed submission tool.
    pub(crate) fn tools(&self) -> Vec<ToolSpec> {
        let mut tools: Vec<ToolSpec> = specs()
            .into_iter()
            .filter_map(|mut spec| {
                if !is_read(&spec.name) {
                    return None;
                }
                if let Some(properties) = spec
                    .parameters
                    .get_mut("properties")
                    .and_then(Value::as_object_mut)
                {
                    properties.remove("draft");
                }
                Some(spec)
            })
            .collect();
        tools.push(self.submission.tool_spec());
        tools
    }
}

fn is_read(name: &str) -> bool {
    matches!(
        name,
        names::STATUS | names::DESCRIBE | names::QUERY | names::GET
    )
}

fn read_only(name: &str) -> ToolError {
    ToolError::new(format!(
        "`{name}` is not available in a recall session; only main reads and `{SUBMIT_TOOL}` are allowed"
    ))
}

fn refuse_draft(tool: &str, draft: Option<&str>) -> Result<(), ToolError> {
    match draft {
        None => Ok(()),
        Some(id) => Err(ToolError::new(format!(
            "`{tool}` reads main only in a recall session; draft `{id}` is not available"
        ))),
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: Value, name: &str) -> Result<T, ToolError> {
    serde_json::from_value(args)
        .map_err(|error| ToolError::new(format!("bad arguments for `{name}`: {error}")))
}

fn require_no_args(args: &Value, name: &str) -> Result<(), ToolError> {
    if args.as_object().is_some_and(|map| !map.is_empty()) {
        return Err(ToolError::new(format!("`{name}` takes no arguments")));
    }
    Ok(())
}

#[async_trait]
impl ToolHost for RecallHost {
    async fn status(&self) -> Result<Value, ToolError> {
        self.inner.status().await
    }

    async fn describe(&self) -> Result<Value, ToolError> {
        self.inner.describe().await
    }

    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError> {
        refuse_draft(names::QUERY, args.draft.as_deref())?;
        self.inner.query(args).await
    }

    async fn get(&self, args: GetArgs) -> Result<Value, ToolError> {
        refuse_draft(names::GET, args.draft.as_deref())?;
        // Apply the same UUID shape check to every id, including batch reads.
        for entity in args.entity.iter().chain(args.entities.iter().flatten()) {
            let id = entity.as_bytes();
            if id.len() != 36
                || !id.iter().enumerate().all(|(i, byte)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        *byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                })
            {
                return Err(ToolError::new("`get` expects an entity UUID"));
            }
        }
        self.inner.get(args).await
    }

    async fn construct(&self, _: ConstructArgs) -> Result<Value, ToolError> {
        Err(read_only(names::CONSTRUCT))
    }

    async fn attach(&self, _: AttachArgs) -> Result<Value, ToolError> {
        Err(read_only(names::ATTACH))
    }

    async fn call(&self, _: CallArgs) -> Result<Value, ToolError> {
        Err(read_only(names::CALL))
    }

    async fn plugin(&self, _: PluginArgs) -> Result<Value, ToolError> {
        Err(read_only(names::PLUGIN))
    }

    async fn draft(&self, _: DraftCommand) -> Result<Value, ToolError> {
        Err(read_only(names::DRAFT))
    }

    /// Typed, strict dispatch: only the allowlist is parsed and forwarded.
    /// No call falls through to the wrapped host's own dispatch, so a write
    /// tool can never reach it even if the model invents one.
    async fn dispatch(&self, name: &str, args: Value) -> Result<Value, ToolError> {
        if let Value::String(raw) = &args {
            return Err(ToolError::new(format!(
                "arguments for `{name}` are not valid JSON: {raw}"
            )));
        }
        if !args.is_object() && !args.is_null() {
            return Err(ToolError::new(format!(
                "arguments for `{name}` must be a JSON object"
            )));
        }
        match name {
            names::STATUS => {
                require_no_args(&args, name)?;
                self.status().await
            }
            names::DESCRIBE => {
                require_no_args(&args, name)?;
                self.describe().await
            }
            names::QUERY => self.query(parse(args, name)?).await,
            names::GET => self.get(parse(args, name)?).await,
            SUBMIT_TOOL => {
                if !args.is_object() {
                    return Err(ToolError::new(format!(
                        "arguments for `{name}` must be a JSON object"
                    )));
                }
                self.submission.submit(args).await
            }
            other => Err(read_only(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use synap_ai::model::{ChatModel, ModelError, ModelReply, ModelRequest};
    use synap_ai::AgentConfig;

    use crate::recall::Submission;

    #[derive(Default)]
    struct MockHost {
        seen: Mutex<Vec<(&'static str, Option<String>)>>,
    }

    #[async_trait]
    impl ToolHost for MockHost {
        async fn status(&self) -> Result<Value, ToolError> {
            Ok(serde_json::json!({"ok": true}))
        }

        async fn describe(&self) -> Result<Value, ToolError> {
            Ok(serde_json::json!({"schemas": []}))
        }

        async fn query(&self, args: QueryArgs) -> Result<Value, ToolError> {
            self.seen.lock().unwrap().push(("query", args.draft));
            Ok(serde_json::json!({"rows": []}))
        }

        async fn get(&self, args: GetArgs) -> Result<Value, ToolError> {
            self.seen.lock().unwrap().push(("get", args.draft));
            Ok(serde_json::json!({}))
        }

        async fn construct(&self, _: ConstructArgs) -> Result<Value, ToolError> {
            unreachable!("write tool reached the wrapped host")
        }

        async fn attach(&self, _: AttachArgs) -> Result<Value, ToolError> {
            unreachable!("write tool reached the wrapped host")
        }

        async fn call(&self, _: CallArgs) -> Result<Value, ToolError> {
            unreachable!("write tool reached the wrapped host")
        }

        async fn plugin(&self, _: PluginArgs) -> Result<Value, ToolError> {
            unreachable!("write tool reached the wrapped host")
        }

        async fn draft(&self, _: DraftCommand) -> Result<Value, ToolError> {
            unreachable!("draft tool reached the wrapped host")
        }
    }

    #[tokio::test]
    async fn recall_host_exposes_only_reads_and_refuses_drafts() {
        let submission =
            Submission::start(crate::recall::quiz("memory-recall").expect("registered"))
                .await
                .expect("submission");
        let inner = Arc::new(MockHost::default());
        let host = RecallHost::new(inner.clone(), submission.client());
        let exposed: Vec<_> = host.tools().into_iter().map(|spec| spec.name).collect();
        assert_eq!(
            exposed,
            vec![
                names::STATUS,
                names::DESCRIBE,
                names::QUERY,
                names::GET,
                SUBMIT_TOOL,
            ]
        );
        for name in [names::CONSTRUCT, names::CALL, names::PLUGIN, names::DRAFT] {
            let error = host
                .dispatch(name, serde_json::json!({}))
                .await
                .expect_err("write tool must fail");
            assert!(error.message.contains("not available"), "{}", error.message);
        }
        for (name, args) in [
            (
                names::QUERY,
                serde_json::json!({"projection": "mem", "draft": "d1"}),
            ),
            (
                names::GET,
                serde_json::json!({"entity": "e", "draft": "d1"}),
            ),
        ] {
            let error = host
                .dispatch(name, args)
                .await
                .expect_err("draft read must fail");
            assert!(error.message.contains("main only"), "{}", error.message);
        }

        // Main reads still pass through, with no draft attached.
        host.dispatch(names::QUERY, serde_json::json!({"projection": "mem"}))
            .await
            .expect("query");
        host.dispatch(
            names::GET,
            serde_json::json!({"entity": "01a22187-0c9c-7342-b19d-8dc8958eeecc"}),
        )
        .await
        .expect("get");
        let invalid = host
            .dispatch(names::GET, serde_json::json!({"entity": "not-a-uuid"}))
            .await
            .expect_err("invalid id must not reach the host");
        assert!(invalid.message.contains("entity UUID"));
        let seen = inner.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|(_, draft)| draft.is_none()), "{seen:?}");
    }

    struct Hanging;

    #[async_trait]
    impl ChatModel for Hanging {
        async fn complete(&self, _: ModelRequest) -> Result<ModelReply, ModelError> {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(ModelReply::default())
        }

        fn name(&self) -> &str {
            "hanging"
        }
    }

    struct OneShot;

    #[async_trait]
    impl ChatModel for OneShot {
        async fn complete(&self, _: ModelRequest) -> Result<ModelReply, ModelError> {
            Ok(ModelReply {
                text: Some("ok".to_owned()),
                ..ModelReply::default()
            })
        }

        fn name(&self) -> &str {
            "one-shot"
        }
    }

    #[tokio::test]
    async fn run_session_returns_events_and_no_error_when_the_model_stops() {
        let agent = Agent::new(
            Arc::new(OneShot),
            Arc::new(MockHost::default()),
            AgentConfig::default(),
        );
        let run = run_session(&agent, "question".to_owned(), Duration::from_secs(5)).await;
        assert!(run.error.is_none());
        assert_eq!(run.outcome.text, "ok");
        assert_eq!(run.outcome.turns, 1);
        assert!(!run.timed_out());
        assert_eq!(run.tool_errors(), 0);
        assert!(run
            .events
            .iter()
            .any(|event| matches!(event, AgentEvent::Done { .. })));
    }

    #[tokio::test]
    async fn run_session_reports_the_wall_clock_timeout() {
        let agent = Agent::new(
            Arc::new(Hanging),
            Arc::new(MockHost::default()),
            AgentConfig::default(),
        );
        let run = run_session(&agent, "question".to_owned(), Duration::from_millis(50)).await;
        assert!(run.timed_out(), "{:?}", run.error);
        assert!(run
            .error
            .as_deref()
            .is_some_and(|message| message.contains("(timeout_s)")));
        assert_eq!(run.outcome.turns, 1);
        assert_eq!(run.outcome.tool_calls, 0);
        assert!(run
            .events
            .iter()
            .any(|event| matches!(event, AgentEvent::Turn { turn: 1 })));
    }
}
