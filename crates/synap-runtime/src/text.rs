//! 明文导出与按差异导入（006 §6.7）。
//!
//! 一个实体一个 `.md` 文件，放在 `<Schema 名>/<EntityId>.md`：
//!
//! ```text
//! ---
//! { "id": "…", "schema": "me.course/grade@1", "body": "note.body", "payload": { … } }
//! ---
//! 正文
//! ```
//!
//! frontmatter 是 payload 的原样 JSON（按组件分区），类型用单键标签保住：
//! `{"$ref": id}`、`{"$hlc": [ms, logical, node]}`、`{"$bytes": hex}`、`{"$blob": hex}`、
//! `{"$float": "NaN"}`；恰好只有一个保留键的普通 map 包成 `{"$map": {…}}`。
//! 某个分区里叫 `body` 的文本字段挪到 Markdown 正文，`"body"` 记下它的位置。
//!
//! 导入逐个实体比较：没变的不写，变了的在当前 Head 后面接一个新块，新出现的按原 id 新建，
//! 可选地给导出目录里缺席的实体写 Tombstone。原样导入不写任何块。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Number, Value};
use synap_core::{BlobHash, Block, BlockHeader, CanonicalValue, EntityId, Hlc};

use synap_store::{CommitBatch, DraftStep, DraftStepCommit, MAIN_ROOT};

use crate::engine::{is_runtime_block, Engine, EngineError};
use crate::types::VersionedName;

const TAGS: [&str; 6] = ["$ref", "$hlc", "$bytes", "$blob", "$float", "$map"];
const PLUGIN_DIR: &str = "plugins";

/// 导入选项。
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// 库里存在、导出目录里没有的实体写 Tombstone。默认关闭，防止拿一个不完整的目录误删。
    pub delete_missing: bool,
    /// 写到这个根。空就是 main。给草稿的根名时，main 不动。
    pub root: Option<String>,
    /// 目录里一个实体文件都没有时，仍按 `delete_missing` 清空这个根。
    /// 默认拒绝：空的或放错的目录不能把整个库删掉。
    pub allow_empty: bool,
}

/// 导出的结果。
#[derive(Debug, Default, Clone)]
pub struct ExportReport {
    /// 写出的实体文件数。
    pub entities: usize,
    /// 写出的插件源码数。
    pub plugins: usize,
    /// 没能导出的实体：读不出来、或者它的插件不在本机。
    pub skipped: Vec<(EntityId, String)>,
}

/// 导入的结果。
#[derive(Debug, Default, Clone)]
pub struct ImportReport {
    /// 内容没变，没有写块。
    pub unchanged: usize,
    /// 接了一个新块。
    pub updated: usize,
    /// 新建的实体。
    pub created: usize,
    /// 写了 Tombstone 的实体。
    pub deleted: usize,
    /// 没能导入的文件和原因。其余文件照常导入。
    pub errors: Vec<(PathBuf, String)>,
}

impl ImportReport {
    /// 一共会写多少个块。
    pub fn writes(&self) -> usize {
        self.updated + self.created + self.deleted
    }
}

/// 一次扫描并按差异算好的导入计划。
///
/// 扫描、解析和校验只做一次：预演和提交都拿同一份 `ImportPlan`，提交阶段不再读目录，
/// 目录在两次读取之间变化不会把没看到的文件当成删除。
#[derive(Debug, Default)]
pub struct ImportPlan {
    root: String,
    entries: Vec<PlanEntry>,
    report: ImportReport,
}

#[derive(Debug)]
struct PlanEntry {
    entity: EntityId,
    schema: VersionedName,
    /// `None` 是 Tombstone。
    payload: Option<CanonicalValue>,
    heads: Vec<Block>,
}

impl ImportPlan {
    /// 计划写入的目标根。
    pub fn root(&self) -> &str {
        &self.root
    }

    /// 这份计划的结果计数和逐文件错误。
    pub fn report(&self) -> &ImportReport {
        &self.report
    }

    /// 计划要写多少个块。
    pub fn writes(&self) -> usize {
        self.entries.len()
    }
}

