//! synap-node：库住在 `serve` 里。命令行只跟这个进程说话。
//!
//! ```text
//! synap-node init   --data-dir <dir>
//! synap-node serve  --data-dir <dir>
//! synap-node describe                          # 库里的定义、实体数与写插件说明
//! synap-node get    <id>                       # 一条实体
//! synap-node plugin --file <path> [--install]  # 试插件；--install 时开草稿、装上、应用
//! synap-node check  --file <path> [--draft <id>] [--json | --types]  # 静态检查插件，不执行也不写库
//! synap-node create --schema <name@major> --args <json> [--draft <id>]
//! synap-node attach <id> --trait <name@major> [--schema <provider@major>] [--args <json>] [--draft <id>]
//! synap-node call   <id> --trait <name@major> --method <name> --args <json> [--draft <id>]
//! synap-node rows   --projection <name> [--key '["prefix"]'] [--limit N] [--draft <id>]
//! synap-node draft  open|list|changeset|undo|apply|discard|batch
//! synap-node ingest --data-dir <dir> --source <name> --from <file> [--id-field <key>] [--stage | --apply]
//! synap-node status
//! synap-node version
//! synap-node export --data-dir <dir> --out <dir>      # 节点停着时用
//! synap-node import --data-dir <dir> --from <dir> [--draft] [--delete-missing [--allow-empty]]
//! synap-node gc     --data-dir <dir> [--collect] [--compact]  # 节点停着时用
//! ```
//!
//! `serve` 同时起两个 listener：App HTTP（默认 `127.0.0.1:8790`）与
//! AI 的 MCP（默认 `127.0.0.1:8791`），共用同一个库。
//!
//! `synap-node --version` 仍是本机这个二进制的版本，不访问服务器。

mod check;
mod client;
mod ingest;

// 安装定义会同步建索引；大库的重建和草稿审阅不能按普通查询的十秒限时。
const MAINTENANCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use synap_engine::{library, vault, MainWatcher};
use synap_http::{build_app_router_with_watch, with_web_dir};
use synap_mcp::build_router as build_mcp_router;
use synap_surface::{
    draft_target, page_limit, required_draft_id, DraftAction, DraftCommand, NodeState,
    DEFAULT_ROWS_LIMIT,
};

#[derive(Debug, Parser)]
#[command(name = "synap-node", about = "Headless Synap node", version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// 在本机建库。节点还没起来时用，建完就关闭文件。
    Init(InitArgs),
    /// 打开库并听着。没有库时顺手建一个。
    Serve(ServeArgs),
    /// 向正在跑的节点要状态。
    Status(RemoteArgs),
    /// 向正在跑的节点要版本。
    Version(RemoteArgs),
    /// 库里的定义、实体数、问题与写插件说明。
    Describe(RemoteArgs),
    /// 读一条实体：字段、能力值和历史。
    Get(EntityArgs),
    /// 逻辑删除实体，可用 --draft 暂存。
    Delete(EntityArgs),
    /// 试一个插件源码。不带 `--install` 只检查不落盘；`--install` 加 `--draft` 暂存进那份草稿，不带 `--draft` 则装上并应用；失败则 main 不变。
    Plugin(PluginArgs),
    /// 静态检查一个插件源码：按 main 或 `--draft` 的定义核对类型，不执行、不写库。
    ///
    /// 退出码：0 没有错误，1 有诊断错误，2 没能检查（缺分析器、节点不可达等）。
    Check(check::Args),
    /// 让节点新建一条实体。
    Create(CreateArgs),
    /// 让节点挂一条 Trait 到已有实体上。
    Attach(AttachArgs),
    /// 让节点调用一个 Trait 写方法。
    Call(CallArgs),
    /// 向节点要一页投影行。
    Rows(RowsArgs),
    /// 开草稿、看变更集、撤销、应用或丢掉。
    Draft(DraftArgs),
    /// 在线归档思源笔记本 ZIP 或 JSON 对象数组。默认试跑，不改 main。
    Ingest(ingest::Args),
    /// 把库导出成明文目录：一个实体一个 Markdown 文件，加上插件源码。节点停着时用。
    Export(ExportArgs),
    /// 从明文目录按差异导入：没变的不写，改了的接新版本。节点停着时用。
    Import(ImportArgs),
    /// 离线查看空间；`--collect` 手动回收，`--compact` 再整理卷文件。节点停着时用。
    Gc(GcArgs),
}

#[derive(Debug, Clone, clap::Args)]
struct GcArgs {
    #[arg(long, env = "SYNAP_NODE_DATA_DIR")]
    data_dir: PathBuf,
    /// 手动跑一次回收，报告前后空间。
    #[arg(long)]
    collect: bool,
    /// 先回收，再整理卷文件（隐含 `--collect`）。不会自动触发。
    #[arg(long)]
    compact: bool,
}

#[derive(Debug, Clone, clap::Args)]
struct ExportArgs {
    #[arg(long, env = "SYNAP_NODE_DATA_DIR")]
    data_dir: PathBuf,
    /// 导出目录。
    #[arg(long)]
    out: PathBuf,
}

#[derive(Debug, Clone, clap::Args)]
struct ImportArgs {
    #[arg(long, env = "SYNAP_NODE_DATA_DIR")]
    data_dir: PathBuf,
    /// 之前导出（可能被改过）的目录。
    #[arg(long)]
    from: PathBuf,
    /// 写进一份新草稿，打印变更集，不应用到 main。
    #[arg(long)]
    draft: bool,
    /// 目录里没有的实体写删除标记。默认关闭；输入不完整时整个导入被拒绝。
    #[arg(long)]
    delete_missing: bool,
    /// 目录里一个实体文件都没有时，也按 --delete-missing 清空。默认拒绝。
    #[arg(long)]
    allow_empty: bool,
}

