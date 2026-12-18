//! 给 AI 的自省与给 UI 的元数据目录。
//!
//! `describe` 是 AI 的汇总入口：轻目录 + 问题 + 写插件指南，一次带回。
//! `catalog` 是 UI 的启动目录：同样的清单，不带写作指南与完整字段类型，
//! 详情按需用 `schema_info` / `trait_info` / `projection_info` 单取。
//! 三个 surface（HTTP / MCP / FFI）都说这些形状，见 `synap-surface::Library`。

use std::collections::BTreeMap;

use serde_json::{json, Value};
use synap_core::{Block, BlockHash, CanonicalValue, EntityId, SchemaId};

use crate::engine::{is_runtime_block, schema_for_block, Engine, EngineError};
use crate::registry::Registry;
use crate::revision::{self, DefKey};
use crate::text::to_json;
use crate::types::{TypeSpec, VersionedName};

/// 写插件的最小说明，随 `describe` 一起给 AI。它本身就是一个能加载的插件（测试保证）。
pub const AUTHORING_GUIDE: &str = r#"-- A plugin is one Lua file. Every declaration is `keyword "id" { fields }`; ids are nominal.
-- Functions are pure: projection inputs are an entity, an upstream row or a joined pair, never a database handle.
-- The only injected value is `ctx.now`: the write's Hlc, passed to construct and write methods.
plugin "me.course" { api = 1 }                       -- id; names you declare must not use std/ or sys/
schema "me.course/grade" {                            -- entity type, default major @1
  compose = { title = "std/Title@1", tags = "std/Tags@1?" },  -- reuse std components; `?` = optional
  fields  = { score = "float", credits = "float", note = "text?", scored_at = "i64?" },
  args    = { title = "text", score = "float", credits = "float", tags = "[text]?", note = "text?" },
  construct = function(args, ctx)                     -- a plain constructor: args in, flat record out
    return {
      title = args.title, tags = args.tags, note = args.note,
      score = args.score, credits = args.credits,
      scored_at = ctx.now.physical_ms,                -- callers cannot fill this in
    }
  end,
}
-- With `construct`, `args` is the whole input surface: unknown keys and missing required ones fail
-- before Lua runs, and the returned record is checked for required components and fields.
-- Without `construct`, required components are built from args by their own constructors (permissive).
-- `schema` can advertise an entry: subject names the ref argument the host binds to A.
-- provides is the Trait on B; requires, when present, is a Trait on A. Example:
--   compose = { check = "std/Check@1", attachment = "std/Attachment@1" },
--   args = { subject = "ref" },
--   entry = { label = "Check", subject = "subject", provides = "std/Checkable@1" },
--   construct = function(a) return { subject = a.subject, done = false } end,
-- Use the built-in std/check@1 for this case. Add your own carrier for different behavior.
-- Use attach(entity, trait, args) for a new B. Never include the bound subject in args.
-- A component can delegate by name or supply impl = { ["ns/Trait@1"] = { extract = ...,
-- method = ... } }. Its functions receive just that component's fields.
-- `map` is an open string-keyed map preserving canonical types and explicit null: std/record@1 has
-- optional `body` (text) and `attributes` (map), at least one non-empty; std/Attributes@1 reads
-- `attributes` and offers patch({values:map}) (whole top-level key upsert, explicit null kept) and
-- remove({key:text}). Entities attach through std/AttachedTo@1 `subject` (ref); projection
-- std/attachments has key prefix [{"$ref": A}] and cover carrying `id` = B's ref.
trait "me.course/Graded@1" { read = { score = "float" }, write = { rescore = { args = { score = "float" } } } }
impl "me.course/Graded@1" {                          -- the capability the record can be used as
  schema = "me.course/grade@1",                      -- which schema gets this impl
  extract = function(r) return { score = r.score } end,   -- every non-optional `read` field
  rescore = function(r, a, ctx) r.score = a.score; return r end,   -- ctx may be ignored
}
projection "me.course/failing" {
  from = "me.course/Graded@1",                       -- source is a trait, never a schema
  filter = function(t) return t.Graded.score < 60 end,          -- t.<TraitShortName>, t.id
  map = function(t) return { t.Graded.score }, { id = t.id, title = t.Titled and t.Titled.title } end,
  index = true,                                      -- key tuple (scalars only), covering value
}
-- Or use from = { projection = "ns/left" }: t.key (tuple) and t.value (cover).
-- Add join = { projection = "ns/right", on = 1 } to pair equal first key components;
-- t.left and t.right each have key/value. distinct = true merges equal mapped (key,value).
-- aggregate = "sum" folds signed integer covers by the full key into one { count, sum } row.
-- It cannot combine with distinct. A private sum read by another projection is stored.
-- Use t["std/Titled@1"] for an exact `from` trait: nil if undeclared, false if absent on this instance.
-- std/Searchable@1 can expose title, corpus and tags. An empty result opts out of search and recall.
-- synap.segments(text) returns {start, text, length} rows. synap.frequencies(segment.text) returns {term, count} pairs.
-- index = false declares a plugin-local intermediate, not a query or view source.
-- A `view` is pure UI data: `render` must be a ui.* tree, never a Lua function.
-- To publish a workspace page when synap.workspace/page@1 is installed, construct it in the
-- same draft with { title, projection, position?, view_id? }. Query synap.workspace/pages to
-- find existing entries and verify registration. Internal projections need no page.
-- Clients list views from `catalog.views` and fetch one by id (`/v1/views`).
-- view "me.course/failing_card@1" {
--   match   = { projection = "me.course/failing" }, -- at least one of schema/projection/traits
--   slot    = "body",                               -- root|lead|title|meta|body|media|figures|trail|children
--   density = { "card", "page" },                   -- chip|row|card|page
--   label   = "Failing grades",
--   render  = ui.col({ gap = "sm" }, {
--     ui.text(ui.get("row.title"), { role = "title", max_lines = 1 }),
--     ui.text(ui.get("row.id"), { role = "caption" }),
--   }),
--   doc     = "Courses below the pass mark.",
-- }
-- ui.* vocabulary (all pure data nodes):
--   value    ui.get(path) ui.arg(name) ui.density() ui.param(name)
--   expr     ui.coalesce(..) ui.fmt("{0}", ..) ui.eq/ne/gt/gte/lt/lte(a, b)
--            ui.and_(..) ui.or_(..) ui.not_(expr)
--   control  ui.when(cond, then_, else_) ui.switch(expr, cases, default) ui.each(list, var, item)
--   layout   ui.col({gap, align}, children) ui.row({gap, align, wrap}, children)
--            ui.section({title, collapsible}, child)
--   text     ui.text(expr, {role, max_lines}) ui.markdown(expr) ui.badge(expr, {tone}) ui.tag_list(expr)
--   data     ui.metric({label, value, unit}) ui.progress({value, max}) ui.bar_chart({items, label, value})
--            ui.sparkline({points}) ui.media({blob})
--   input    ui.button({label, icon, kind, on_tap}) ui.toggle({value, label, on_change})
--            ui.stars({value, max, on_change}) ui.select({value, options, on_change})
--   actions  ui.call(trait, method, args) ui.construct(schema, prefill) ui.open(ref_expr)
--   compose  ui.embed({ref, density}) ui.container({projection, key_prefix, lens, item_density})
-- gap: xs|sm|md|lg  align: start|center|end|stretch  role: title|subtitle|body|caption|code
-- tone: neutral|accent|ok|warn|danger  kind: primary|secondary|ghost|danger
-- No os/io/time/random/coroutine; pairs() is sorted. Invalid sums abort the write, not just one row."#;