struct ScannedFile {
    path: PathBuf,
    entity: EntityId,
    schema: VersionedName,
    payload: CanonicalValue,
}

/// 扫描解析的结果。坏文件按路径记在 `errors` 里，路径已排序，同一份输入顺序稳定。
struct ScannedImport {
    files: Vec<ScannedFile>,
    errors: Vec<(PathBuf, String)>,
    /// 目录里扫到的 `.md` 文件数，包括读不出来或解析失败的。
    files_seen: usize,
}

fn scan(dir: &Path) -> Result<ScannedImport, EngineError> {
    let mut paths = Vec::new();
    collect_md(dir, &dir.join(PLUGIN_DIR), &mut paths)?;
    paths.sort();
    let files_seen = paths.len();
    let mut files = Vec::new();
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    for path in paths {
        let parsed = std::fs::read_to_string(&path)
            .map_err(|error| error.to_string())
            .and_then(|text| parse(&text));
        match parsed {
            Ok((entity, schema, payload)) => {
                if !seen.insert(entity) {
                    errors.push((path, format!("entity {entity} appears twice")));
                    continue;
                }
                files.push(ScannedFile {
                    path,
                    entity,
                    schema,
                    payload,
                });
            }
            Err(message) => errors.push((path, message)),
        }
    }
    Ok(ScannedImport {
        files,
        errors,
        files_seen,
    })
}

struct Current {
    schema: VersionedName,
    heads: Vec<Block>,
    payload: Option<CanonicalValue>,
}

impl Engine {
    /// 把整个库导出成明文目录。目录不存在就创建；已有的同名文件被覆盖。
    pub fn export_text(&self, dir: &Path) -> Result<ExportReport, EngineError> {
        let mut report = ExportReport::default();
        std::fs::create_dir_all(dir.join(PLUGIN_DIR)).map_err(io)?;
        for plugin in self.registry().definitions_arc().plugins() {
            let path = dir.join(PLUGIN_DIR).join(format!("{}.lua", plugin.id()));
            std::fs::write(path, plugin.source()).map_err(io)?;
            report.plugins += 1;
        }
        for (entity, current) in self.current_entities()? {
            let Some(payload) = current.payload else {
                continue;
            };
            let file = render(entity, &current.schema, &payload);
            let path = entity_path(dir, &current.schema, entity);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::write(&path, file).map_err(io)?;
            report.entities += 1;
        }
        for (entity, message) in self.unreadable_entities()? {
            report.skipped.push((entity, message));
        }
        Ok(report)
    }

