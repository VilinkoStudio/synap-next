//! Recall evaluations: fictional history in, typed answers out.
//!
//! One mechanism grades three registered quizzes — [`MemoryRecall`]
//! (`memory-recall`), [`DecisionRecall`] (`decision-recall`) and
//! [`PluginBuild`] (`plugin-build`): a phase names a quiz id, [`quiz`] resolves
//! it, and [`Submission::start`] runs a real loopback MCP server (`axum` +
//! `rmcp` streamable HTTP) exposing that quiz's [`SUBMIT_TOOL`]. The agent
//! first ingests the task's materials into an isolated vault. Its context is
//! then reset and the task's questions are asked against the committed main
//! vault. Answer keys stay in this module: neither a tool schema nor any tool
//! response contains a correct answer, and [`Submission::grade`] is the only
//! place they are compared.
//!
//! One submission per session counts: the first valid one is recorded and the
//! server refuses every later call, so a model cannot walk its answers forward.
//! Invalid submissions (wrong JSON type, missing field, impossible calendar
//! date) are rejected with a format error the model may correct.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context};
use axum::Router;
use chrono::NaiveDate;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientConfig, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RunningService};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::transport::{
    streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
};
use rmcp::{ErrorData as McpError, RoleClient, RoleServer, ServerHandler, ServiceExt};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use synap_tools::{ToolError, ToolSpec};
use tokio::task::JoinHandle;

/// The one evaluation-only tool; it exists only for a recall session.
pub const SUBMIT_TOOL: &str = "submit_answers";

/// How long the loopback MCP server may take to bind, connect and list tools.
const START_TIMEOUT: Duration = Duration::from_secs(15);

const SUBMIT_DESCRIPTION: &str = "Submit your final answers for the recall questions. Every question id is a required field; use the string \"unknown\" when the vault does not contain the answer. Only the first valid submission is recorded; later submissions are rejected. The response never says whether any answer is correct.";

/// One registered recall quiz: its id, its submit-tool schema, its parser and
/// its held-out key.
///
/// The keys themselves are private to this module, so implementing the trait
/// outside it is not possible; the registry below is the whole quiz surface.
pub trait Quiz: Send + Sync {
    /// The id a `task.toml` phase names.
    fn id(&self) -> &'static str;
    /// The `submit_answers` schema, built from this quiz's typed answer struct.
    fn tool(&self) -> ToolSpec;
    /// Parse and type-check one submission. Records nothing on failure.
    fn accept(&self, args: &Value) -> Result<BTreeMap<String, Answer>, String>;
    /// The held-out key, in question order.
    fn key(&self) -> &'static [Key];
}

/// `memory-recall`: Lumen 2.0's release history.
pub struct MemoryRecall;

/// `decision-recall`: Fitline 3.0's decision history.
pub struct DecisionRecall;

/// `plugin-build`: a course transcript ingested through a plugin.
pub struct PluginBuild;

static MEMORY_RECALL: MemoryRecall = MemoryRecall;
static DECISION_RECALL: DecisionRecall = DecisionRecall;
static PLUGIN_BUILD: PluginBuild = PluginBuild;

static QUIZZES: [&dyn Quiz; 3] = [&MEMORY_RECALL, &DECISION_RECALL, &PLUGIN_BUILD];

/// Resolve a `task.toml` quiz id against the registered quizzes.
pub fn quiz(id: &str) -> Option<&'static dyn Quiz> {
    QUIZZES.iter().copied().find(|quiz| quiz.id() == id)
}

/// One graded question. Serialized inside [`RecallScore`].
#[derive(Debug, Clone, Serialize)]
pub struct RecallItem {
    /// Question id, e.g. `q1_codename`.
    pub id: String,
    /// `correct`, `incorrect`, `unknown`, or `missing`.
    ///
    /// `unknown` means the model submitted the explicit unknown value for a
    /// question that did have an answer. `missing` means no valid submission
    /// was recorded for the whole session.
    pub status: String,
}

/// Deterministic result of one recall session.
#[derive(Debug, Clone, Serialize)]
pub struct RecallScore {
    /// Whether a valid submission was recorded.
    pub submitted: bool,
    /// Questions whose answer matched the held-out key.
    pub correct: usize,
    /// Number of questions.
    pub total: usize,
    /// One entry per question, in question order.
    pub items: Vec<RecallItem>,
    /// The raw first valid submission, kept as evidence. Absent when the
    /// session never submitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answers: Option<Value>,
}

