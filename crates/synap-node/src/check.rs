//! `synap-node check`：对一份插件源码做静态检查，不装载、不执行、不写库。
//!
//! 只向指定的节点读一次 `describe`（main 或一份草稿的定义元数据）。源码留在本机：
//! 它连同生成的类型环境一起，经标准输入交给本机的 `synap-luau-check`。

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;
use synap_runtime::{Severity, SourceCheck, LUAU_VERSION};

use crate::anyhow::Result;
use crate::{client, RemoteArgs};

const ANALYZER: &str = "synap-luau-check";
/// 分析器自己对每份源码有时限；这里兜住它没有退出的情况。
const ANALYZER_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, clap::Args)]
pub(super) struct Args {
    #[clap(flatten)]
    remote: RemoteArgs,
    /// 一个插件的完整 Lua 源码文件。
    #[arg(long)]
    file: PathBuf,
    /// 诊断写成一个 JSON 对象。
    #[arg(long, conflicts_with = "types")]
    json: bool,
    /// 只打印从库和源码得出的类型环境，不需要分析器。
    #[arg(long)]
    types: bool,
    /// `synap-luau-check` 的路径。不给就找本程序旁边的，再找 PATH。
    #[arg(long, env = "SYNAP_LUAU_CHECK")]
    analyzer: Option<PathBuf>,
}

/// 退出码：0 没有错误，1 有诊断错误，2 没能检查。
pub(super) fn run(args: &Args) -> i32 {
    match check(args) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            eprintln!("cannot check {}: {error}", args.file.display());
            2
        }
    }
}

fn check(args: &Args) -> Result<bool> {
    let source = std::fs::read_to_string(&args.file)?;
    let path = args.remote.data_path("/v1/describe")?;
    let metadata = client::get_json(&args.remote.url, &path)?;
    let check = SourceCheck::new(&source, &metadata).map_err(|error| error.to_string())?;
    if args.types {
        print!("{}", check.environment());
        return Ok(true);
    }
    let output = match check.request() {
        Some(request) => analyze(&find_analyzer(args.analyzer.as_deref())?, request)?,
        None => String::new(),
    };
    let findings = check.finish(&output).map_err(|error| error.to_string())?;
    let count = |severity| {
        findings
            .iter()
            .filter(|item| item.severity == severity)
            .count()
    };
    let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
    let word = |severity| match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    };
    let root = args.remote.draft.as_deref().unwrap_or("main");
    if args.json {
        let findings = findings
            .iter()
            .map(|item| {
                json!({
                    "severity": word(item.severity),
                    "line": item.line,
                    "column": item.column,
                    "end_line": item.end_line,
                    "end_column": item.end_column,
                    "message": item.message,
                })
            })
            .collect::<Vec<_>>();
        let report = json!({
            "file": args.file.display().to_string(),
            "root": root,
            "luau": LUAU_VERSION,
            "errors": errors,
            "warnings": warnings,
            "findings": findings,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for item in &findings {
            println!(
                "{}:{}:{}: {}: {}",
                args.file.display(),
                item.line,
                item.column,
                word(item.severity),
                item.message
            );
        }
        eprintln!("checked against {root}: {errors} error(s), {warnings} warning(s)");
    }
    Ok(errors == 0)
}

/// 找到分析器并核对版本。版本不同的分析器认识的语法和标准库也不同，不能凑合用。
fn find_analyzer(explicit: Option<&Path>) -> Result<PathBuf> {
    let candidates = match explicit {
        Some(path) => vec![path.to_owned()],
        None => {
            let name = format!("{ANALYZER}{}", std::env::consts::EXE_SUFFIX);
            let beside = std::env::current_exe()
                .ok()
                .map(|exe| exe.with_file_name(&name))
                .filter(|path| path.is_file());
            beside.into_iter().chain([PathBuf::from(name)]).collect()
        }
    };
    for path in candidates {
        let output = match Command::new(&path)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
        {
            Ok(output) => output,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("cannot run {}: {error}", path.display()).into()),
        };
        let found = String::from_utf8_lossy(&output.stdout);
        let expected = format!("{ANALYZER} luau {LUAU_VERSION}");
        if found.trim() != expected {
            return Err(format!(
                "{} is not the matching analyzer: expected `{expected}`, it reports `{}`\n{}",
                path.display(),
                found.trim(),
                install_hint()
            )
            .into());
        }
        return Ok(path);
    }
    Err(format!(
        "the static analyzer `{ANALYZER}` was not found\n{}",
        install_hint()
    )
    .into())
}

fn install_hint() -> String {
    format!(
        "Build it from the Synap source tree, then put it next to synap-node, on PATH, or pass --analyzer:\n  \
         cmake -S tools/luau-check -B target/luau-check -DCMAKE_BUILD_TYPE=Release\n  \
         cmake --build target/luau-check --target {ANALYZER} --parallel"
    )
}

/// 跑一次分析器。输入、输出和时间都有上限，超时就结束它。
fn analyze(path: &Path, request: Vec<u8>) -> Result<String> {
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    // 三条管道各自读写，谁写满都不会互相等。分析器提前退出时写入失败，由退出码说明。
    std::thread::spawn(move || stdin.write_all(&request));
    let (send, receive) = mpsc::channel();
    let errors = std::thread::spawn(move || read_limited(stderr));
    std::thread::spawn(move || send.send(read_limited(stdout)));
    let output = receive.recv_timeout(ANALYZER_TIMEOUT);
    if output.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let output = output.map_err(|_| {
        format!(
            "the analyzer did not finish within {} seconds",
            ANALYZER_TIMEOUT.as_secs()
        )
    })??;
    if !status.success() {
        let errors = errors.join().ok().and_then(Result::ok).unwrap_or_default();
        return Err(format!("the analyzer failed ({status}): {}", errors.trim()).into());
    }
    Ok(output)
}

fn read_limited(pipe: impl Read) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    pipe.take(MAX_OUTPUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_OUTPUT_BYTES {
        return Err(std::io::Error::other("the analyzer wrote too much output"));
    }
    String::from_utf8(bytes).map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))
}