    /// 扫描目录并按差异算出计划。扫描和校验只做一次，提交阶段不再读目录。
    ///
    /// 破坏性计划（`delete_missing`）只在输入完整时才做差集：目录缺失、遍历失败、
    /// 文件读不出来、解析失败、实体重复或对不上 Schema 都直接拒绝，一个块也不写。
    /// 目录里一个实体文件都没有时还要 `allow_empty` 明确确认。
    pub fn plan_import(
        &self,
        dir: &Path,
        options: &ImportOptions,
    ) -> Result<ImportPlan, EngineError> {
        let scanned = scan(dir)?;
        if options.delete_missing && scanned.files_seen == 0 && !options.allow_empty {
            return Err(EngineError::ImportRefused(format!(
                "{} 里没有任何实体文件；确认要清空这个根时加 allow_empty",
                dir.display()
            )));
        }
        let root = options.root.as_deref().unwrap_or(MAIN_ROOT).to_owned();
        // 读基准和写目标必须是同一个根：草稿导入按草稿自己的树算差异，
        // 否则 main 在草稿打开后动过的块会被当成父块引用，导入直接失败。
        let registry = self.registry_at(&root)?;
        let current = self.current_entities_at(&root)?;
        let mut report = ImportReport {
            errors: scanned.errors,
            ..ImportReport::default()
        };
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();

        for file in scanned.files {
            seen.insert(file.entity);
            if let Err(error) = registry.fields(&file.schema, &file.payload) {
                report
                    .errors
                    .push((file.path, format!("does not fit {}: {error}", file.schema)));
                continue;
            }
            match current.get(&file.entity) {
                Some(existing) => {
                    if existing.schema.name != file.schema.name {
                        report.errors.push((
                            file.path,
                            format!(
                                "entity {} is a {}, not a {}",
                                file.entity, existing.schema, file.schema
                            ),
                        ));
                        continue;
                    }
                    if existing.payload.as_ref() == Some(&file.payload) {
                        report.unchanged += 1;
                        continue;
                    }
                    entries.push(PlanEntry {
                        entity: file.entity,
                        schema: file.schema,
                        payload: Some(file.payload),
                        heads: existing.heads.clone(),
                    });
                    report.updated += 1;
                }
                None => {
                    entries.push(PlanEntry {
                        entity: file.entity,
                        schema: file.schema,
                        payload: Some(file.payload),
                        heads: Vec::new(),
                    });
                    report.created += 1;
                }
            }
        }
        // 坏文件不在 `seen` 里，差集会把它当成「目录里没有」而写 Tombstone。
        // 所以先确认整份输入都读入并校验过，才允许算 delete-missing 差集。
        if options.delete_missing && !report.errors.is_empty() {
            let (path, reason) = &report.errors[0];
            return Err(EngineError::ImportRefused(format!(
                "{} 有 {} 个文件不能导入（例如 {}: {reason}）；输入不完整，拒绝删除缺失实体",
                dir.display(),
                report.errors.len(),
                path.display()
            )));
        }
        if options.delete_missing {
            for (entity, existing) in &current {
                if existing.payload.is_some() && !seen.contains(entity) {
                    entries.push(PlanEntry {
                        entity: *entity,
                        schema: existing.schema.clone(),
                        payload: None,
                        heads: existing.heads.clone(),
                    });
                    report.deleted += 1;
                }
            }
        }
        Ok(ImportPlan {
            root,
            entries,
            report,
        })
    }

    /// 提交一份已经算好的计划：块来自同一份已校验输入，这里不再读目录。
    /// 整个计划的块一次提交：要么全部进这个根，要么它不变。
    pub fn apply_import_plan(&mut self, plan: ImportPlan) -> Result<ImportReport, EngineError> {
        let ImportPlan {
            root,
            entries,
            report,
        } = plan;
        let registry = self.registry_at(&root)?;
        let mut batch = Vec::with_capacity(entries.len());
        let mut created = Vec::new();
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        for entry in entries {
            if entry.heads.is_empty() {
                created.push(entry.entity.to_string());
            } else {
                reads.push(entry.entity.to_string());
            }
            writes.push(entry.entity.to_string());
            batch.push(self.raw_block(
                entry.entity,
                &entry.schema,
                entry.payload,
                &entry.heads,
                &registry,
            )?);
        }
        if !batch.is_empty() {
            // 提交绑定这个根的注册表和驱动：草稿里新装的插件在这里就能算出自己的行，
            // main 的驱动不会被临时换上再换回。
            let target = if root == MAIN_ROOT {
                self.main_target()
            } else {
                self.commit_target(&root, &registry)?
            };
            let encoded: Vec<String> = batch
                .iter()
                .map(|block| Ok(hex(&block.canonical_bytes()?)))
                .collect::<Result<_, EngineError>>()?;
            match root.strip_prefix("draft/").map(str::to_owned) {
                // 草稿导入记成一步可以重放的日志：main 之后动过，apply 重放这批块。
                // 计划之后草稿可能被丢弃：确认它还开着，别在旧路径上新建一个没人管的根。
                Some(draft) => {
                    let _ = self.volume().draft_steps(&draft)?;
                    let deps = self.draft_definition_dep(&draft)?;
                    let step = DraftStepCommit {
                        draft,
                        step: DraftStep {
                            tool: "import".into(),
                            args: json!({ "blocks": encoded }),
                            ok: true,
                            error: None,
                            created,
                            reads,
                            writes,
                            queries: Vec::new(),
                            root_after: None,
                            deps,
                        },
                        now_ms: crate::engine::now_ms(),
                    };
                    target.commit_step(self.volume(), None, CommitBatch::of_blocks(batch), step)?;
                }
                None => {
                    target.commit(self.volume(), None, CommitBatch::of_blocks(batch))?;
                }
            }
        }
        Ok(report)
    }