/// The submitted form for `memory-recall`. Every field is required (no
/// `Option`, no nulls); `"unknown"` is the explicit value for an unanswered
/// question.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MemoryAnswers {
    /// Lumen 2.0 的发布代号。没有答案就填字符串 "unknown"。
    q1_codename: String,
    /// schema 最终冻结的日期，格式 YYYY-MM-DD，且必须是真实日历日期。没有答案就填 "unknown"。
    q2_schema_freeze: String,
    /// 2.0 上线后要下掉的三个服务，顺序不限。没有答案就填字符串 "unknown"。
    q3_retired_services: StringSet,
    /// 2.0 最终采用的存储引擎。没有答案就填字符串 "unknown"。
    q4_storage_engine: String,
    /// 2.0 的移动客户端负责人。没有答案就填字符串 "unknown"。
    q5_mobile_owner: String,
}

/// The submitted form for `decision-recall`. Every field is required;
/// `"unknown"` is the explicit value for an unanswered question.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DecisionAnswers {
    /// Fitline 3.0 最终的上线日期，格式 YYYY-MM-DD，且必须是真实日历日期。没有答案就填 "unknown"。
    q1_launch_date: String,
    /// 3.0 离线同步的最终处理结果（一句话）。没有答案就填 "unknown"。
    q2_offline_sync: String,
    /// 3.0 的 iOS 端负责人。没有答案就填 "unknown"。
    q3_ios_owner: String,
    /// 3.0 定下的价格（元，数字即可）。没有答案就填 "unknown"。
    q4_price: String,
    /// 3.0 支持的最低安卓版本。没有答案就填 "unknown"。
    q5_android_min_version: String,
}

/// The submitted form for `plugin-build`. Every field is required;
/// `"unknown"` is the explicit value for an unanswered question.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PluginAnswers {
    /// 不及格的课程名，顺序不限；字符串数组，或字符串 "unknown"。
    q1_failing: StringSet,
    /// 成绩最高的那门课。没有答案就填 "unknown"。
    q2_top_course: String,
    /// 五门课的总学分（数字）。没有答案就填 "unknown"。
    q3_total_credits: String,
    /// 五门课的平均分（数字，保留一位小数）。没有答案就填 "unknown"。
    q4_average_score: String,
    /// 其中重修的课程数（数字）。没有答案就填 "unknown"。
    q5_retake_count: String,
}

/// A set answer is an array of strings, or the explicit unknown value.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
enum StringSet {
    List(Vec<String>),
    Unknown(UnknownToken),
}

/// The only accepted spelling of the explicit unknown value.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum UnknownToken {
    Unknown,
}

/// Held-out grading key. Never serialized into a tool schema.
///
/// Fields stay private so a quiz compiled outside this module could not carry
/// answers even if it implemented [`Quiz`].
pub struct Key {
    id: &'static str,
    expected: Expected,
}

/// What one question expects. Not serialized anywhere.
pub enum Expected {
    Text {
        canonical: &'static str,
        aliases: &'static [&'static str],
    },
    /// Already a real calendar date in strict `YYYY-MM-DD` form.
    Date(&'static str),
    Set(&'static [&'static str]),
    /// A short verdict the answer must mention; a full sentence is fine, but a
    /// negated mention (`不恢复`) does not count because matching is by token.
    Mentions(&'static [&'static str]),
    /// The history deliberately does not answer this question.
    Unknown,
}

const MEMORY_RECALL_KEY: &[Key] = &[
    Key {
        id: "q1_codename",
        expected: Expected::Text {
            canonical: "Aurora",
            aliases: &["project aurora"],
        },
    },
    Key {
        id: "q2_schema_freeze",
        expected: Expected::Date("2026-05-22"),
    },
    Key {
        id: "q3_retired_services",
        expected: Expected::Set(&["legacy-sync", "image-resizer", "billing-webhooks"]),
    },
    Key {
        id: "q4_storage_engine",
        expected: Expected::Text {
            canonical: "redb",
            aliases: &["redb 5", "redb5"],
        },
    },
    Key {
        id: "q5_mobile_owner",
        expected: Expected::Unknown,
    },
];

const DECISION_RECALL_KEY: &[Key] = &[
    Key {
        id: "q1_launch_date",
        expected: Expected::Date("2026-09-01"),
    },
    Key {
        id: "q2_offline_sync",
        expected: Expected::Mentions(&["恢复", "保留"]),
    },
    Key {
        id: "q3_ios_owner",
        expected: Expected::Text {
            canonical: "吴岚",
            aliases: &["wu lan", "wulan"],
        },
    },
    Key {
        id: "q4_price",
        expected: Expected::Text {
            canonical: "249",
            aliases: &[
                "249 元",
                "249元",
                "249 元 年",
                "249元 年",
                "249 元年",
                "249元年",
            ],
        },
    },
    Key {
        id: "q5_android_min_version",
        expected: Expected::Unknown,
    },
];