impl Engine {
    /// 库里的全部定义和每个 Schema 的实体数。
    pub fn describe(&self) -> Result<Value, EngineError> {
        self.describe_root(synap_store::MAIN_ROOT)
    }

    /// 同一份汇总，读 `root` 那份根；草稿也返回完整形状。
    /// 定义、实体数、版本统计都按这份根解释；`issues` 是引擎诊断，不按根区分。
    fn describe_root(&self, root: &str) -> Result<Value, EngineError> {
        let metadata = self.metadata_at(root)?;
        let registry = metadata.registry();
        let traits: Vec<Value> = registry
            .definitions()
            .traits()
            .map(|(plugin, def)| trait_detail_entry(plugin.id(), def))
            .collect();
        let components: Vec<Value> = registry
            .definitions()
            .components()
            .map(|(plugin, def)| component_entry(plugin.id(), def))
            .collect();
        let schemas: Vec<Value> = registry
            .definitions()
            .schemas()
            .map(|(plugin, def)| schema_entry(registry, plugin.id(), def, &metadata.counts))
            .collect();
        let mut projections: Vec<Value> = vec![sys_timeline_entry(), sys_backlinks_entry()];
        projections.extend(
            registry
                .projection_metas()
                .into_iter()
                .map(|meta| projection_entry(registry, meta)),
        );
        let views: Vec<Value> = registry
            .definitions()
            .views()
            .map(|(plugin, def)| view_index_entry(registry, plugin.id(), def))
            .collect();
        Ok(json!({
            "plugins": metadata.plugins()?,
            "traits": traits,
            "components": components,
            "schemas": schemas,
            "projections": projections,
            "views": views,
            "issues": self.issues_json(),
            "authoring_guide": AUTHORING_GUIDE,
        }))
    }