    /// 从明文目录按差异导入。非破坏性导入里一个坏文件只跳过它自己；
    /// 破坏性导入要求整份输入都能读、能解析，否则整个拒绝。
    pub fn import_text(
        &mut self,
        dir: &Path,
        options: ImportOptions,
    ) -> Result<ImportReport, EngineError> {
        let plan = self.plan_import(dir, &options)?;
        self.apply_import_plan(plan)
    }

    /// 每个数据实体当前的状态。多 Head 时取 Hlc 最新的一个作为内容。
    fn current_entities(&self) -> Result<BTreeMap<EntityId, Current>, EngineError> {
        self.current_entities_at(MAIN_ROOT)
    }

    fn current_entities_at(&self, root: &str) -> Result<BTreeMap<EntityId, Current>, EngineError> {
        let view = self.volume().view(root)?;
        let metadata = self.metadata_at(root)?;
        let mut out = BTreeMap::new();
        for entity in view.entities()? {
            let mut heads = Vec::new();
            for hash in view.heads(&entity)? {
                if let Some(block) = view.block(&hash)? {
                    if !is_runtime_block(&block.header.schema_id) {
                        heads.push(block);
                    }
                }
            }
            if heads.is_empty() {
                continue;
            }
            let Some(latest) = heads.iter().max_by_key(|block| block.header.hlc) else {
                continue;
            };
            let Some(schema) = metadata.schema_of(latest)? else {
                continue;
            };
            let payload = if latest.header.is_tombstone {
                None
            } else {
                Some(CanonicalValue::decode(&latest.payload)?)
            };
            out.insert(
                entity,
                Current {
                    schema,
                    heads,
                    payload,
                },
            );
        }
        Ok(out)
    }

    fn unreadable_entities(&self) -> Result<Vec<(EntityId, String)>, EngineError> {
        let readable = self.current_entities()?;
        let view = self.volume().view(MAIN_ROOT)?;
        let mut out = Vec::new();
        for entity in view.entities()? {
            if readable.contains_key(&entity) {
                continue;
            }
            let mut schema: Option<String> = None;
            let mut any_data = false;
            for hash in view.heads(&entity)? {
                let Some(block) = view.block(&hash)? else {
                    continue;
                };
                if is_runtime_block(&block.header.schema_id) {
                    continue;
                }
                any_data = true;
                schema = Some(block.header.schema_id.to_string());
                break;
            }
            if any_data {
                out.push((
                    entity,
                    format!(
                        "schema `{}` has no loaded plugin",
                        schema.unwrap_or_default()
                    ),
                ));
            }
        }
        Ok(out)
    }

    /// 接在 `heads` 后面、内容为 `payload` 的块；`None` 是 Tombstone。
    fn raw_block(
        &mut self,
        entity: EntityId,
        schema: &VersionedName,
        payload: Option<CanonicalValue>,
        heads: &[Block],
        registry: &crate::Registry,
    ) -> Result<Block, EngineError> {
        let Some(payload) = payload else {
            let [head] = heads else {
                return Err(EngineError::MultipleHeads {
                    entity,
                    heads: heads.len(),
                });
            };
            return self.tombstone(head.hash()?, head);
        };
        let version = registry
            .schema_revision(schema)
            .ok_or_else(|| EngineError::UnknownSchema(schema.to_string()))?;
        let parent_hlcs: Vec<Hlc> = heads.iter().map(|block| block.header.hlc).collect();
        let payload = registry.restamp(schema, &payload)?.encode();
        let block = Block {
            header: BlockHeader {
                entity_id: entity,
                parents: heads.iter().map(Block::hash).collect::<Result<_, _>>()?,
                schema_id: schema.name.clone(),
                schema_version: version,
                hlc: self.next_hlc(&parent_hlcs),
                author: None,
                is_tombstone: false,
            },
            payload,
        };
        Ok(block)
    }
}

fn io(error: std::io::Error) -> EngineError {
    EngineError::Io(error.to_string())
}