#[derive(Debug, Clone, clap::Args)]
struct InitArgs {
    #[arg(long, env = "SYNAP_NODE_DATA_DIR")]
    data_dir: PathBuf,
    #[arg(long, env = "SYNAP_NODE_SERVER_NAME", default_value = "synap-node")]
    server_name: String,
}

#[derive(Debug, Clone, clap::Args)]
struct ServeArgs {
    #[arg(long, env = "SYNAP_NODE_DATA_DIR")]
    data_dir: PathBuf,
    #[arg(long, env = "SYNAP_NODE_SERVER_NAME", default_value = "synap-node")]
    server_name: String,
    #[arg(long, env = "SYNAP_NODE_LISTEN", default_value = "127.0.0.1:8790")]
    listen: SocketAddr,
    /// AI-facing MCP listener. Separate from the App REST listener.
    #[arg(long, env = "SYNAP_NODE_MCP_LISTEN", default_value = "127.0.0.1:8791")]
    mcp_listen: SocketAddr,
    /// Web 客户端的目录（发布包 `synap-web-*` 解压后的位置）。不给就只提供接口。
    #[arg(long, env = "SYNAP_NODE_WEB_DIR")]
    web_dir: Option<PathBuf>,
    /// 覆盖库内的决策服务：完整的 Decisions 推理地址。仅用于显式启用评分的 MCP recall。
    #[arg(long, env = "SYNAP_DECISION_ENDPOINT", requires = "decision_model")]
    decision_endpoint: Option<String>,
    /// 覆盖时的模型名。覆盖凭据只取 SYNAP_DECISION_API_KEY，不借用库内密钥。
    #[arg(long, env = "SYNAP_DECISION_MODEL", requires = "decision_endpoint")]
    decision_model: Option<String>,
    /// relay 的 WS 地址，例如 `ws://127.0.0.1:8800/v1/sync/ws`。不给就不连。
    #[arg(long, env = "SYNAP_NODE_RELAY")]
    relay: Option<String>,
    /// relay 的 API Key（relay 没设时不用填）。
    #[arg(long, env = "SYNAP_NODE_RELAY_KEY")]
    relay_key: Option<String>,
    /// 本地新帧发现间隔（秒）。
    #[arg(long, env = "SYNAP_NODE_SYNC_INTERVAL_SECS", default_value = "15")]
    sync_interval_secs: u64,
}

#[derive(Debug, Clone, clap::Args)]
struct EntityArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// 实体 id。
    id: String,
}

#[derive(Debug, Clone, clap::Args)]
struct PluginArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// 一个插件的完整 Lua 源码文件。
    #[arg(long)]
    file: PathBuf,
    /// 暂存进 `--draft` 那份草稿（不应用），或不带草稿时直接装上并应用。失败则 main 不变。
    #[arg(long)]
    install: bool,
}

#[derive(Debug, Clone, clap::Args)]
struct CreateArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// `namespace/name@major`。
    #[arg(long)]
    schema: String,
    /// JSON 对象。省略时是 `{}`。
    #[arg(long, default_value = "{}")]
    args: String,
}

#[derive(Debug, Clone, clap::Args)]
struct AttachArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// 要挂上去的实体 id。
    id: String,
    /// `namespace/name@major`。
    #[arg(long = "trait")]
    trait_name: String,
    /// 有多个提供者时指定 `namespace/name@major`。
    #[arg(long)]
    schema: Option<String>,
    /// JSON 对象。省略时是 `{}`。
    #[arg(long, default_value = "{}")]
    args: String,
}

#[derive(Debug, Clone, clap::Args)]
struct CallArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// 实体 id。
    id: String,
    /// `namespace/name@major`。
    #[arg(long = "trait")]
    trait_name: String,
    #[arg(long)]
    method: String,
    #[arg(long, default_value = "{}")]
    args: String,
}

#[derive(Debug, Clone, clap::Args)]
struct RowsArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    #[arg(long)]
    projection: String,
    /// 排序键前缀，JSON 标量数组，例如 `["fact"]`。
    #[arg(long)]
    key: Option<String>,
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

#[derive(Debug, Clone, clap::Args)]
struct RemoteArgs {
    /// 正在跑的节点，例如 `http://127.0.0.1:8790`。
    #[arg(long, env = "SYNAP_NODE_URL", default_value = "http://127.0.0.1:8790")]
    url: String,
    /// 读写落在这份草稿上。不给就用 main。
    #[arg(long)]
    draft: Option<String>,
}

impl RemoteArgs {
    /// 一次数据操作的路径。给了 `--draft` 就带上它，没给才是 main；
    /// 空字符串是打错了，不会悄悄落到 main。
    fn data_path(&self, path: &str) -> anyhow::Result<String> {
        // The shared rule decides: only a missing `--draft` means main; an
        // explicitly empty or blank id is an input error. A valid id is kept
        // exactly as typed so padding cannot alias another draft.
        match draft_target(self.draft.as_deref()).map_err(|err| err.message)? {
            None => Ok(path.to_owned()),
            Some(id) => Ok(with_draft(path, id)),
        }
    }
}

fn parse_draft_action(text: &str) -> Result<DraftAction, String> {
    DraftAction::parse(text).ok_or_else(|| format!("unknown draft action `{text}`"))
}

#[derive(Debug, Clone, clap::Args)]
struct DraftArgs {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// `open`、`list`、`changeset`、`undo`、`apply`、`discard`、`batch`。
    #[arg(value_parser = parse_draft_action)]
    action: DraftAction,
    /// 草稿 id。`open` 和 `list` 不用。
    #[arg(long)]
    id: Option<String>,
    /// `batch` 的操作数组：JSON、`@文件` 或 `-`（stdin）。
    #[arg(long)]
    ops: Option<String>,
    /// `undo` 退回的步数。
    #[arg(long, default_value_t = 1)]
    n: u32,
    /// `apply` 时 main 已经往前走了是否重放。默认重放；`--rebase false` 直接拒绝。
    #[arg(
        long,
        default_value_t = true,
        num_args = 0..=1,
        default_missing_value = "true",
        action = clap::ArgAction::Set,
    )]
    rebase: bool,
    #[arg(long, default_value_t = 20)]
    limit: usize,
}