    /// 读一份草稿的定义。`root` 为 main 时和 [`describe`](Self::describe) 相同。
    /// 草稿不存在或已丢弃时返回缺失错误，不回一份空库样子的结果。
    pub fn describe_at(&self, root: &str) -> Result<Value, EngineError> {
        let mut value = self.describe_root(root)?;
        if root != synap_store::MAIN_ROOT {
            value["root"] = json!(root);
        }
        Ok(value)
    }

    /// UI 的启动目录：插件、Trait、Schema、投影的一行清单 + 问题 + 迁移状态。
    /// 不带完整字段类型与写作指南；详情用下面的三个单取接口按需拿。
    /// `describe` 是 AI 的汇总入口，形状保持不变。
    pub fn catalog(&self) -> Result<Value, EngineError> {
        self.catalog_at(synap_store::MAIN_ROOT)
    }

    /// [`catalog`](Self::catalog) 的按根版本：草稿审阅页传草稿的根，普通页面读 main。
    /// `issues` 是引擎诊断，不按根分开；其余行都只收这份根的插件、定义与实体数。
    pub fn catalog_at(&self, root: &str) -> Result<Value, EngineError> {
        let metadata = self.metadata_at(root)?;
        let registry = metadata.registry();
        let traits: Vec<Value> = registry
            .definitions()
            .traits()
            .map(|(plugin, def)| {
                json!({ "id": def.id.to_string(), "plugin": plugin.id(), "doc": def.doc })
            })
            .collect();
        let schemas: Vec<Value> = registry
            .definitions()
            .schemas()
            .map(|(plugin, def)| {
                let mut row = json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "traits": registry.schema_traits(&def.id)
                        .into_iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                    "entities": metadata.counts.get(&def.id.name.to_string()).copied().unwrap_or(0),
                });
                if let Some(entry) = &def.entry {
                    row["entry"] = construct_entry_json(entry);
                }
                row
            })
            .collect();
        let mut projections: Vec<Value> = vec![sys_timeline_entry(), sys_backlinks_entry()];
        projections.extend(
            registry
                .projection_metas()
                .into_iter()
                .map(|meta| projection_entry(registry, meta)),
        );
        let views: Vec<Value> = registry
            .definitions()
            .views()
            .map(|(plugin, def)| view_index_entry(registry, plugin.id(), def))
            .collect();
        let components: Vec<_> = registry.definitions().components().map(|(plugin, def)| {
            json!({ "id": def.id.to_string(), "plugin": plugin.id(), "doc": def.doc })
        }).collect();
        let implementations: Vec<_> = registry
            .definitions()
            .plugins()
            .iter()
            .flat_map(|plugin| {
                plugin.declarations().impls.iter().map(move |def| json!({
                "id": format!("{} → {}", def.schema, def.trait_id), "plugin": plugin.id(),
                "schema": def.schema.to_string(), "trait": def.trait_id.to_string(), "doc": def.doc,
                "methods": def.methods.keys().collect::<Vec<_>>()
            }))
            })
            .collect();
        Ok(json!({
            "plugins": metadata.plugins()?,
            "traits": traits,
            "components": components,
            "implementations": implementations,
            "schemas": schemas,
            "projections": projections,
            "views": views,
            "issues": self.issues_json(),
        }))
    }

    /// Read one component's fields and capabilities on the selected root.
    pub fn component_info_at(&self, root: &str, id: &str) -> Result<Value, EngineError> {
        let id = VersionedName::parse(id)?;
        let draft = self.registry_on(root)?;
        let registry = draft.as_ref().unwrap_or_else(|| self.registry());
        for (plugin, def) in registry.definitions().components() {
            if def.id == id {
                return Ok(component_entry(plugin.id(), def));
            }
        }
        Err(crate::error::PluginError::manifest(format!("component `{id}` is unknown")).into())
    }

    /// Export the Lua reconstructed from the definitions active on this root.
    pub fn plugin_source_at(&self, root: &str, id: &str) -> Result<Value, EngineError> {
        let draft = self.registry_on(root)?;
        let registry = draft.as_ref().unwrap_or_else(|| self.registry());
        let plugin = registry
            .definitions()
            .plugins()
            .iter()
            .find(|p| p.id() == id)
            .ok_or_else(|| EngineError::UnknownPlugin(id.to_owned()))?;
        let source =
            std::str::from_utf8(plugin.source()).map_err(|err| EngineError::Io(err.to_string()))?;
        Ok(json!({ "id": id, "source": source }))
    }

    /// 一个 Schema 的完整定义：组件组合、自有字段、`construct` 输入面、能力。
    /// `name` 形如 `mem/note@1`，必须带大版本。
    pub fn schema_info(&self, name: &str) -> Result<Value, EngineError> {
        self.schema_info_at(synap_store::MAIN_ROOT, name)
    }

    /// [`schema_info`](Self::schema_info) 的按根版本。
    pub fn schema_info_at(&self, root: &str, name: &str) -> Result<Value, EngineError> {
        let id = crate::types::VersionedName::parse(name)?;
        let metadata = self.metadata_at(root)?;
        for (plugin, def) in metadata.registry().definitions().schemas() {
            if def.id == id {
                return Ok(schema_entry(
                    metadata.registry(),
                    plugin.id(),
                    def,
                    &metadata.counts,
                ));
            }
        }
        Err(EngineError::UnknownSchema(name.to_owned()))
    }

    /// 一个 Trait 的完整定义：读取形状、写方法签名与文档。
    /// `name` 形如 `std/Titled@1`，必须带大版本。
    pub fn trait_info(&self, name: &str) -> Result<Value, EngineError> {
        self.trait_info_at(synap_store::MAIN_ROOT, name)
    }

    /// [`trait_info`](Self::trait_info) 的按根版本。
    pub fn trait_info_at(&self, root: &str, name: &str) -> Result<Value, EngineError> {
        let id = crate::types::parse_trait(name)?;
        let draft = self.registry_on(root)?;
        let registry = draft.as_ref().unwrap_or_else(|| self.registry());
        for (plugin, def) in registry.definitions().traits() {
            if def.id == id {
                return Ok(trait_detail_entry(plugin.id(), def));
            }
        }
        Err(crate::error::PluginError::manifest(format!("trait `{name}` is unknown")).into())
    }

    /// 一个投影的静态位置：名字、所属插件、实体源或上游投影。
    pub fn projection_info(&self, name: &str) -> Result<Value, EngineError> {
        self.projection_info_at(synap_store::MAIN_ROOT, name)
    }

    /// [`projection_info`](Self::projection_info) 的按根版本。
    pub fn projection_info_at(&self, root: &str, name: &str) -> Result<Value, EngineError> {
        let draft = self.registry_on(root)?;
        if name == crate::SYS_BACKLINKS {
            return Ok(sys_backlinks_entry());
        }
        if name == crate::engine::SYS_TIMELINE {
            return Ok(sys_timeline_entry());
        }
        let registry = draft.as_ref().unwrap_or_else(|| self.registry());
        for meta in registry.projection_metas() {
            if meta.name == name {
                return Ok(projection_entry(registry, meta));
            }
        }
        Err(EngineError::UnknownProjection(name.to_owned()))
    }

    /// 一条声明式视图的完整定义：匹配条件、槽位、密度与规范化 `render` AST。
    /// `id` 形如 `coffee/brew_card@1`，必须带大版本。
    pub fn view_info(&self, id: &str) -> Result<Value, EngineError> {
        self.view_info_at(synap_store::MAIN_ROOT, id)
    }

    /// [`view_info`](Self::view_info) 的按根版本：目录只给轻量索引，这里按需带出 UI 树。
    pub fn view_info_at(&self, root: &str, id: &str) -> Result<Value, EngineError> {
        let want = crate::types::VersionedName::parse(id)?;
        let draft = self.registry_on(root)?;
        let registry = draft.as_ref().unwrap_or_else(|| self.registry());
        for (plugin, def) in registry.definitions().views() {
            if def.id == want {
                return Ok(view_detail_entry(registry, plugin.id(), def));
            }
        }
        Err(EngineError::UnknownView(id.to_owned()))
    }

    /// 问题清单：UI 的待处理/冲突中心与 AI 共用同一份。
    fn issues_json(&self) -> Vec<Value> {
        self.issues()
            .into_iter()
            .map(|issue| json!({ "subject": issue.subject, "message": issue.message }))
            .collect()
    }

    /// 一个实体：Schema、平坦字段、当前具备的能力值、版本历史。
    pub fn get_entity(&self, entity: EntityId) -> Result<Value, EngineError> {
        self.get_entity_at(synap_store::MAIN_ROOT, entity)
    }

    /// 读一个实体，定义按 `root` 解释。草稿不存在 / 已丢弃时先报缺失。
    pub fn get_entity_at(&self, root: &str, entity: EntityId) -> Result<Value, EngineError> {
        let draft_registry = self.registry_on(root)?;
        let registry = draft_registry.as_ref().unwrap_or_else(|| self.registry());
        let view = self.volume().view(root)?;
        let mut heads = Vec::new();
        for hash in view.heads(&entity)? {
            if let Some(block) = view.block(&hash)? {
                heads.push(block);
            }
        }
        let latest = heads
            .iter()
            .max_by_key(|block| block.header.hlc)
            .ok_or(EngineError::EntityNotFound(entity))?
            .clone();
        let mut history = Vec::new();
        let mut cursor = Some(latest.clone());
        while let Some(block) = cursor.take() {
            if history.len() >= 50 {
                break;
            }
            history.push(json!({
                "block": block.hash()?.to_string(),
                "at_ms": block.header.hlc.physical_ms,
                "deleted": block.header.is_tombstone,
            }));
            if let Some(parent) = block.header.parents.first() {
                cursor = view.block(parent)?;
            }
        }
        let schema = if root == synap_store::MAIN_ROOT {
            self.schema_of(&latest)?
        } else {
            registry.sole_schema(&latest.header.schema_id)
        };
        let mut out = json!({
            "id": entity.to_string(),
            "schema_id": latest.header.schema_id.to_string(),
            "deleted": latest.header.is_tombstone,
            "heads": heads.len(),
            "history": history,
        });
        if latest.header.is_tombstone {
            return Ok(out);
        }
        let Some(schema) = schema else {
            out["error"] = json!("its plugin is not loaded");
            return Ok(out);
        };
        out["schema"] = json!(schema.to_string());
        let payload = CanonicalValue::decode(&latest.payload)?;
        let fields = registry.fields(&schema, &payload)?;
        out["fields"] = to_json(&CanonicalValue::Map(fields));
        let mut traits = serde_json::Map::new();
        for trait_id in registry.schema_traits(&schema) {
            match registry.extract(&schema, &trait_id, &payload) {
                Ok(Some(value)) => {
                    traits.insert(trait_id.to_string(), to_json(&value));
                }
                Ok(None) => {}
                Err(error) => {
                    traits.insert(trait_id.to_string(), json!({ "error": error.to_string() }));
                }
            }
        }
        out["traits"] = Value::Object(traits);
        Ok(out)
    }

    /// 这个根上的注册表：main 用引擎缓存的（`None`），草稿按它自己的定义现建。
    /// 未知 / 已丢弃的草稿在这里就报错，不会得到一个空库样子的注册表。
    pub(crate) fn registry_on(&self, root: &str) -> Result<Option<Registry>, EngineError> {
        self.check_draft_root(root)?;
        if root == synap_store::MAIN_ROOT {
            Ok(None)
        } else {
            Ok(Some(self.registry_at(root)?))
        }
    }

    /// 一份根上的元数据事实：定义、每个 Schema 的实体数、各插件指纹与版本归属。
    ///
    /// main 直接借引擎缓存的注册表，草稿才按自己的定义现建；两种根都只扫一次实体头。
    /// `catalog`、`describe`、`version_facts` 都读这一份，不各自重复扫；也不驻留，
    /// 每次调用按所选根现算，所以 main 在草稿打开之后推进不会被带进来。
    pub(crate) fn metadata_at(&self, root: &str) -> Result<RootMetadata<'_>, EngineError> {
        let draft = self.registry_on(root)?;
        let view = self.volume().view(root)?;
        let registry = draft.as_ref().unwrap_or_else(|| self.registry());
        // 一次扫实体：Schema 实体数与版本统计同出一份头块。
        let (counts, heads) = scan_root(&view)?;
        let (fingerprints, versions) = metadata_versions(registry, &heads);
        Ok(RootMetadata {
            main: self.registry(),
            draft,
            fingerprints,
            versions,
            counts,
            heads,
        })
    }
}

