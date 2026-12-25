//! 在线归档：适配器给出原件、来源内身份和版本等价规则；写入不依赖阅读插件。

mod draft;
mod siyuan;

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::{value::RawValue, Value};
use sha2::{Digest, Sha256};

use crate::anyhow::Result;

const MAX_DOCUMENTS: usize = 10_000;
const MAX_DOC_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// 正在运行的本机节点。只接受回环 IP。
    #[arg(long, env = "SYNAP_NODE_URL", default_value = "http://127.0.0.1:8790")]
    url: String,
    /// 只核对节点打开的库，不直接打开卷。
    #[arg(long, env = "SYNAP_NODE_DATA_DIR")]
    data_dir: PathBuf,
    /// 思源 Spec 2 笔记本 ZIP，或配合 --id-field 的 JSON 对象数组。
    #[arg(long)]
    from: PathBuf,
    /// 来源标识。同一批资料重导时沿用，不同来源不要共用。
    #[arg(long)]
    source: String,
    /// JSON 数组里每条记录的唯一字符串 ID 字段名。不指定时按思源 ZIP 读取。
    #[arg(long)]
    id_field: Option<String>,
    /// 不自动安装思源的阅读和索引插件；已安装的插件照常生效。
    #[arg(long)]
    raw_only: bool,
    /// 保留已核对的草稿供审阅；默认核对后丢弃。
    #[arg(long, conflicts_with = "apply")]
    stage: bool,
    /// 只发布本次核对过的草稿根；主库有变动时拒绝发布。
    #[arg(long)]
    apply: bool,
}

struct Document {
    external_id: String,
    parent_id: Option<String>,
    path: String,
    raw: String,
    tree: Value,
    fingerprint: String,
}

pub(super) fn run(args: Args) -> Result<Value> {
    if args.source.trim().is_empty() || args.source.len() > 128 {
        return Err("--source 不能为空或超过 128 字节".into());
    }
    if !args.from.symlink_metadata()?.is_file() {
        return Err("--from 必须是普通文件".into());
    }
    check_text(&args.source)?;
    let mut plugins = vec![("archive", include_str!("archive.lua"))];
    let (schema, documents) = match &args.id_field {
        Some(field) => ("archive/json@1", read_json(&args.from, field)?),
        None => {
            plugins.push(("siyuan", include_str!("siyuan.lua")));
            if !args.raw_only {
                // 先装辅助能力，最后才让文档参与全文检索，避免重复重建全库搜索索引。
                plugins.push(("siyuan.index", include_str!("index.lua")));
                plugins.push(("siyuan.reading", include_str!("reading.lua")));
            }
            ("siyuan/document@1", siyuan::read(&args.from)?)
        }
    };
    if documents.is_empty() {
        return Err("输入中没有可归档的记录".into());
    }
    draft::ingest(&args, schema, &plugins, documents)
}

fn read_json(path: &Path, field: &str) -> Result<Vec<Document>> {
    if field.trim().is_empty() {
        return Err("--id-field 不能为空".into());
    }
    let mut input = String::new();
    File::open(path)?
        .take(MAX_TOTAL_BYTES + 1)
        .read_to_string(&mut input)?;
    if input.len() as u64 > MAX_TOTAL_BYTES {
        return Err("JSON 文件超过大小限制".into());
    }
    // 借用元素的原始切片，保留空白、键顺序及数字写法，不把反序列化结果当原文。
    let rows: Vec<&RawValue> = serde_json::from_str(&input).map_err(|_| "需要 JSON 对象数组")?;
    if rows.len() > MAX_DOCUMENTS {
        return Err("记录数量超过限制".into());
    }
    let mut ids = HashSet::new();
    let mut documents = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        let raw = row.get();
        let mut tree = parse_document(raw)?;
        let id = tree[field]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512)
            .ok_or_else(|| format!("第 {} 条缺少有效字符串 ID（1–512 字节）", index + 1))?
            .to_owned();
        if !ids.insert(id.clone()) {
            return Err(format!("第 {} 条的来源 ID 重复", index + 1).into());
        }
        documents.push(Document {
            external_id: id,
            parent_id: None,
            path: format!("/{index}"),
            raw: raw.to_owned(),
            fingerprint: fingerprint(None, &mut tree)?,
            tree,
        });
    }
    Ok(documents)
}

fn parse_document(raw: &str) -> Result<Value> {
    if raw.len() as u64 > MAX_DOC_BYTES {
        return Err("单条记录超过大小限制".into());
    }
    check_text(raw)?;
    let tree: Value = serde_json::from_str(raw).map_err(|_| "原件不是有效的 JSON")?;
    if !tree.is_object() {
        return Err("每条原件必须是 JSON 对象".into());
    }
    Ok(tree)
}

fn check_text(raw: &str) -> Result<()> {
    // 和对话导入相同，只拦常见凭据，不在错误中回显输入。
    static SECRET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:sk-|gh[pors]_|AKIA|xox[bp]-)[a-z0-9_-]{13,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|",
            r"\bbearer\s+[a-z0-9_./:+-]{12,}|",
            r#"\b(?:authorization|api[_-]?key|[a-z_-]*token|password|passwd|secret)[\s"']*[:=][\s"']*[a-z0-9_./:+-]{7,}"#
        )).expect("valid credential pattern")
    });
    if SECRET.is_match(raw) {
        return Err("原件可能含凭据，请先检查来源文件".into());
    }
    Ok(())
}

// 与原文字节校验分开。排序不改变数组次序，直接父级改变也算新版本。
fn fingerprint(parent: Option<&str>, tree: &mut Value) -> Result<String> {
    tree.sort_all_objects();
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(parent, tree))?;
    Ok(format!("{:x}", hash.finalize()))
}