#[allow(non_camel_case_types)]
mod anyhow {
    pub type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Commands::Init(args) => {
            let config = vault::create(&args.data_dir, &args.server_name)?;
            println!(
                "initialized {} ({})",
                args.data_dir.display(),
                config.server_name
            );
            Ok(())
        }
        Commands::Serve(args) => serve(args).await,
        Commands::Status(args) => {
            let body = client::get_json(&args.url, "/v1/status")?;
            print_status(&body);
            Ok(())
        }
        Commands::Version(args) => {
            let body = client::get_json(&args.url, "/version")?;
            let version = body["version"].as_str().unwrap_or("unknown");
            let name = body["server_name"].as_str().unwrap_or("synap-node");
            println!("synap-node {version} ({name})");
            Ok(())
        }
        Commands::Describe(args) => {
            let path = args.data_path("/v1/describe")?;
            let body = client::get_json(&args.url, &path)?;
            println!("{}", serde_json::to_string_pretty(&body)?);
            Ok(())
        }
        Commands::Get(args) => {
            let path = args
                .remote
                .data_path(&format!("/v1/entities/{}", encode_query(&args.id)))?;
            let body = client::get_json(&args.remote.url, &path)?;
            println!("{}", serde_json::to_string_pretty(&body)?);
            Ok(())
        }
        Commands::Delete(args) => {
            let path = args
                .remote
                .data_path(&format!("/v1/entities/{}", encode_query(&args.id)))?;
            let body = client::send_json(&args.remote.url, "DELETE", &path, None)?;
            println!("{}", serde_json::to_string_pretty(&body)?);
            Ok(())
        }
        Commands::Plugin(args) => {
            let source = std::fs::read_to_string(&args.file)?;
            let payload = serde_json::json!({
                "source": source,
                "install": args.install,
            });
            // `--draft` 对 `--install` 同样生效：装进那份草稿暂存，而不是装到 main。
            let path = args.remote.data_path("/v1/plugins")?;
            let body = client::send_with_timeout(
                &args.remote.url,
                "POST",
                &path,
                Some(&payload),
                MAINTENANCE_TIMEOUT,
            )?;
            println!("{}", serde_json::to_string_pretty(&body)?);
            Ok(())
        }
        Commands::Check(args) => std::process::exit(check::run(&args)),
        Commands::Create(args) => {
            let payload = serde_json::json!({
                "schema": args.schema,
                "args": parse_args(&args.args)?,
            });
            let path = args.remote.data_path("/v1/entities")?;
            let body = client::send_json(&args.remote.url, "POST", &path, Some(&payload))?;
            println!("{}", body["id"].as_str().unwrap_or(""));
            Ok(())
        }
        Commands::Attach(args) => {
            let mut payload = serde_json::json!({
                "trait": args.trait_name,
                "args": parse_args(&args.args)?,
            });
            if let Some(schema) = args.schema {
                payload["schema"] = serde_json::Value::String(schema);
            }
            let path = args.remote.data_path(&format!(
                "/v1/entities/{}/attachments",
                encode_query(&args.id)
            ))?;
            let body = client::send_json(&args.remote.url, "POST", &path, Some(&payload))?;
            println!("{}", body["id"].as_str().unwrap_or(""));
            Ok(())
        }
        Commands::Call(args) => {
            let payload = serde_json::json!({
                "trait": args.trait_name,
                "method": args.method,
                "args": parse_args(&args.args)?,
            });
            let path = args
                .remote
                .data_path(&format!("/v1/entities/{}/calls", args.id))?;
            let body = client::send_json(&args.remote.url, "POST", &path, Some(&payload))?;
            println!("{}", body["id"].as_str().unwrap_or(""));
            Ok(())
        }
        Commands::Rows(args) => {
            // The same default and upper bound as HTTP/FFI; a value above the
            // cap is rejected here instead of relying on the server's message.
            let _ = page_limit(Some(args.limit), DEFAULT_ROWS_LIMIT).map_err(|err| err.message)?;
            let mut path = format!(
                "/v1/rows?projection={}&limit={}",
                encode_query(&args.projection),
                args.limit
            );
            if let Some(key) = &args.key {
                path.push_str(&format!("&key={}", encode_query(key)));
            }
            let path = args.remote.data_path(&path)?;
            let body = client::get_json(&args.remote.url, &path)?;
            println!("{}", serde_json::to_string_pretty(&body["rows"])?);
            Ok(())
        }
        Commands::Export(args) => {
            let out = args.out.clone();
            let report = library::with_engine(&args.data_dir, move |engine| {
                engine.export_text(&out).map_err(|err| err.to_string())
            })?;
            println!(
                "exported {} entities and {} plugins to {}",
                report.entities,
                report.plugins,
                args.out.display()
            );
            for (entity, reason) in report.skipped {
                eprintln!("skipped {entity}: {reason}");
            }
            Ok(())
        }
        Commands::Gc(args) => gc_command(args),
        Commands::Draft(args) => draft_command(args),
        Commands::Ingest(args) => {
            let report = ingest::run(args)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        Commands::Import(args) => {
            let from = args.from.clone();
            let options = synap_runtime::ImportOptions {
                delete_missing: args.delete_missing,
                root: None,
                allow_empty: args.allow_empty,
            };
            let into_draft = args.draft;
            let (report, changeset) = library::with_engine(&args.data_dir, move |engine| {
                let (root, id) = if into_draft {
                    let id = engine.open_draft().map_err(|err| err.to_string())?;
                    (Some(synap_store::Volume::draft_root_name(&id)), Some(id))
                } else {
                    (None, None)
                };
                let options = synap_runtime::ImportOptions { root, ..options };
                // 一份已校验的输入同时用于预演和提交：计划读一次目录，提交不再读。
                let result = (|| {
                    let plan = engine
                        .plan_import(&from, &options)
                        .map_err(|err| err.to_string())?;
                    let report = engine
                        .apply_import_plan(plan)
                        .map_err(|err| err.to_string())?;
                    let changeset = match &id {
                        Some(id) => Some(engine.changeset(id, 20).map_err(|err| err.to_string())?),
                        None => None,
                    };
                    Ok((report, changeset))
                })();
                // 只丢这次为预览新建的草稿；用户已有的草稿不动。
                // 有文件导入失败时这份草稿不能留下来当预览，和报错一样算失败。
                let failed = match &result {
                    Err(_) => true,
                    Ok((report, _)) => !report.errors.is_empty(),
                };
                if failed {
                    if let Some(id) = &id {
                        if let Err(discard) = engine.discard_draft(id) {
                            return Err(match &result {
                                Err(error) => {
                                    format!("{error}; could not discard preview draft {id}: {discard}")
                                }
                                Ok((report, _)) => format!(
                                    "{} files could not be imported; could not discard preview draft {id}: {discard}",
                                    report.errors.len()
                                ),
                            });
                        }
                    }
                }
                result
            })?;
            let verb = if into_draft { "draft" } else { "wrote" };
            println!(
                "{verb}: {} updated, {} created, {} deleted; {} unchanged",
                report.updated, report.created, report.deleted, report.unchanged
            );
            if let Some(changeset) = changeset {
                println!("{}", serde_json::to_string_pretty(&changeset)?);
            }
            for (path, reason) in &report.errors {
                eprintln!("error {}: {reason}", path.display());
            }
            if !report.errors.is_empty() {
                return Err(format!("{} files could not be imported", report.errors.len()).into());
            }
            Ok(())
        }
    }
}