/// 一份根上的元数据：注册表、插件指纹、Schema 实体数、版本统计。
///
/// 详情与目录都从这里取，形状只有一份；不驻留，也不跨根复用。
pub(crate) struct RootMetadata<'a> {
    /// main 时用引擎缓存的注册表；草稿用 `draft` 里现建的那份。
    main: &'a Registry,
    draft: Option<Registry>,
    fingerprints: BTreeMap<String, BlockHash>,
    versions: BTreeMap<BlockHash, String>,
    counts: SchemaCounts,
    /// 扫描时记下的 `(Schema, 修订)`。版本统计按需从它算：单项详情不用付这笔钱。
    heads: SchemaHeads,
}

/// 一份根上各 Schema 的实体数（各实体 Hlc 最新、未删除的头）。
type SchemaCounts = BTreeMap<String, usize>;
/// 一份根上所有非运行时头块的 `(Schema, 修订)`。
type SchemaHeads = Vec<(SchemaId, BlockHash)>;

impl RootMetadata<'_> {
    /// Resolve a data block using definitions and revisions from this root.
    pub(crate) fn schema_of(&self, block: &Block) -> Result<Option<VersionedName>, EngineError> {
        schema_for_block(
            &self.versions,
            self.registry().definitions(),
            &block.header.schema_id,
            block.header.schema_version,
        )
    }

    /// 这份根上的注册表。main 用引擎缓存的，草稿按它自己的定义现建。
    pub(crate) fn registry(&self) -> &Registry {
        self.draft.as_ref().unwrap_or(self.main)
    }

    /// 各插件版本的实体数、`current`、`deprecated`，按 `(插件, 修订)` 排好。
    pub(crate) fn version_facts(&self) -> Result<Vec<Value>, EngineError> {
        version_facts(self.registry(), &self.versions, &self.heads)
    }

    /// 插件一行的清单：指纹与各版本的实体数。只收这份根的事实。
    fn plugins(&self) -> Result<Vec<Value>, EngineError> {
        Ok(plugin_entries(
            self.registry()
                .definitions()
                .plugins()
                .iter()
                .map(|plugin| plugin.id()),
            &self.fingerprints,
            &self.version_facts()?,
        ))
    }
}

