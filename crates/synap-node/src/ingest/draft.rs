//! 只走节点的公开接口。一次导入独占新建的草稿，从不更新或删除已有实体。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{Args, Document};
use crate::anyhow::Result;
use crate::{client, with_draft};

struct Draft<'a> {
    url: &'a str,
    id: &'a str,
    source: &'a str,
    schema: &'a str,
}

// 同一外部 ID 的版本按归档次序排列，重放旧版也能找到对应的实体。
#[derive(PartialEq)]
struct Edition {
    fingerprint: String,
    id: String,
}

type History = HashMap<String, Vec<Edition>>;

// 回读每批不超过 32 个实体、1 MiB。为 raw、tree 和扩展 Trait 的文本放大留空间。
const BATCH_RAW_BYTES: usize = 96 * 1024;

#[derive(Default, Serialize)]
struct Counts {
    documents: usize,
    editions: usize,
    unchanged: usize,
}

fn request(url: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
    match client::send_with_timeout(url, method, path, body, crate::MAINTENANCE_TIMEOUT) {
        Ok(value) => Ok(value),
        // 节点错误可能包含原件中的字段或参数，不把正文带到终端。
        Err(client::ClientError::Status { code, .. }) => {
            Err(format!("{method} {path}: HTTP {code}").into())
        }
        Err(err) => Err(err.into()),
    }
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "节点缺少必要的文本字段".into())
}

fn array(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "节点缺少必要的列表字段".into())
}

pub(super) fn ingest(
    args: &Args,
    schema: &str,
    plugins: &[(&str, &str)],
    documents: Vec<Document>,
) -> Result<Value> {
    let address: SocketAddr = args
        .url
        .trim_end_matches('/')
        .strip_prefix("http://")
        .ok_or("需要本机 HTTP 地址")?
        .parse()?;
    if !address.ip().is_loopback() {
        return Err("归档只允许连接本机回环地址".into());
    }
    let url = format!("http://{}:{}", address.ip(), address.port());
    let status = client::get_json(&url, "/v1/status")?;
    if Path::new(text(&status["data_dir"])?).canonicalize()? != args.data_dir.canonicalize()? {
        return Err("节点打开的不是指定的库，请检查 --url 和 --data-dir".into());
    }
    let opened = request(&url, "POST", "/v1/drafts", None)?;
    let id = text(&opened["id"])?;
    let draft = Draft {
        url: &url,
        id,
        source: &args.source,
        schema,
    };
    let result = draft.run(args, plugins, documents);
    if !result
        .as_ref()
        .is_ok_and(|r| r["applied"] == true || r["draft"] == id)
    {
        if let Err(discard) = request(&url, "DELETE", &format!("/v1/drafts/{id}"), None) {
            let reason = result.err().map(|e| e.to_string()).unwrap_or_default();
            return Err(format!("{reason} 无法丢弃本次草稿 {id}：{discard}").into());
        }
    }
    result
}