fn entity_path(dir: &Path, schema: &VersionedName, entity: EntityId) -> PathBuf {
    let mut path = dir.to_path_buf();
    for part in schema.name.as_str().split('/') {
        path.push(part);
    }
    path.push(format!("{entity}.md"));
    path
}

fn collect_md(dir: &Path, skip: &Path, out: &mut Vec<PathBuf>) -> Result<(), EngineError> {
    if !dir.is_dir() {
        return Err(EngineError::Io(format!(
            "{} is not a readable directory",
            dir.display()
        )));
    }
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let path = entry.map_err(io)?.path();
        if path == skip {
            continue;
        }
        if path.is_dir() {
            collect_md(&path, skip, out)?;
        } else if path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
    Ok(())
}

// ---- 渲染 ---------------------------------------------------------------

fn render(entity: EntityId, schema: &VersionedName, payload: &CanonicalValue) -> String {
    let mut payload = payload.clone();
    let mut body_at = None;
    let mut body = String::new();
    if let CanonicalValue::Map(partitions) = &mut payload {
        for (alias, partition) in partitions.iter_mut() {
            if let CanonicalValue::Map(fields) = partition {
                if let Some(CanonicalValue::String(text)) = fields.get("body") {
                    body = text.clone();
                    fields.remove("body");
                    body_at = Some(format!("{alias}.body"));
                    break;
                }
            }
        }
    }
    let mut head = Map::new();
    head.insert("id".to_owned(), json!(entity.to_string()));
    head.insert("schema".to_owned(), json!(schema.to_string()));
    if let Some(at) = body_at {
        head.insert("body".to_owned(), json!(at));
    }
    head.insert("payload".to_owned(), to_json(&payload));
    let head = serde_json::to_string_pretty(&Value::Object(head)).expect("json");
    format!("---\n{head}\n---\n{body}")
}

pub fn to_json(value: &CanonicalValue) -> Value {
    match value {
        CanonicalValue::Null => Value::Null,
        CanonicalValue::Bool(value) => json!(value),
        CanonicalValue::Int(value) => json!(value),
        // serde_json 总把 f64 写成带小数点或指数的形式，读回来仍是浮点；只有 NaN/∞ 需要标签。
        CanonicalValue::Float(value) => match Number::from_f64(*value) {
            Some(number) => Value::Number(number),
            None => json!({ "$float": value.to_string() }),
        },
        CanonicalValue::String(text) => json!(text),
        CanonicalValue::Bytes(bytes) => json!({ "$bytes": hex(bytes) }),
        CanonicalValue::List(items) => Value::Array(items.iter().map(to_json).collect()),
        CanonicalValue::Map(map) => {
            let object: Map<String, Value> = map
                .iter()
                .map(|(key, value)| (key.clone(), to_json(value)))
                .collect();
            if object.len() == 1 && TAGS.contains(&object.keys().next().unwrap().as_str()) {
                json!({ "$map": Value::Object(object) })
            } else {
                Value::Object(object)
            }
        }
        CanonicalValue::Ref(entity) => json!({ "$ref": entity.to_string() }),
        CanonicalValue::Blob(hash) => json!({ "$blob": hex(hash.as_bytes()) }),
        CanonicalValue::Hlc(hlc) => json!({ "$hlc": [hlc.physical_ms, hlc.logical, hlc.node_id] }),
    }
}

// ---- 解析 ---------------------------------------------------------------