/// 各插件指纹与 Schema 修订归属。当前定义给出大部分事实；定义树里已经换掉、
/// 但实体头上还引用着的旧修订，在同一份根上按「该 Schema 只有一个大版本」归属。
fn metadata_versions(
    registry: &Registry,
    heads: &[(SchemaId, BlockHash)],
) -> (BTreeMap<String, BlockHash>, BTreeMap<BlockHash, String>) {
    let mut plugins = BTreeMap::new();
    let mut versions = BTreeMap::new();
    for plugin in registry.definitions().plugins() {
        plugins.insert(
            plugin.id().to_owned(),
            revision::fingerprint(plugin.records()),
        );
        for record in plugin.records() {
            if record.schema_name().is_some() {
                versions.insert(
                    BlockHash::from_bytes(record.revision()),
                    plugin.id().to_owned(),
                );
            }
        }
    }
    for (schema_id, version) in heads {
        if versions.contains_key(version) {
            continue;
        }
        let mut owner: Option<String> = None;
        let mut ambiguous = false;
        for (plugin, def) in registry.definitions().schemas() {
            if def.id.name != *schema_id {
                continue;
            }
            if owner.is_some() {
                ambiguous = true;
                break;
            }
            owner = Some(plugin.id().to_owned());
        }
        if !ambiguous {
            if let Some(owner) = owner {
                versions.insert(*version, owner);
            }
        }
    }
    (plugins, versions)
}