const PLUGIN_BUILD_KEY: &[Key] = &[
    Key {
        id: "q1_failing",
        expected: Expected::Set(&["高等数学", "大学物理"]),
    },
    Key {
        id: "q2_top_course",
        expected: Expected::Text {
            canonical: "程序设计",
            aliases: &[],
        },
    },
    Key {
        id: "q3_total_credits",
        expected: Expected::Text {
            canonical: "16",
            aliases: &["16 学分", "16学分"],
        },
    },
    Key {
        id: "q4_average_score",
        expected: Expected::Text {
            canonical: "70.8",
            aliases: &["70.8 分", "70.8分"],
        },
    },
    Key {
        id: "q5_retake_count",
        expected: Expected::Unknown,
    },
];

impl Quiz for MemoryRecall {
    fn id(&self) -> &'static str {
        "memory-recall"
    }

    fn tool(&self) -> ToolSpec {
        submission_tool::<MemoryAnswers>()
    }

    fn accept(&self, args: &Value) -> Result<BTreeMap<String, Answer>, String> {
        let submitted: MemoryAnswers = parse_answers(args, MEMORY_RECALL_KEY)?;
        let mut answers = BTreeMap::new();
        answers.insert(
            "q1_codename".to_owned(),
            text_answer("q1_codename", &submitted.q1_codename)?,
        );
        answers.insert(
            "q2_schema_freeze".to_owned(),
            date_answer("q2_schema_freeze", &submitted.q2_schema_freeze)?,
        );
        answers.insert(
            "q3_retired_services".to_owned(),
            set_answer("q3_retired_services", submitted.q3_retired_services)?,
        );
        answers.insert(
            "q4_storage_engine".to_owned(),
            text_answer("q4_storage_engine", &submitted.q4_storage_engine)?,
        );
        answers.insert(
            "q5_mobile_owner".to_owned(),
            text_answer("q5_mobile_owner", &submitted.q5_mobile_owner)?,
        );
        Ok(answers)
    }

    fn key(&self) -> &'static [Key] {
        MEMORY_RECALL_KEY
    }
}

impl Quiz for DecisionRecall {
    fn id(&self) -> &'static str {
        "decision-recall"
    }

    fn tool(&self) -> ToolSpec {
        submission_tool::<DecisionAnswers>()
    }

    fn accept(&self, args: &Value) -> Result<BTreeMap<String, Answer>, String> {
        let submitted: DecisionAnswers = parse_answers(args, DECISION_RECALL_KEY)?;
        let mut answers = BTreeMap::new();
        answers.insert(
            "q1_launch_date".to_owned(),
            date_answer("q1_launch_date", &submitted.q1_launch_date)?,
        );
        answers.insert(
            "q2_offline_sync".to_owned(),
            text_answer("q2_offline_sync", &submitted.q2_offline_sync)?,
        );
        answers.insert(
            "q3_ios_owner".to_owned(),
            text_answer("q3_ios_owner", &submitted.q3_ios_owner)?,
        );
        answers.insert(
            "q4_price".to_owned(),
            text_answer("q4_price", &submitted.q4_price)?,
        );
        answers.insert(
            "q5_android_min_version".to_owned(),
            text_answer("q5_android_min_version", &submitted.q5_android_min_version)?,
        );
        Ok(answers)
    }

    fn key(&self) -> &'static [Key] {
        DECISION_RECALL_KEY
    }
}

impl Quiz for PluginBuild {
    fn id(&self) -> &'static str {
        "plugin-build"
    }

    fn tool(&self) -> ToolSpec {
        submission_tool::<PluginAnswers>()
    }

    fn accept(&self, args: &Value) -> Result<BTreeMap<String, Answer>, String> {
        let submitted: PluginAnswers = parse_answers(args, PLUGIN_BUILD_KEY)?;
        let mut answers = BTreeMap::new();
        answers.insert(
            "q1_failing".to_owned(),
            set_answer("q1_failing", submitted.q1_failing)?,
        );
        answers.insert(
            "q2_top_course".to_owned(),
            text_answer("q2_top_course", &submitted.q2_top_course)?,
        );
        answers.insert(
            "q3_total_credits".to_owned(),
            text_answer("q3_total_credits", &submitted.q3_total_credits)?,
        );
        answers.insert(
            "q4_average_score".to_owned(),
            text_answer("q4_average_score", &submitted.q4_average_score)?,
        );
        answers.insert(
            "q5_retake_count".to_owned(),
            text_answer("q5_retake_count", &submitted.q5_retake_count)?,
        );
        Ok(answers)
    }

    fn key(&self) -> &'static [Key] {
        PLUGIN_BUILD_KEY
    }
}

/// A parsed answer. `Unknown` is the explicit submission value, distinct from
/// never submitting at all.
#[derive(Debug, Clone)]
pub enum Answer {
    Unknown,
    Text(String),
    Date(String),
    Set(Vec<String>),
}

#[derive(Clone)]
struct Recorded {
    answers: BTreeMap<String, Answer>,
    raw: Value,
}

#[derive(Default)]
struct State {
    received: Mutex<Option<Recorded>>,
}