fn gc_command(args: GcArgs) -> anyhow::Result<()> {
    let path = args.data_dir.join(vault::VOLUME_FILE);
    if !path.is_file() {
        return Err(format!("no volume at {}", path.display()).into());
    }
    // 离线维护是独占的：另一个进程还开着库（或者自己已经握着锁）就立刻失败。
    let lock = synap_store::VolumeLock::try_acquire(&path)
        .map_err(|err| format!("volume is locked by another process: {err}"))?;
    // 先读不涉及页加密的卷头，保护库没有主密钥就不打开。
    let header = synap_store::Volume::read_header(&path)?;
    // 主密钥只从环境变量读，不接受 argv（避免进程参数和历史记录泄漏）。
    let master = if header.custody() == synap_store::MasterCustody::External {
        let Some(value) = std::env::var_os("SYNAP_NODE_MASTER_KEY") else {
            return Err(
                "vault is protected; set SYNAP_NODE_MASTER_KEY to its 64-hex master key".into(),
            );
        };
        let text = value
            .to_str()
            .ok_or("SYNAP_NODE_MASTER_KEY is not valid UTF-8")?;
        Some(synap_store::MasterKey::try_from_bytes(
            synap_store::recovery::decode_key(text)?,
        )?)
    } else {
        None
    };
    // 只打开已有的卷；不补配置、不装插件、不跑预设迁移。
    let mut volume = synap_store::Volume::open_with_lock(&path, master.as_ref(), lock)?;
    let before = volume.space_usage(synap_store::MAIN_HISTORY)?;
    if !args.collect && !args.compact {
        println!("{}", serde_json::to_string_pretty(&before)?);
        return Ok(());
    }

    let report = volume.collect_garbage(synap_store::MAIN_HISTORY)?;
    let gc = serde_json::to_value(report)?;
    if !args.compact {
        let after = volume.space_usage(synap_store::MAIN_HISTORY)?;
        let body = serde_json::json!({"before": before, "gc": gc, "after": after});
        println!("{}", serde_json::to_string_pretty(&body)?);
        return Ok(());
    }

    let compacted = volume.compact()?;
    let after = volume.space_usage(synap_store::MAIN_HISTORY)?;
    let body = serde_json::json!({
        "before": before,
        "gc": gc,
        "compacted": compacted,
        "after": after,
    });
    println!("{}", serde_json::to_string_pretty(&body)?);
    Ok(())
}

fn with_draft(path: &str, draft: &str) -> String {
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}draft={}", encode_query(draft))
}

fn draft_command(args: DraftArgs) -> anyhow::Result<()> {
    // 命令的校验（哪些动作要 id、`batch` 要 ops）只在 surface 那一处；
    // CLI 只负责把已经合法的命令翻成 HTTP 请求。
    // 只有 `batch` 的 `--ops` 会被读（可能来自 stdin），别的动作给不给都不读。
    let ops = match args.action {
        DraftAction::Batch => read_ops(args.ops.as_deref())?,
        _ => None,
    };
    // Publishing always confirms a review. The CLI reads the changeset root
    // first and applies exactly that root, so it cannot publish a draft that
    // moved after the review. `--rebase` only matters when that fresh review
    // itself reports `main_moved`.
    let root = if args.action == DraftAction::Apply {
        let id = required_draft_id(args.id.as_deref()).map_err(|err| err.message)?;
        let review = client::get_json(
            &args.remote.url,
            &format!("/v1/drafts/{id}?limit={}", args.limit),
        )?;
        let root = review["root"]
            .as_str()
            .filter(|root| !root.is_empty())
            .ok_or("the draft review did not return a publishable root")?;
        Some(root.to_owned())
    } else {
        None
    };
    let command = DraftCommand::from_parts(
        args.action,
        args.id.as_deref(),
        Some(args.n),
        args.rebase,
        args.limit,
        root.as_deref(),
        ops,
    )
    .map_err(|err| err.message)?;
    let body = match command {
        DraftCommand::Open => client::send_json(&args.remote.url, "POST", "/v1/drafts", None)?,
        DraftCommand::List => client::get_json(&args.remote.url, "/v1/drafts")?,
        DraftCommand::Changeset { id, limit } => {
            client::get_json(&args.remote.url, &format!("/v1/drafts/{id}?limit={limit}"))?
        }
        DraftCommand::Undo { id, n } => client::send_json(
            &args.remote.url,
            "POST",
            &format!("/v1/drafts/{id}/undo"),
            Some(&serde_json::json!({ "n": n })),
        )?,
        DraftCommand::ApplyIfCurrent { id, rebase, root } => client::send_json(
            &args.remote.url,
            "POST",
            &format!("/v1/drafts/{id}/apply"),
            Some(&serde_json::json!({ "rebase": rebase, "expected_root": root })),
        )?,
        DraftCommand::Discard { id } => client::send_json(
            &args.remote.url,
            "DELETE",
            &format!("/v1/drafts/{id}"),
            None,
        )?,
        DraftCommand::Batch { id, ops } => client::send_json(
            &args.remote.url,
            "POST",
            &format!("/v1/drafts/{id}/batch"),
            Some(&serde_json::json!({ "ops": ops })),
        )?,
    };
    println!("{}", serde_json::to_string_pretty(&body)?);
    Ok(())
}