fn parse(text: &str) -> Result<(EntityId, VersionedName, CanonicalValue), String> {
    let rest = text
        .strip_prefix("---\n")
        .ok_or("file must start with a `---` frontmatter line")?;
    let end = rest
        .find("\n---\n")
        .or_else(|| rest.strip_suffix("\n---").map(|head| head.len()));
    let end = end.ok_or("frontmatter is not closed by a `---` line")?;
    let head: Value =
        serde_json::from_str(&rest[..end]).map_err(|error| format!("frontmatter: {error}"))?;
    let body = rest.get(end + 5..).unwrap_or("");
    let id = head["id"].as_str().ok_or("frontmatter needs `id`")?;
    let entity: EntityId = id
        .parse()
        .map_err(|_| format!("`{id}` is not an entity id"))?;
    let schema = head["schema"]
        .as_str()
        .ok_or("frontmatter needs `schema`")?;
    let schema = VersionedName::parse(schema).map_err(|error| error.to_string())?;
    let mut payload = from_json_at(&head["payload"], "payload")?;
    if let Some(at) = head.get("body").and_then(Value::as_str) {
        let (alias, field) = at.split_once('.').ok_or("`body` must be `alias.field`")?;
        let CanonicalValue::Map(partitions) = &mut payload else {
            return Err("payload must be a map".to_owned());
        };
        let partition = partitions
            .entry(alias.to_owned())
            .or_insert_with(|| CanonicalValue::Map(BTreeMap::new()));
        let CanonicalValue::Map(fields) = partition else {
            return Err(format!("payload.{alias} must be a map"));
        };
        fields.insert(field.to_owned(), CanonicalValue::String(body.to_owned()));
    }
    Ok((entity, schema, payload))
}

fn from_json_at(value: &Value, path: &str) -> Result<CanonicalValue, String> {
    Ok(match value {
        Value::Null => CanonicalValue::Null,
        Value::Bool(value) => CanonicalValue::Bool(*value),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                CanonicalValue::Int(int)
            } else if number.is_u64() {
                return Err(format!("{path}: integer exceeds the canonical i64 range"));
            } else {
                CanonicalValue::Float(number.as_f64().ok_or(format!("{path}: bad number"))?)
            }
        }
        Value::String(text) => CanonicalValue::String(text.clone()),
        Value::Array(items) => CanonicalValue::List(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| from_json_at(item, &format!("{path}[{index}]")))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(object) => {
            if object.len() == 1 {
                let (tag, inner) = object.iter().next().unwrap();
                if TAGS.contains(&tag.as_str()) {
                    return tagged(tag, inner, path);
                }
            }
            CanonicalValue::Map(
                object
                    .iter()
                    .map(|(key, item)| {
                        Ok((key.clone(), from_json_at(item, &format!("{path}.{key}"))?))
                    })
                    .collect::<Result<_, String>>()?,
            )
        }
    })
}

fn tagged(tag: &str, inner: &Value, path: &str) -> Result<CanonicalValue, String> {
    let bad = || format!("{path}: malformed `{tag}`");
    Ok(match tag {
        "$ref" => CanonicalValue::Ref(inner.as_str().ok_or_else(bad)?.parse().map_err(|_| bad())?),
        "$bytes" => CanonicalValue::Bytes(unhex(inner.as_str().ok_or_else(bad)?).ok_or_else(bad)?),
        "$blob" => {
            let bytes = unhex(inner.as_str().ok_or_else(bad)?).ok_or_else(bad)?;
            CanonicalValue::Blob(BlobHash::from_bytes(bytes.try_into().map_err(|_| bad())?))
        }
        "$float" => {
            CanonicalValue::Float(inner.as_str().ok_or_else(bad)?.parse().map_err(|_| bad())?)
        }
        "$hlc" => {
            let parts = inner
                .as_array()
                .filter(|parts| parts.len() == 3)
                .ok_or_else(bad)?;
            CanonicalValue::Hlc(Hlc {
                physical_ms: parts[0].as_u64().ok_or_else(bad)?,
                logical: parts[1]
                    .as_u64()
                    .and_then(|v| u16::try_from(v).ok())
                    .ok_or_else(bad)?,
                node_id: parts[2]
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(bad)?,
            })
        }
        "$map" => match inner {
            Value::Object(object) => CanonicalValue::Map(
                object
                    .iter()
                    .map(|(key, item)| {
                        Ok((key.clone(), from_json_at(item, &format!("{path}.{key}"))?))
                    })
                    .collect::<Result<_, String>>()?,
            ),
            _ => return Err(bad()),
        },
        _ => return Err(bad()),
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

/// 把规范值读回 JSON。入口给 surface 用：和导出/`get` 是同一套标签。
pub fn from_json(value: &Value) -> Result<CanonicalValue, String> {
    from_json_at(value, "value")
}