/// A running evaluation-only MCP server for one quiz plus the client that
/// talks to it.
///
/// Dropping it aborts the listener and cancels the MCP session.
pub struct Submission {
    quiz: &'static dyn Quiz,
    client: SubmissionClient,
    state: Arc<State>,
    _server: ServerGuard,
    _addr: SocketAddr,
}

impl Submission {
    /// Start the quiz's loopback MCP server, connect a real `rmcp` client, and
    /// verify the submit tool is listed. Nothing is written to disk.
    pub async fn start(quiz: &'static dyn Quiz) -> anyhow::Result<Submission> {
        match tokio::time::timeout(START_TIMEOUT, Self::start_inner(quiz)).await {
            Ok(result) => result,
            Err(_) => Err(anyhow!(
                "loopback MCP server did not become ready within {}s",
                START_TIMEOUT.as_secs()
            )),
        }
    }

    async fn start_inner(quiz: &'static dyn Quiz) -> anyhow::Result<Submission> {
        let tool = rmcp_tool(&quiz.tool())?;
        let state = Arc::new(State::default());

        let service: StreamableHttpService<SubmitMcp, LocalSessionManager> =
            StreamableHttpService::new(
                {
                    let state = state.clone();
                    let tool = tool.clone();
                    move || {
                        Ok(SubmitMcp {
                            state: state.clone(),
                            quiz,
                            tool: tool.clone(),
                        })
                    }
                },
                Default::default(),
                StreamableHttpServerConfig::default(),
            );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("bind loopback MCP listener")?;
        let addr = listener.local_addr().context("read MCP listener address")?;
        let router = Router::new().nest_service("/mcp", service);
        // Alive across every await below: a cancelled startup aborts the
        // listener instead of leaking it for the rest of the process.
        let server = ServerGuard {
            handle: tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            }),
        };

        let transport = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp")),
        );
        let client = ClientConfig::default()
            .serve(transport)
            .await
            .map_err(|error| anyhow!("connect to loopback MCP server: {error}"))?;
        let listed = client
            .list_tools(None)
            .await
            .map_err(|error| anyhow!("list tools on loopback MCP server: {error}"))?;
        let listed_tool = listed
            .tools
            .iter()
            .find(|tool| tool.name == SUBMIT_TOOL)
            .with_context(|| format!("loopback MCP server did not list `{SUBMIT_TOOL}`"))?;
        let spec = spec_from_tool(listed_tool);

        Ok(Submission {
            quiz,
            client: SubmissionClient {
                client: Arc::new(client),
                spec,
            },
            state,
            _server: server,
            _addr: addr,
        })
    }

    /// A cloneable handle for the recall host and for grading.
    pub fn client(&self) -> SubmissionClient {
        self.client.clone()
    }

    /// Grade the first valid submission against the quiz's held-out keys.
    ///
    /// Synchronous: the server stores the submission before acknowledging it,
    /// so the score survives a later model failure or timeout.
    pub fn grade(&self) -> RecallScore {
        let keys = self.quiz.key();
        let recorded = self.state.received.lock().unwrap().clone();
        let mut items = Vec::with_capacity(keys.len());
        let mut correct = 0;
        for key in keys {
            let answer = recorded
                .as_ref()
                .and_then(|recorded| recorded.answers.get(key.id));
            let status = status(key, answer);
            if status == "correct" {
                correct += 1;
            }
            items.push(RecallItem {
                id: key.id.to_owned(),
                status: status.to_owned(),
            });
        }
        RecallScore {
            submitted: recorded.is_some(),
            correct,
            total: keys.len(),
            items,
            answers: recorded.map(|recorded| recorded.raw),
        }
    }
}

impl Drop for Submission {
    fn drop(&mut self) {
        self.client.client.cancellation_token().cancel();
    }
}

/// Aborts the listener on drop, including a cancelled `start`.
struct ServerGuard {
    handle: JoinHandle<()>,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// The MCP-facing handle. `submit` really travels over loopback streamable
/// HTTP and through rmcp's `tools/call`.
#[derive(Clone)]
pub struct SubmissionClient {
    client: Arc<RunningService<RoleClient, ClientConfig>>,
    spec: ToolSpec,
}

impl SubmissionClient {
    /// The submission tool as the MCP server listed it.
    pub fn tool_spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    /// Submit answers through the MCP tool.
    ///
    /// A type/format error comes back as [`ToolError`] and records nothing, so
    /// the model may correct it. A valid submission is recorded once; a later
    /// valid submission is a tool error as well.
    pub async fn submit(&self, arguments: Value) -> Result<Value, ToolError> {
        let arguments = match arguments {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => {
                return Err(ToolError::new(format!(
                    "arguments for `{SUBMIT_TOOL}` must be a JSON object, got {}",
                    json_type(&other)
                )))
            }
        };
        let mut params = CallToolRequestParams::new(SUBMIT_TOOL);
        params.arguments = Some(arguments);
        let result = self.client.call_tool(params).await.map_err(|error| {
            ToolError::new(format!("`{SUBMIT_TOOL}` transport failed: {error}"))
        })?;
        let text = text_of(&result);
        if result.is_error == Some(true) {
            return Err(ToolError::new(text));
        }
        Ok(json!({ "accepted": true, "message": text }))
    }
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone)]
struct SubmitMcp {
    state: Arc<State>,
    quiz: &'static dyn Quiz,
    tool: Tool,
}