impl Draft<'_> {
    fn describe(&self) -> Result<Value> {
        let catalog = request(self.url, "GET", &with_draft("/v1/describe", self.id), None)?;
        if !array(&catalog["issues"])?.is_empty() {
            return Err("目标库有诊断，请检查 describe.issues".into());
        }
        Ok(catalog)
    }

    fn post(&self, path: &str, payload: &Value) -> Result<Value> {
        request(self.url, "POST", path, Some(payload))
    }

    fn run(
        &self,
        args: &Args,
        plugins: &[(&str, &str)],
        documents: Vec<Document>,
    ) -> Result<Value> {
        let catalog = self.describe()?;
        let mut installed = Vec::new();
        for &(name, source) in plugins {
            // 已有的解释规则属于这座库；换了 CLI 版本也不自动覆盖。
            if !array(&catalog["plugins"])?.iter().any(|p| p["id"] == name) {
                self.post(
                    &with_draft("/v1/plugins", self.id),
                    &json!({"source":source, "install":true}),
                )
                .map_err(|e| format!("安装 {name} 失败：{e}"))?;
                installed.push(name);
            }
        }
        let counts = self.write(documents)?;
        self.describe()?;
        let path = format!("/v1/drafts/{}", self.id);
        let review = request(self.url, "GET", &format!("{path}?limit=0"), None)?;
        let delta = &review["entities"];
        let created = counts.documents + counts.editions;
        let mut expected_plugins = installed.iter();
        for step in array(&review["steps"])? {
            let expected = match step["tool"].as_str() {
                Some("plugin") => expected_plugins
                    .next()
                    .is_some_and(|name| step["plugin"] == *name),
                Some("query" | "get" | "construct" | "batch") => true,
                _ => false,
            };
            if !expected || step["ok"] != true || step["contains_delete"] == true {
                return Err("草稿步骤不符合归档计划，未发布".into());
            }
        }
        if review["main_moved"] != false
            || delta["created"] != created
            || delta["changed"] != 0
            || delta["deleted"] != 0
            || expected_plugins.next().is_some()
            || !array(&review["migration"]["failed"])?.is_empty()
            || array(&review["definitions"])?
                .iter()
                .any(|d| d["kind"] != "added")
        {
            return Err("主库已移动或草稿变更不符合归档计划，未发布".into());
        }
        let mut report = serde_json::to_value(&counts)?;
        report["installed"] = json!(installed);
        if created > 0 || !installed.is_empty() {
            let root = text(&review["root"])?;
            if args.apply {
                let applied = self.post(
                    &format!("{path}/apply"),
                    &json!({"expected_root":root,"rebase":false}),
                )?;
                if applied["applied"] != true {
                    return Err("已核对的归档未发布".into());
                }
                report["applied"] = json!(true);
                report["root"] = json!(root);
            } else if args.stage {
                report["draft"] = json!(self.id);
                report["root"] = json!(root);
            }
        }
        Ok(report)
    }

    fn write(&self, documents: Vec<Document>) -> Result<Counts> {
        let mut history = self.history()?;
        let mut selected = HashMap::new();
        let mut batch = Vec::new();
        let mut bytes = 0;
        let mut counts = Counts::default();
        for mut doc in documents {
            if let Some(found) = history
                .get(&doc.external_id)
                .and_then(|versions| versions.iter().find(|v| v.fingerprint == doc.fingerprint))
            {
                selected.insert(doc.external_id, found.id.clone());
                counts.unchanged += 1;
                continue;
            }
            // 父文档先落到这份草稿。只使用这次包中匹配的版本，不能盲目指向最新。
            let needs_parent = doc
                .parent_id
                .as_ref()
                .is_some_and(|id| !selected.contains_key(id));
            let single = quote_literals(&mut doc.tree);
            if single
                || needs_parent
                || batch.len() == synap_runtime::MAX_BATCH_ENTITIES
                || bytes + doc.raw.len() > BATCH_RAW_BYTES
            {
                self.flush(&mut batch, &mut selected, &mut history)?;
                bytes = 0;
            }
            let versions = history.get(&doc.external_id).map_or(&[][..], Vec::as_slice);
            let mut fields = json!({
                "source": self.source, "external_id": doc.external_id, "edition": versions.len() + 1,
                "path": doc.path, "fingerprint": doc.fingerprint, "sha256": format!("{:x}", Sha256::digest(doc.raw.as_bytes())),
            });
            if let Some(parent) = &doc.parent_id {
                let id = selected.get(parent).ok_or("缺少父文档版本")?;
                fields["parent_id"] = json!(parent);
                fields["parent"] = json!({"$ref":id});
            }
            if let Some(previous) = versions.last() {
                fields["previous"] = json!({"$ref":previous.id});
                counts.editions += 1;
            } else {
                counts.documents += 1;
            }
            bytes += doc.raw.len();
            fields["raw"] = Value::String(doc.raw);
            fields["tree"] = doc.tree;
            let mut op = json!({"op":"construct", "schema":self.schema});
            op["args"] = fields;
            batch.push(op);
            if single {
                self.flush(&mut batch, &mut selected, &mut history)?;
                bytes = 0;
            }
        }
        self.flush(&mut batch, &mut selected, &mut history)?;
        if counts.documents + counts.editions > 0 && self.history()? != history {
            return Err("归档索引与写入的版本不一致".into());
        }
        Ok(counts)
    }

    fn history(&self) -> Result<History> {
        let mut history = History::new();
        let mut after = Value::Null;
        loop {
            let page = self.post(
                "/v1/read",
                &json!({"draft":self.id, "queries":{"versions":{
                    "projection":"archive/by_source", "prefix":[self.source],
                    "window":{"kind":"page", "limit":128, "after":after}
                }}}),
            )?;
            let result = &page["results"]["versions"];
            for row in array(&result["rows"])? {
                let e = &row["value"];
                if e["schema"] != self.schema || e["source"] != self.source {
                    return Err("该 --source 已用于其他类型，请为不同来源分别命名".into());
                }
                let versions = history
                    .entry(text(&e["external_id"])?.to_owned())
                    .or_default();
                if e["edition"] != versions.len() + 1
                    || e["previous"]["$ref"].as_str() != versions.last().map(|v| v.id.as_str())
                {
                    return Err("来源的版本链不连续或存在分支，请先核对 archive/by_source".into());
                }
                versions.push(Edition {
                    fingerprint: text(&e["fingerprint"])?.to_owned(),
                    id: text(&e["id"]["$ref"])?.to_owned(),
                });
            }
            if result["next"].is_null() {
                return Ok(history);
            }
            after = result["next"].clone();
        }
    }

    fn flush(
        &self,
        batch: &mut Vec<Value>,
        selected: &mut HashMap<String, String>,
        history: &mut History,
    ) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        if batch.len() == 1 {
            let mut op = batch.pop().expect("single construct");
            op.as_object_mut().expect("construct op").remove("op");
            let result = self.post(&with_draft("/v1/entities", self.id), &op)?;
            let id = text(&result["id"])?;
            let path = with_draft(&format!("/v1/entities/{id}"), self.id);
            let entity = request(self.url, "GET", &path, None)?;
            self.check(&entity, id, &op["args"])?;
            return remember(id, &op["args"], selected, history);
        }
        let mut payload = json!({});
        payload["ops"] = Value::Array(std::mem::take(batch));
        let ops = array(&payload["ops"])?;
        let result = self.post(&format!("/v1/drafts/{}/batch", self.id), &payload)?;
        let ids = array(&result["results"])?
            .iter()
            .map(|r| text(&r["entity"]))
            .collect::<Result<Vec<_>>>()?;
        if ids.len() != ops.len() {
            return Err("创建的原件数量不一致".into());
        }
        let read = self.post(
            "/v1/read/entities",
            &json!({"draft":self.id, "entities":ids}),
        )?;
        let items = array(&read["results"])?;
        if items.len() != ops.len() {
            return Err("回读的原件数量不一致".into());
        }
        for ((item, op), id) in items.iter().zip(ops).zip(ids) {
            self.check(&item["entity"], id, &op["args"])?;
            remember(id, &op["args"], selected, history)?;
        }
        Ok(())
    }

    fn check(&self, entity: &Value, id: &str, fields: &Value) -> Result<()> {
        if entity["id"] != id || entity["schema"] != self.schema || &entity["fields"] != fields {
            return Err("原件回读不一致，未发布".into());
        }
        Ok(())
    }
}

fn remember(
    id: &str,
    fields: &Value,
    selected: &mut HashMap<String, String>,
    history: &mut History,
) -> Result<()> {
    let key = text(&fields["external_id"])?;
    selected.insert(key.to_owned(), id.to_owned());
    history.entry(key.to_owned()).or_default().push(Edition {
        id: id.to_owned(),
        fingerprint: text(&fields["fingerprint"])?.to_owned(),
    });
    Ok(())
}

// 源数据中的字面量不是 Synap 标签。$batch 在解码前就会被替换，含它的原件必须走单条构造。
fn quote_literals(value: &mut Value) -> bool {
    let mut single = false;
    match value {
        Value::Array(items) => {
            for item in items {
                single |= quote_literals(item);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                single |= quote_literals(item);
            }
            if map.len() == 1 {
                single |= map.get("$batch").is_some_and(Value::is_string);
                if matches!(
                    map.keys().next().map(String::as_str),
                    Some("$ref" | "$hlc" | "$bytes" | "$blob" | "$float" | "$map")
                ) {
                    let inner = value.take();
                    value["$map"] = inner;
                }
            }
        }
        _ => {}
    }
    single
}