/// `--ops` 的三种写法：JSON 字面量、`@文件`、`-`（stdin）。
fn read_ops(source: Option<&str>) -> anyhow::Result<Option<serde_json::Value>> {
    let Some(source) = source else {
        return Ok(None);
    };
    let text = if source == "-" {
        std::io::read_to_string(std::io::stdin())?
    } else if let Some(path) = source.strip_prefix('@') {
        std::fs::read_to_string(path).map_err(|err| err.to_string())?
    } else {
        source.to_owned()
    };
    let ops: serde_json::Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    Ok(Some(ops))
}

fn parse_args(text: &str) -> anyhow::Result<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    if !value.is_object() {
        return Err("args must be a JSON object".into());
    }
    Ok(value)
}

fn encode_query(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let decision = args
        .decision_endpoint
        .as_deref()
        .zip(args.decision_model.as_deref())
        .map(|(endpoint, model)| {
            let key = std::env::var("SYNAP_DECISION_API_KEY").ok();
            synap_recall::Decision::new(endpoint, model, key.as_deref())
                .map(|client| Arc::new(client) as Arc<dyn synap_recall::EvidenceScorer>)
        })
        .transpose()?;
    let session = library::open_session(&args.data_dir, &args.server_name)?;
    // Only resume a locally enabled identity. Never grant membership via HTTP/MCP.
    let _pool = synap_pool::Coordinator::open(
        session.library.clone(),
        &args.data_dir,
        session.device_id,
        tokio::runtime::Handle::current(),
    )
    .map_err(|err| eprintln!("synap-pool: {err}"));
    let recall = synap_recall::Recall::new(session.library.clone(), decision);
    let data_dir = args
        .data_dir
        .to_str()
        .ok_or("data-dir is not valid UTF-8")?
        .to_owned();
    let sync_library = session.library.clone();
    let watch_rx = session.library.subscribe_main();
    let state =
        Arc::new(NodeState::new(session.server_name, data_dir).with_library(session.library));
    let mut app_router = build_app_router_with_watch(state.clone(), Some(watch_rx));
    if let Some(dir) = &args.web_dir {
        app_router = with_web_dir(app_router, dir).map_err(|err| format!("--web-dir: {err}"))?;
    }
    let app_listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|err| err.to_string())?;
    let mcp_listener = tokio::net::TcpListener::bind(args.mcp_listen)
        .await
        .map_err(|err| err.to_string())?;
    let local = app_listener.local_addr().map_err(|err| err.to_string())?;
    let mcp_local = mcp_listener.local_addr().map_err(|err| err.to_string())?;
    if session.created {
        println!("created vault {}", args.data_dir.display());
    } else {
        println!("opened vault {}", args.data_dir.display());
    }
    println!("synap-node app on {local}");
    println!("synap-node mcp on {mcp_local}");

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(());
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(());
    });
    if let Some(relay_url) = args.relay.clone() {
        let library = sync_library.clone();
        let config = synap_net::SyncConfig {
            relay_url,
            api_key: args.relay_key.clone(),
            poll_secs: args.sync_interval_secs,
        };
        if let Err(err) = config.validate() {
            return Err(format!("relay options: {err}").into());
        }
        let sync_stop = stop_rx.clone();
        let (sync_status, mut sync_state) =
            tokio::sync::watch::channel(synap_net::RelayStatus::connecting());
        tokio::spawn(async move {
            synap_net::run_sync(library, config, sync_stop, Arc::default(), sync_status).await;
        });
        tokio::spawn(async move {
            while sync_state.changed().await.is_ok() {
                eprintln!(
                    "synap-sync: {}",
                    sync_state_line(&sync_state.borrow_and_update().state)
                );
            }
        });
    }
    let app =
        axum::serve(app_listener, app_router).with_graceful_shutdown(wait_stop(stop_rx.clone()));
    let mcp = axum::serve(mcp_listener, build_mcp_router(state, Some(recall)))
        .with_graceful_shutdown(wait_stop(stop_rx));
    tokio::try_join!(app, mcp).map_err(|err| err.to_string())?;
    Ok(())
}

fn print_status(body: &serde_json::Value) {
    println!("server: {}", body["server_name"].as_str().unwrap_or(""));
    println!("data: {}", body["data_dir"].as_str().unwrap_or(""));
    if let Some(root) = body["root"].as_str() {
        println!("root: {root}");
    }
    if let Some(custody) = body["custody"].as_str() {
        println!("custody: {custody}");
    }
    if let Some(uptime) = body["uptime_ms"].as_u64() {
        println!("uptime_ms: {uptime}");
    }
}