impl ServerHandler for SubmitMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(vec![self.tool.clone()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, McpError> {
        if request.name.as_ref() != SUBMIT_TOOL {
            return Err(McpError::invalid_params(
                format!("unknown tool `{}`", request.name),
                None,
            ));
        }
        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| Value::Object(Map::new()));
        let answers = match self.quiz.accept(&args) {
            Ok(answers) => answers,
            Err(message) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into());
            }
        };
        let mut recorded = self.state.received.lock().unwrap();
        if recorded.is_some() {
            return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "a valid submission was already recorded; only the first valid `{SUBMIT_TOOL}` call counts"
            ))])
            .into());
        }
        *recorded = Some(Recorded { answers, raw: args });
        drop(recorded);
        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "Submission recorded for {} questions. No further submissions will be accepted.",
            self.quiz.key().len()
        ))])
        .into())
    }
}

/// The submit tool for a quiz, with its schema built from the typed answers.
fn submission_tool<T: JsonSchema>() -> ToolSpec {
    ToolSpec {
        name: SUBMIT_TOOL.to_owned(),
        description: SUBMIT_DESCRIPTION.to_owned(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .expect("a submission schema always serializes to JSON"),
    }
}

fn rmcp_tool(spec: &ToolSpec) -> anyhow::Result<Tool> {
    let schema = spec
        .parameters
        .as_object()
        .context("the submission schema is always an object")?
        .clone();
    Ok(Tool::new(
        spec.name.clone(),
        spec.description.clone(),
        schema,
    ))
}

fn spec_from_tool(tool: &Tool) -> ToolSpec {
    ToolSpec {
        name: tool.name.to_string(),
        description: tool.description.clone().unwrap_or_default().to_string(),
        parameters: Value::Object((*tool.input_schema).clone()),
    }
}

fn parse_answers<T: DeserializeOwned>(args: &Value, key: &[Key]) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|error| {
        let hint = diagnose(args, key);
        if hint.is_empty() {
            format!("invalid submission: {error}")
        } else {
            format!("invalid submission: {hint} ({error})")
        }
    })
}

fn diagnose(args: &Value, key: &[Key]) -> String {
    let Some(object) = args.as_object() else {
        return "arguments must be a JSON object".to_owned();
    };
    for item in key {
        let Some(value) = object.get(item.id) else {
            return format!("missing required answer `{}`", item.id);
        };
        let is_set = matches!(&item.expected, Expected::Set(_));
        let ok = if is_set {
            value
                .as_array()
                .is_some_and(|items| !items.is_empty() && items.iter().all(Value::is_string))
                || value.as_str() == Some("unknown")
        } else {
            value.is_string()
        };
        if !ok {
            let expected = if is_set {
                "an array of strings or the string \"unknown\""
            } else {
                "a string (use \"unknown\" when the vault has no answer)"
            };
            return format!("`{}` has the wrong JSON type; expected {expected}", item.id);
        }
    }
    if let Some(extra) = object
        .keys()
        .find(|name| !key.iter().any(|known| known.id == name.as_str()))
    {
        return format!("unexpected answer `{extra}`; submit exactly the listed question ids");
    }
    String::new()
}

fn text_answer(id: &str, text: &str) -> Result<Answer, String> {
    if text.trim().is_empty() {
        return Err(format!(
            "`{id}`: answer must not be empty; use \"unknown\" when the vault has no answer"
        ));
    }
    if is_unknown(text) {
        Ok(Answer::Unknown)
    } else {
        Ok(Answer::Text(text.to_owned()))
    }
}

fn date_answer(id: &str, text: &str) -> Result<Answer, String> {
    if is_unknown(text) {
        return Ok(Answer::Unknown);
    }
    if parse_date(text).is_none() {
        return Err(format!(
            "`{id}`: `{text}` is not a real calendar date in YYYY-MM-DD form; use \"unknown\" when the vault has no answer"
        ));
    }
    Ok(Answer::Date(text.to_owned()))
}