/// 每个插件版本的实体数：谁还是当前版本，谁只剩旧数据。
fn version_facts(
    registry: &Registry,
    versions: &BTreeMap<BlockHash, String>,
    heads: &[(SchemaId, BlockHash)],
) -> Result<Vec<Value>, EngineError> {
    let mut counts: BTreeMap<(String, BlockHash, bool), u64> = BTreeMap::new();
    for (schema_id, version) in heads {
        let Some(plugin) = versions.get(version) else {
            continue;
        };
        let Some(schema) = schema_for_block(versions, registry.definitions(), schema_id, *version)?
        else {
            continue;
        };
        let current = registry.schema_revision(&schema) == Some(*version);
        *counts
            .entry((plugin.clone(), *version, current))
            .or_default() += 1;
    }
    Ok(counts
        .into_iter()
        .map(|((plugin, version, current), entities)| {
            json!({
                "plugin": plugin,
                "version": version.to_string(),
                "entities": entities,
                "current": current,
                "deprecated": !current && entities > 0,
            })
        })
        .collect())
}

/// 一份根的一次扫描：每个 Schema 的实体数（各实体 Hlc 最新、未删除的头），
/// 以及所有非运行时头块的 `(Schema, 修订)`（版本统计按全部头，不分叉、不看删除）。
fn scan_root(view: &synap_store::View) -> Result<(SchemaCounts, SchemaHeads), EngineError> {
    let mut counts: SchemaCounts = BTreeMap::new();
    let mut heads: SchemaHeads = Vec::new();
    for entity in view.entities()? {
        let mut latest: Option<Block> = None;
        for hash in view.heads(&entity)? {
            let Some(block) = view.block(&hash)? else {
                continue;
            };
            if is_runtime_block(&block.header.schema_id) {
                continue;
            }
            if !block.header.schema_version.is_zero() {
                heads.push((block.header.schema_id.clone(), block.header.schema_version));
            }
            if latest
                .as_ref()
                .is_none_or(|current: &Block| block.header.hlc > current.header.hlc)
            {
                latest = Some(block);
            }
        }
        if let Some(block) = latest.filter(|block| !block.header.is_tombstone) {
            *counts
                .entry(block.header.schema_id.to_string())
                .or_insert(0) += 1;
        }
    }
    Ok((counts, heads))
}