async fn wait_stop(mut stop: tokio::sync::watch::Receiver<()>) {
    let _ = stop.changed().await;
}

/// 一行一个状态变化：CLI 日志要能看出在连、在对账、还是退避重试。
fn sync_state_line(state: &synap_net::SyncState) -> String {
    match state {
        synap_net::SyncState::Connecting => "connecting".to_owned(),
        synap_net::SyncState::Syncing => "reconciling".to_owned(),
        synap_net::SyncState::Live => "live".to_owned(),
        synap_net::SyncState::Retrying { trouble, .. } => format!("{trouble}; will retry"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use synap_surface::Library;

    #[tokio::test]
    async fn status_comes_from_the_running_node() {
        let dir = std::env::temp_dir().join(format!(
            "synap-node-serve-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let session = library::open_session(&dir, "n1").unwrap();
        let data_dir = dir.to_str().unwrap().to_owned();
        let state =
            Arc::new(NodeState::new(session.server_name, data_dir).with_library(session.library));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, synap_http::build_app_router(state)).await;
        });

        let url = format!("http://{addr}");
        let mut body = None;
        for _ in 0..50 {
            let probe = url.clone();
            match tokio::task::spawn_blocking(move || client::get_json(&probe, "/v1/status")).await
            {
                Ok(Ok(value)) => {
                    body = Some(value);
                    break;
                }
                _ => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
        let body = body.expect("status");
        assert_eq!(body["server_name"], "n1");
        // 标准库按定义逐条写成定义块，空库打开后就有主根：64 位 hex。
        assert!(
            body["root"].as_str().is_some_and(|root| root.len() == 64),
            "{body}"
        );
        assert_eq!(body["custody"], "embedded");
        let expected = std::fs::metadata(dir.join(vault::VOLUME_FILE))
            .unwrap()
            .len();
        assert_eq!(body["volume_bytes"].as_u64(), Some(expected), "{body}");
        let version_url = url.clone();
        let version =
            tokio::task::spawn_blocking(move || client::get_json(&version_url, "/version"))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(version["server_name"], "n1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const TODO: &str = r#"
plugin "vilinko.todo" { api = 1 }

schema "vilinko.todo/item" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
    due   = "std/Time@1?",
    note  = "std/Text@1?",
  },
  fields = { priority = "u8", status = "text" },
  merge = { priority = "lww", status = "lww" },
  args = {
    title = "text",
    priority = "u8?",
    status = "text?",
    due = "time?",
    note = "bool?",
    text = "text?",
  },
  construct = function(args, ctx)
    local record = {
      title = args.title,
      done = false,
      priority = args.priority or 0,
      status = args.status or "open",
    }
    if args.due then record.due = args.due end
    if args.note then record.body = args.text end
    return record
  end,
}

impl "std/Checkable@1" {
  schema = "vilinko.todo/item@1",
  extract = function(r) return { done = r.status == "done" } end,
  set_done = function(r, a) r.status = a.done and "done" or "open"; return r end,
}

projection "vilinko.todo/open_by_due" {
  from = "std/Checkable@1",
  filter = function(t) return not t.Checkable.done end,
  map = function(t)
    local due = t.Temporal and t.Temporal.due
    local title = t.Titled and t.Titled.title or ""
    return { due and due.physical_ms or 0, title },
           { id = t.id, title = title, due = due and due.physical_ms or nil }
  end,
  index = true,
}
"#;

    #[tokio::test]
    async fn create_call_and_rows_go_through_the_node() {
        let dir = std::env::temp_dir().join(format!(
            "synap-node-rows-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::write(dir.join("plugins/todo.lua"), TODO).unwrap();
        let session = library::open_session(&dir, "n1").unwrap();
        let data_dir = dir.to_str().unwrap().to_owned();
        let state =
            Arc::new(NodeState::new(session.server_name, data_dir).with_library(session.library));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, synap_http::build_app_router(state)).await;
        });
        let url = format!("http://{addr}");

        let create_url = url.clone();
        let created = tokio::task::spawn_blocking(move || {
            let payload = serde_json::json!({
                "schema": "vilinko.todo/item@1",
                "args": { "title": "写投影", "status": "open", "priority": 1 }
            });
            client::send_json(&create_url, "POST", "/v1/entities", Some(&payload))
        })
        .await
        .unwrap()
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();

        let rows_url = url.clone();
        let page = tokio::task::spawn_blocking(move || {
            client::get_json(
                &rows_url,
                "/v1/rows?projection=vilinko.todo/open_by_due&limit=50",
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(page["rows"].as_array().unwrap().len(), 1);
        assert_eq!(page["rows"][0]["title"], "写投影");

        // 排序键前缀就是 range 的窗口：due 为空时 key 是 [0, title]。
        let window_url = url.clone();
        let matched = tokio::task::spawn_blocking(move || {
            client::get_json(
                &window_url,
                "/v1/rows?projection=vilinko.todo/open_by_due&limit=50&key=%5B0%5D",
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(matched["rows"].as_array().unwrap().len(), 1);

        let window_url = url.clone();
        let missed = tokio::task::spawn_blocking(move || {
            client::get_json(
                &window_url,
                "/v1/rows?projection=vilinko.todo/open_by_due&limit=50&key=%5B1%5D",
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(missed["rows"].as_array().unwrap().len(), 0);

        let call_url = url.clone();
        let call_id = id.clone();
        tokio::task::spawn_blocking(move || {
            let payload = serde_json::json!({
                "trait": "std/Checkable@1",
                "method": "set_done",
                "args": { "done": true }
            });
            client::send_json(
                &call_url,
                "POST",
                &format!("/v1/entities/{call_id}/calls"),
                Some(&payload),
            )
        })
        .await
        .unwrap()
        .unwrap();

        let after_url = url.clone();
        let after = tokio::task::spawn_blocking(move || {
            client::get_json(
                &after_url,
                "/v1/rows?projection=vilinko.todo/open_by_due&limit=50",
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(after["rows"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- task1 `/v1/read` + `/v1/watch` ----

    async fn watch_server(
        dir: &std::path::Path,
        server: &str,
    ) -> (String, std::sync::Arc<library::EngineLibrary>) {
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::write(dir.join("plugins/todo.lua"), TODO).unwrap();
        let session = library::open_session(dir, server).unwrap();
        let watch_rx = session.library.subscribe_main();
        let data_dir = dir.to_str().unwrap().to_owned();
        let library = session.library.clone();
        let state =
            Arc::new(NodeState::new(session.server_name, data_dir).with_library(session.library));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, build_app_router_with_watch(state, Some(watch_rx))).await;
        });
        (format!("http://{addr}"), library)
    }

    fn mk_todo(title: &str, due_ms: u64, status: &str) -> serde_json::Value {
        serde_json::json!({
            "schema": "vilinko.todo/item@1",
            "args": {
                "title": title,
                "status": status,
                "priority": 1,
                "due": { "$hlc": [due_ms, 0, 7] },
            },
        })
    }

    async fn ws_connect(
        addr: &str,
    ) -> (
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            tokio_tungstenite::tungstenite::Message,
        >,
        futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
        >,
    ) {
        let url = addr.replacen("http://", "ws://", 1) + "/v1/watch";
        let (stream, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("ws dial");
        futures_util::StreamExt::split(stream)
    }

    async fn ws_send(
        write: &mut futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            tokio_tungstenite::tungstenite::Message,
        >,
        value: &serde_json::Value,
    ) {
        use futures_util::SinkExt;
        write
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::to_string(value).unwrap().into(),
            ))
            .await
            .expect("ws send");
    }

    async fn ws_next(
        read: &mut futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
        >,
    ) -> serde_json::Value {
        use futures_util::StreamExt;
        let msg = tokio::time::timeout(Duration::from_secs(5), read.next())
            .await
            .expect("ws frame in time")
            .expect("stream open")
            .expect("ws ok");
        match msg {
            tokio_tungstenite::tungstenite::Message::Text(text) => {
                serde_json::from_str(&text).expect("json frame")
            }
            other => panic!("unexpected ws message: {other:?}"),
        }
    }

    fn unique_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "synap-node-watch-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn read_body(queries: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "queries": queries })
    }

    async fn post_read(url: &str, body: &serde_json::Value) -> serde_json::Value {
        let u = url.to_owned();
        let b = body.clone();
        tokio::task::spawn_blocking(move || client::send_json(&u, "POST", "/v1/read", Some(&b)))
            .await
            .expect("join")
            .expect("read ok")
    }

    /// 首帧 + 并发写入不漏；前 N 行补位；无关变化不推送；取消不串；重连恢复。
    #[tokio::test]
    async fn watch_page_backfills_and_ignores_unrelated() {
        let dir = unique_dir("page");
        let (url, library) = watch_server(&dir, "n1").await;
        for i in 0..3 {
            library
                .create_entity(
                    "vilinko.todo/item@1",
                    mk_todo(&format!("t{i}"), 10 + i as u64 * 10, "open")["args"].clone(),
                )
                .unwrap();
        }
        let (mut write, mut read) = ws_connect(&url).await;
        let sub = serde_json::json!({
            "type": "subscribe",
            "id": "a",
            "queries": { "main": {
                "projection": "vilinko.todo/open_by_due",
                "window": { "kind": "page", "limit": 2 },
            }},
        });
        ws_send(&mut write, &sub).await;
        let first = ws_next(&mut read).await;
        assert_eq!(first["type"], "snapshot");
        assert_eq!(first["id"], "a");
        assert_eq!(
            first["results"]["main"]["rows"].as_array().unwrap().len(),
            2
        );
        assert!(first["snapshot"].as_str().unwrap().len() == 64);

        // 发起写入的客户端不手工刷新：同一连接直接收到含新行的整组快照。
        post_read(
            &url,
            &read_body(serde_json::json!({ "x": {
                "projection": "vilinko.todo/open_by_due",
                "window": { "kind": "page", "limit": 2 },
            }})),
        )
        .await;
        library
            .create_entity(
                "vilinko.todo/item@1",
                mk_todo("top", 1, "open")["args"].clone(),
            )
            .unwrap();
        let pushed = ws_next(&mut read).await;
        assert_eq!(pushed["id"], "a");
        let rows = pushed["results"]["main"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["value"]["title"], "top");

        // 无关变化（被过滤掉的行）不推送。
        library
            .create_entity(
                "vilinko.todo/item@1",
                mk_todo("done-early", 2, "done")["args"].clone(),
            )
            .unwrap();
        {
            use futures_util::StreamExt;
            let quiet = tokio::time::timeout(Duration::from_millis(400), read.next()).await;
            assert!(quiet.is_err(), "unrelated change must not push");
        }

        // 视口里的行被勾掉：前 N 行补位，还是 2 行，不断流。
        let victim = rows[0]["value"]["id"]["$ref"].as_str().unwrap().to_owned();
        library
            .call_entity(
                &victim,
                "std/Checkable@1",
                "set_done",
                serde_json::json!({ "done": true }),
            )
            .unwrap();
        let backfilled = ws_next(&mut read).await;
        let rows2 = backfilled["results"]["main"]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(rows2.len(), 2);
        assert!(rows2.iter().all(|r| r["key"] != rows[0]["key"]));

        // 取消不串订阅：退订后写不再收到该 id 的帧。
        ws_send(
            &mut write,
            &serde_json::json!({ "type": "unsubscribe", "id": "a" }),
        )
        .await;
        library
            .create_entity(
                "vilinko.todo/item@1",
                mk_todo("later", 99, "open")["args"].clone(),
            )
            .unwrap();
        {
            use futures_util::StreamExt;
            let quiet = tokio::time::timeout(Duration::from_millis(400), read.next()).await;
            assert!(quiet.is_err(), "cancelled subscription must stay quiet");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 固定区间不补位；草稿写入不推送，应用后推送；重连恢复最新。
    #[tokio::test]
    async fn watch_span_freezes_and_draft_apply_pushes() {
        let dir = unique_dir("span");
        let (url, library) = watch_server(&dir, "n1").await;
        for i in 0..3 {
            library
                .create_entity(
                    "vilinko.todo/item@1",
                    mk_todo(&format!("s{i}"), 10 + i as u64 * 10, "open")["args"].clone(),
                )
                .unwrap();
        }
        let out = post_read(
            &url,
            &read_body(serde_json::json!({ "main": {
                "projection": "vilinko.todo/open_by_due",
                "window": { "kind": "page", "limit": 3 },
            }})),
        )
        .await;
        let rows = out["results"]["main"]["rows"].as_array().unwrap().clone();
        let lower = rows.first().unwrap()["key"].as_str().unwrap();
        let upper = rows.last().unwrap()["key"].as_str().unwrap();

        let (mut write, mut read) = ws_connect(&url).await;
        ws_send(
            &mut write,
            &serde_json::json!({
                "type": "subscribe",
                "id": "span",
                "queries": { "main": {
                    "projection": "vilinko.todo/open_by_due",
                    "window": { "kind": "span", "lower": lower, "upper": upper },
                }},
            }),
        )
        .await;
        let first = ws_next(&mut read).await;
        assert_eq!(
            first["results"]["main"]["rows"].as_array().unwrap().len(),
            3
        );

        // 区间里删掉一条：固定区间不补位，变 2 行。
        let victim = rows[1]["value"]["id"]["$ref"].as_str().unwrap().to_owned();
        library
            .call_entity(
                &victim,
                "std/Checkable@1",
                "set_done",
                serde_json::json!({ "done": true }),
            )
            .unwrap();
        let shrunk = ws_next(&mut read).await;
        assert_eq!(shrunk["id"], "span");
        assert_eq!(
            shrunk["results"]["main"]["rows"].as_array().unwrap().len(),
            2
        );

        // 草稿里写不推送到 main 的订阅。
        let draft = library.draft(DraftCommand::Open).unwrap();
        let draft_id = draft["id"].as_str().unwrap().to_owned();
        library
            .create_in(
                "vilinko.todo/item@1",
                mk_todo("drafted", 15, "open")["args"].clone(),
                Some(&draft_id),
            )
            .unwrap();
        {
            use futures_util::StreamExt;
            let quiet = tokio::time::timeout(Duration::from_millis(400), read.next()).await;
            assert!(quiet.is_err(), "draft-only write must not push main");
        }
        // 草稿应用（快进）改变 main：推送带上新行…若新行落在区间里。
        // `drafted`(due=15) 插在 s0(10) 与 s2(30) 之间，原区间 [s0,s2] 含它。
        let review = library
            .draft(DraftCommand::Changeset {
                id: draft_id.clone(),
                limit: 20,
            })
            .unwrap();
        library
            .draft(DraftCommand::ApplyIfCurrent {
                id: draft_id.clone(),
                rebase: true,
                root: review["root"].as_str().unwrap().to_owned(),
            })
            .unwrap();
        let grown = ws_next(&mut read).await;
        assert_eq!(grown["id"], "span");
        let rows3 = grown["results"]["main"]["rows"].as_array().unwrap().clone();
        assert_eq!(rows3.len(), 3);
        assert!(rows3.iter().any(|r| r["value"]["title"] == "drafted"));

        // 断开再连：重新订阅同一窗口，首帧就是最新结果。
        let (mut write2, mut read2) = ws_connect(&url).await;
        ws_send(
            &mut write2,
            &serde_json::json!({
                "type": "subscribe",
                "id": "span",
                "queries": { "main": {
                    "projection": "vilinko.todo/open_by_due",
                    "window": { "kind": "span", "lower": lower, "upper": upper },
                }},
            }),
        )
        .await;
        let again = ws_next(&mut read2).await;
        assert_eq!(again["results"], grown["results"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 错误只终止该订阅：未知投影报错，别的不受影响。
    #[tokio::test]
    async fn watch_errors_end_only_their_subscription() {
        let dir = unique_dir("err");
        let (url, library) = watch_server(&dir, "n1").await;
        library
            .create_entity(
                "vilinko.todo/item@1",
                mk_todo("only", 10, "open")["args"].clone(),
            )
            .unwrap();
        let (mut write, mut read) = ws_connect(&url).await;
        ws_send(
            &mut write,
            &serde_json::json!({
                "type": "subscribe", "id": "bad",
                "queries": { "main": {
                    "projection": "no/such",
                    "window": { "kind": "page" },
                }},
            }),
        )
        .await;
        let err = ws_next(&mut read).await;
        assert_eq!(err["type"], "error");
        assert_eq!(err["id"], "bad");
        assert_eq!(err["error"]["code"], "unknown_projection");

        // 健康订阅不受影响。
        ws_send(
            &mut write,
            &serde_json::json!({
                "type": "subscribe", "id": "good",
                "queries": { "main": {
                    "projection": "vilinko.todo/open_by_due",
                    "window": { "kind": "page", "limit": 10 },
                }},
            }),
        )
        .await;
        let first = ws_next(&mut read).await;
        assert_eq!(first["type"], "snapshot");
        library
            .create_entity(
                "vilinko.todo/item@1",
                mk_todo("second", 20, "open")["args"].clone(),
            )
            .unwrap();
        let pushed = ws_next(&mut read).await;
        assert_eq!(pushed["id"], "good");
        assert_eq!(
            pushed["results"]["main"]["rows"].as_array().unwrap().len(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