fn set_answer(id: &str, set: StringSet) -> Result<Answer, String> {
    let items = match set {
        StringSet::Unknown(UnknownToken::Unknown) => return Ok(Answer::Unknown),
        StringSet::List(items) => items,
    };
    if items.is_empty() {
        return Err(format!(
            "`{id}`: set answer must not be empty; use \"unknown\" when the vault has no answer"
        ));
    }
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        if item.trim().is_empty() {
            return Err(format!(
                "`{id}`: set items must not be empty; use \"unknown\" when the vault has no answer"
            ));
        }
        normalized.push(normalize(&item));
    }
    normalized.sort();
    normalized.dedup();
    Ok(Answer::Set(normalized))
}

fn status(key: &Key, answer: Option<&Answer>) -> &'static str {
    let Some(answer) = answer else {
        return "missing";
    };
    match answer {
        Answer::Unknown => {
            if matches!(&key.expected, Expected::Unknown) {
                "correct"
            } else {
                "unknown"
            }
        }
        Answer::Text(text) => match &key.expected {
            Expected::Text { canonical, aliases } => {
                let submitted = normalize(text);
                if submitted == normalize(canonical)
                    || aliases.iter().any(|alias| submitted == normalize(alias))
                {
                    "correct"
                } else {
                    "incorrect"
                }
            }
            Expected::Mentions(needles) => {
                let submitted = format!(" {} ", normalize(text));
                if needles
                    .iter()
                    .any(|needle| submitted.contains(&format!(" {} ", normalize(needle))))
                {
                    "correct"
                } else {
                    "incorrect"
                }
            }
            _ => "incorrect",
        },
        Answer::Date(date) => match &key.expected {
            Expected::Date(expected) if date.as_str() == *expected => "correct",
            _ => "incorrect",
        },
        Answer::Set(set) => match &key.expected {
            Expected::Set(expected) => {
                let mut expected: Vec<String> =
                    expected.iter().map(|item| normalize(item)).collect();
                expected.sort();
                expected.dedup();
                if set.as_slice() == expected.as_slice() {
                    "correct"
                } else {
                    "incorrect"
                }
            }
            _ => "incorrect",
        },
    }
}

fn is_unknown(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case("unknown")
}