fn types(map: &BTreeMap<String, TypeSpec>) -> Value {
    Value::Object(
        map.iter()
            .map(|(name, spec)| (name.clone(), json!(spec.describe())))
            .collect(),
    )
}

/// 插件一行：指纹与各版本的实体数。只收已选根的事实，不混 main。
/// 顺序沿用注册表里的插件声明顺序，不重排。
fn plugin_entries<'a>(
    ordered_ids: impl Iterator<Item = &'a str>,
    fingerprints: &BTreeMap<String, BlockHash>,
    version_facts: &[Value],
) -> Vec<Value> {
    ordered_ids
        .map(|id| {
            json!({
                "id": id,
                "version": fingerprints.get(id).map(|hash| hash.to_string()),
                "versions": version_facts
                    .iter()
                    .filter(|fact| fact["plugin"] == id)
                    .cloned()
                    .collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn component_entry(plugin: &str, def: &crate::manifest::ComponentDef) -> Value {
    json!({
        "id": def.id.to_string(), "plugin": plugin, "doc": def.doc,
        "fields": types(&def.fields),
        "traits": def.traits.iter().map(ToString::to_string).collect::<Vec<_>>(),
    })
}

/// Schema 完整详情：`describe` 与 `schema_info` 共用同一份形状。
fn schema_entry(
    registry: &crate::registry::Registry,
    plugin_id: &str,
    def: &crate::manifest::SchemaDef,
    counts: &BTreeMap<String, usize>,
) -> Value {
    let mut construct = def.construct_args.as_ref().map(|args| json!({
        "args": types(args),
        "returns": "flat record of component fields and own fields; required ones must be present",
    }));
    if let Some(entry) = &def.entry {
        if let Some(construct) = construct.as_mut() {
            construct["entry"] = construct_entry_json(entry);
        }
    }
    json!({
        "id": def.id.to_string(),
        "plugin": plugin_id,
        "doc": def.doc,
        "components": def.compose.iter().map(|(alias, component)| {
            (alias.clone(), json!({
                "component": component.name.to_string(),
                "optional": component.optional,
            }))
        }).collect::<serde_json::Map<_, _>>(),
        "fields": types(&def.fields),
        "construct": construct,
        "traits": registry.schema_traits(&def.id)
            .into_iter().map(|t| t.to_string()).collect::<Vec<_>>(),
        "entities": counts.get(&def.id.name.to_string()).copied().unwrap_or(0),
    })
}

/// 构造入口的公开形状：只带实际声明的可选字段。
fn construct_entry_json(entry: &crate::manifest::ConstructEntry) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("label".to_owned(), json!(entry.label));
    object.insert("subject".to_owned(), json!(entry.subject));
    if let Some(prefill) = &entry.prefill {
        object.insert("prefill".to_owned(), json!(prefill));
    }
    if let Some(requires) = &entry.requires {
        object.insert("requires".to_owned(), json!(requires.to_string()));
    }
    if let Some(provides) = &entry.provides {
        object.insert("provides".to_owned(), json!(provides.to_string()));
    }
    Value::Object(object)
}

/// Trait 完整详情：`describe` 与 `trait_info` 共用同一份形状。
fn trait_detail_entry(plugin_id: &str, def: &crate::manifest::TraitDef) -> Value {
    json!({
        "id": def.id.to_string(),
        "plugin": plugin_id,
        "doc": def.doc,
        "read": types(&def.read),
        "write": def.write.iter().map(|(name, method)| {
            (name.clone(), json!({ "args": types(&method.args), "doc": method.doc }))
        }).collect::<serde_json::Map<_, _>>(),
    })
}

/// 投影静态位置：目录、详情、`describe` 共用同一份形状。
fn sys_timeline_entry() -> Value {
    json!({
        "name": crate::engine::SYS_TIMELINE,
        "plugin": "sys",
        "from": "*",
        "doc": "系统内置时间流：按最新写入时间倒序收录全库所有实体",
    })
}

fn sys_backlinks_entry() -> Value {
    json!({"name":crate::SYS_BACKLINKS, "plugin":"sys", "from":"*",
        "doc":"按目标引用前缀 [{\"$ref\":\"UUID\"}] 反查所有引用者，兼容 UUID 文本。行中 id 是引用者，field 是引用字段；业务挂载查 std/attachments。"})
}

fn projection_entry(registry: &Registry, meta: crate::registry::ProjectionMeta) -> Value {
    let def = registry.definitions().projection_def(&meta);
    let from = if let Some(name) = &def.upstream {
        json!({"projection": name})
    } else if meta.traits.len() == 1 {
        json!(meta.traits[0].to_string())
    } else {
        json!(meta
            .traits
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>())
    };
    let mut entry = json!({ "name": meta.name, "plugin": meta.plugin_id, "from": from });
    if let Some((name, on)) = &def.join {
        entry["join"] = json!({"projection": name, "on": on});
    }
    if def.distinct {
        entry["distinct"] = json!(true);
    }
    if def.aggregate == Some(crate::manifest::Aggregate::Sum) {
        entry["aggregate"] = json!("sum");
    }
    entry
}

/// 视图的匹配条件：索引、详情、`describe` 共用同一份形状。
fn view_match_entry(def: &crate::manifest::ViewDef) -> Value {
    json!({
        "schema": def.match_spec.schema.as_ref().map(ToString::to_string),
        "projection": def.match_spec.projection.clone(),
        "traits": def.match_spec.traits.iter().map(ToString::to_string).collect::<Vec<_>>(),
    })
}

/// 这条视图在本根上的修订（十六进制）。视图总是有记录，缺了只可能是没装。
fn view_revision(registry: &Registry, def: &crate::manifest::ViewDef) -> Option<String> {
    registry
        .record(&DefKey::View(def.id.clone()))
        .map(|record| revision::revision_hex(&record.revision()))
}

/// 视图轻量索引：目录与 `describe` 共用，不带 `render` UI 树。
fn view_index_entry(registry: &Registry, plugin_id: &str, def: &crate::manifest::ViewDef) -> Value {
    json!({
        "id": def.id.to_string(),
        "plugin": plugin_id,
        "revision": view_revision(registry, def),
        "slot": def.slot.as_str(),
        "density": def.densities.iter().map(|density| density.as_str()).collect::<Vec<_>>(),
        "label": def.label.clone(),
        "match": view_match_entry(def),
        "doc": def.doc.clone(),
    })
}

/// 单条视图详情：轻量索引 + 规范化 `render` AST。
fn view_detail_entry(
    registry: &Registry,
    plugin_id: &str,
    def: &crate::manifest::ViewDef,
) -> Value {
    let mut entry = view_index_entry(registry, plugin_id, def);
    entry["render"] = to_json(&def.render);
    entry
}