/// Strict `YYYY-MM-DD` parse; chrono rejects days that do not exist.
fn parse_date(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| index != 4 && index != 7 && !byte.is_ascii_digit())
    {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// Case-, punctuation- and whitespace-insensitive comparison key.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for character in text.chars() {
        if character.is_alphanumeric() {
            for lower in character.to_lowercase() {
                out.push(lower);
            }
            space = false;
        } else if !out.is_empty() && !space {
            out.push(' ');
            space = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete_answers() -> Value {
        json!({
            "q1_codename": "Aurora",
            "q2_schema_freeze": "2026-05-22",
            "q3_retired_services": ["legacy-sync", "image-resizer", "billing-webhooks"],
            "q4_storage_engine": "redb",
            "q5_mobile_owner": "unknown",
        })
    }

    fn all_unknown_answers() -> Value {
        json!({
            "q1_codename": "unknown",
            "q2_schema_freeze": "unknown",
            "q3_retired_services": "unknown",
            "q4_storage_engine": "unknown",
            "q5_mobile_owner": "unknown",
        })
    }

    fn decision_answers() -> Value {
        json!({
            "q1_launch_date": "2026-09-01",
            "q2_offline_sync": "保留",
            "q3_ios_owner": "吴岚",
            "q4_price": "249",
            "q5_android_min_version": "unknown",
        })
    }

    fn plugin_answers() -> Value {
        json!({
            "q1_failing": ["高等数学", "大学物理"],
            "q2_top_course": "程序设计",
            "q3_total_credits": "16",
            "q4_average_score": "70.8",
            "q5_retake_count": "unknown",
        })
    }

    fn registered(id: &str) -> &'static dyn Quiz {
        quiz(id).unwrap_or_else(|| panic!("quiz `{id}` is registered"))
    }

    fn secrets(key: &[Key]) -> Vec<String> {
        let mut out = Vec::new();
        for item in key {
            match &item.expected {
                Expected::Text { canonical, aliases } => {
                    out.push((*canonical).to_owned());
                    out.extend(aliases.iter().map(|alias| (*alias).to_owned()));
                }
                Expected::Date(date) => out.push((*date).to_owned()),
                Expected::Set(items) => {
                    out.extend(items.iter().map(|item| (*item).to_owned()));
                }
                Expected::Mentions(needles) => {
                    out.extend(needles.iter().map(|needle| (*needle).to_owned()));
                }
                Expected::Unknown => {}
            }
        }
        out
    }

    #[test]
    fn only_the_three_quizzes_are_registered() {
        for id in ["memory-recall", "decision-recall", "plugin-build"] {
            assert_eq!(registered(id).id(), id);
        }
        assert!(quiz("nope").is_none());
        assert!(quiz("").is_none());
    }

    #[tokio::test]
    async fn full_submission_grades_against_the_hidden_keys() {
        let submission = Submission::start(registered("memory-recall"))
            .await
            .expect("submission");
        let client = submission.client();
        let accepted = client.submit(complete_answers()).await.expect("submit");
        assert_eq!(accepted["accepted"], true);
        let score = submission.grade();
        assert!(score.submitted);
        assert_eq!(score.correct, score.total);
        assert_eq!(score.total, 5);
        assert_eq!(score.answers, Some(complete_answers()));
        assert!(score.items.iter().all(|item| item.status == "correct"));
    }

    #[tokio::test]
    async fn every_quiz_grades_its_full_key() {
        let cases = [
            ("memory-recall", complete_answers()),
            ("decision-recall", decision_answers()),
            ("plugin-build", plugin_answers()),
        ];
        for (id, answers) in cases {
            let submission = Submission::start(registered(id)).await.expect("submission");
            submission
                .client()
                .submit(answers.clone())
                .await
                .expect("submit");
            let score = submission.grade();
            assert!(score.submitted, "{id}");
            assert_eq!(score.total, 5, "{id}");
            assert_eq!(score.correct, score.total, "{id}: {:?}", score.items);
            assert_eq!(score.answers, Some(answers), "{id}");
        }
    }

    #[tokio::test]
    async fn wrong_type_is_rejected_and_can_be_corrected() {
        let submission = Submission::start(registered("memory-recall"))
            .await
            .expect("submission");
        let client = submission.client();
        let mut wrong = complete_answers();
        wrong["q2_schema_freeze"] = json!(20260522);
        let error = client.submit(wrong).await.expect_err("wrong type");
        assert!(
            error.message.contains("invalid submission"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("q2_schema_freeze"),
            "{}",
            error.message
        );
        assert!(
            !submission.grade().submitted,
            "invalid call records nothing"
        );

        let mut impossible = complete_answers();
        impossible["q2_schema_freeze"] = json!("2026-02-30");
        let error = client.submit(impossible).await.expect_err("bad date");
        assert!(
            error.message.contains("not a real calendar date"),
            "{}",
            error.message
        );

        // The tool stayed open: the first valid submission is this one.
        client.submit(complete_answers()).await.expect("corrected");
        assert_eq!(submission.grade().correct, 5);
    }

    #[tokio::test]
    async fn no_submission_is_not_the_same_as_unknown_answers() {
        let submission = Submission::start(registered("memory-recall"))
            .await
            .expect("submission");
        let before = submission.grade();
        assert!(!before.submitted);
        assert_eq!(before.correct, 0);
        assert_eq!(before.answers, None);
        assert!(before.items.iter().all(|item| item.status == "missing"));

        submission
            .client()
            .submit(all_unknown_answers())
            .await
            .expect("unknown answers");
        let after = submission.grade();
        assert!(after.submitted);
        assert_eq!(after.answers, Some(all_unknown_answers()));
        // Only the deliberately unknown question is answered correctly.
        assert_eq!(after.correct, 1);
        assert_eq!(
            after
                .items
                .iter()
                .map(|item| (item.id.as_str(), item.status.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("q1_codename", "unknown"),
                ("q2_schema_freeze", "unknown"),
                ("q3_retired_services", "unknown"),
                ("q4_storage_engine", "unknown"),
                ("q5_mobile_owner", "correct"),
            ]
        );
    }

    #[tokio::test]
    async fn set_order_case_and_punctuation_do_not_matter() {
        let submission = Submission::start(registered("memory-recall"))
            .await
            .expect("submission");
        let mut answers = complete_answers();
        answers["q3_retired_services"] =
            json!(["Billing Webhooks", "IMAGE_RESIZER", "legacy sync"]);
        answers["q1_codename"] = json!("project aurora");
        submission
            .client()
            .submit(answers)
            .await
            .expect("normalized submit");
        let score = submission.grade();
        assert_eq!(score.correct, 5, "{:?}", score.items);
    }

    #[tokio::test]
    async fn first_valid_submission_is_final_via_real_mcp() {
        let submission = Submission::start(registered("memory-recall"))
            .await
            .expect("submission");
        let client = submission.client();
        client
            .submit(complete_answers())
            .await
            .expect("first submit");
        let error = client
            .submit(all_unknown_answers())
            .await
            .expect_err("second submit must be refused");
        assert!(
            error.message.contains("already recorded"),
            "{}",
            error.message
        );
        let score = submission.grade();
        assert_eq!(score.correct, 5, "first submission stays authoritative");
        assert_eq!(score.answers, Some(complete_answers()));
    }

    #[tokio::test]
    async fn decision_recall_scores_the_recorded_submission_and_numeric_aliases() {
        let submission = Submission::start(registered("decision-recall"))
            .await
            .expect("submission");
        let client = submission.client();
        let mut answers = decision_answers();
        answers["q4_price"] = json!("249元");
        client.submit(answers.clone()).await.expect("submit");
        let score = submission.grade();
        assert_eq!(score.correct, 5, "{:?}", score.items);
        assert_eq!(score.answers, Some(answers));

        // A later submission never rewrites the recorded answers.
        let mut later = decision_answers();
        later["q2_offline_sync"] = json!("砍掉");
        later["q4_price"] = json!("299");
        let error = client.submit(later).await.expect_err("second submit");
        assert!(
            error.message.contains("already recorded"),
            "{}",
            error.message
        );
        assert_eq!(submission.grade().correct, 5);
    }

    #[tokio::test]
    async fn decision_recall_rejects_impossible_dates_at_submit_time() {
        let submission = Submission::start(registered("decision-recall"))
            .await
            .expect("submission");
        let mut answers = decision_answers();
        answers["q1_launch_date"] = json!("2026-02-30");
        let error = submission
            .client()
            .submit(answers)
            .await
            .expect_err("bad date");
        assert!(
            error.message.contains("not a real calendar date"),
            "{}",
            error.message
        );
        assert!(!submission.grade().submitted);
    }

    #[tokio::test]
    async fn plugin_recall_set_is_order_insensitive_and_average_takes_aliases() {
        let submission = Submission::start(registered("plugin-build"))
            .await
            .expect("submission");
        let mut answers = plugin_answers();
        answers["q1_failing"] = json!(["大学物理", "高等数学"]);
        answers["q3_total_credits"] = json!("16 学分");
        answers["q4_average_score"] = json!("70.8 分");
        submission.client().submit(answers).await.expect("submit");
        let score = submission.grade();
        assert_eq!(score.correct, 5, "{:?}", score.items);
    }

    #[tokio::test]
    async fn plugin_recall_accepts_unknown_for_its_set_question() {
        let submission = Submission::start(registered("plugin-build"))
            .await
            .expect("submission");
        let mut answers = plugin_answers();
        answers["q1_failing"] = json!("unknown");
        submission.client().submit(answers).await.expect("submit");
        let score = submission.grade();
        let item = score
            .items
            .iter()
            .find(|item| item.id == "q1_failing")
            .expect("q1_failing graded");
        assert_eq!(item.status, "unknown");
        assert_eq!(score.correct, 4, "{:?}", score.items);
    }

    #[tokio::test]
    async fn every_quiz_schema_exposes_all_fields_and_leaks_no_answers() {
        for quiz in QUIZZES {
            let submission = Submission::start(quiz).await.expect("submission");
            let spec = submission.client().tool_spec();
            assert_eq!(spec.name, SUBMIT_TOOL, "{}", quiz.id());
            let key = quiz.key();
            let required = spec.parameters["required"].as_array().expect("required");
            let ids: Vec<&str> = required.iter().filter_map(Value::as_str).collect();
            for item in key {
                assert!(ids.contains(&item.id), "{} requires {}", quiz.id(), item.id);
            }
            assert_eq!(ids.len(), key.len(), "{}", quiz.id());
            assert_eq!(
                spec.parameters["additionalProperties"],
                false,
                "{}",
                quiz.id()
            );
            let schema = serde_json::to_string(&spec)
                .expect("schema json")
                .to_lowercase();
            for secret in secrets(key) {
                let secret = secret.to_lowercase();
                assert!(
                    !schema.contains(&secret),
                    "{} schema leaks `{secret}`: {schema}",
                    quiz.id()
                );
            }
        }
    }

    #[test]
    fn dates_are_real_calendar_dates() {
        assert!(parse_date("2024-02-29").is_some());
        assert!(parse_date("2026-05-22").is_some());
        assert!(parse_date("2026-02-30").is_none());
        assert!(parse_date("2026-5-22").is_none());
        assert!(parse_date("22-05-2026").is_none());
        assert!(parse_date("not-a-date").is_none());
    }

    #[test]
    fn normalization_folds_case_and_separators() {
        assert_eq!(normalize("Billing-Webhooks"), "billing webhooks");
        assert_eq!(normalize("  IMAGE_resizer "), "image resizer");
        assert_eq!(normalize("Aurora"), "aurora");
    }

    #[test]
    fn mentions_accepts_a_sentence_but_not_a_negation() {
        let key = Key {
            id: "q2_offline_sync",
            expected: Expected::Mentions(&["恢复", "保留"]),
        };
        let sentence = Answer::Text("保留：先砍掉，后恢复进 3.0，优先级排在登录之后。".to_owned());
        assert_eq!(status(&key, Some(&sentence)), "correct");
        assert_eq!(
            status(&key, Some(&Answer::Text("不恢复".to_owned()))),
            "incorrect"
        );
        assert_eq!(
            status(&key, Some(&Answer::Text("砍掉".to_owned()))),
            "incorrect"
        );
        assert_eq!(status(&key, Some(&Answer::Unknown)), "unknown");
    }
}
