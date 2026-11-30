//! 给 AI 的自省与给 UI 的元数据目录。
//!
//! `describe` 是 AI 的汇总入口：轻目录 + 问题 + 写插件指南，一次带回。
//! `catalog` 是 UI 的启动目录：同样的清单，不带写作指南与完整字段类型，
//! 详情按需用 `schema_info` / `trait_info` / `projection_info` 单取。
//! 三个 surface（HTTP / MCP / FFI）都说这些形状，见 `synap-surface::Library`。

use std::collections::BTreeMap;

use serde_json::{json, Value};
use synap_core::{Block, CanonicalValue, EntityId};

use crate::engine::{is_runtime_block, Engine, EngineError};
use crate::text::to_json;
use crate::types::TypeSpec;

/// 写插件的最小说明，随 `describe` 一起给 AI。它本身就是一个能加载的插件（测试保证）。
pub const AUTHORING_GUIDE: &str = r#"-- A plugin is one Lua file. Every function is a pure function of one record.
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
trait "me.course/Graded@1" { read = { score = "float" }, write = { rescore = { args = { score = "float" } } } }
impl("me.course/Graded@1", "me.course/grade@1", {
  extract = function(r) return { score = r.score } end,
  rescore = function(r, a, ctx) r.score = a.score; return r end,   -- ctx may be ignored
})
projection "me.course/failing" {
  from("me.course/Graded@1")                                     -- source is a trait, never a schema
    :filter(function(t) return t.Graded.score < 60 end)          -- t.<TraitShortName>, t.id
    :map(function(t) return { t.Graded.score }, { id = t.id, title = t.Titled and t.Titled.title } end)
    :index()                                                     -- key tuple (scalars only), covering value
}
-- No os/io/time/random/coroutine; pairs() is sorted. Errors in one entity never block the vault."#;

impl Engine {
    /// 库里的全部定义和每个 Schema 的实体数。
    pub fn describe(&self) -> Result<Value, EngineError> {
        let defs = self.registry().definitions_arc();
        let counts = self.schema_counts()?;
        let version_facts = self.version_facts()?;
        let mut plugins = Vec::new();
        for plugin in defs.plugins() {
            plugins.push(json!({
                "id": plugin.id(),
                "version": self.plugin_version(plugin.id()).map(|hash| hash.to_string()),
                "versions": version_facts
                    .iter()
                    .filter(|fact| fact["plugin"] == plugin.id())
                    .cloned()
                    .collect::<Vec<_>>(),
            }));
        }
        let traits: Vec<Value> = defs
            .traits()
            .map(|(plugin, def)| {
                json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "read": types(&def.read),
                    "write": def.write.iter().map(|(name, method)| {
                        (name.clone(), json!({ "args": types(&method.args), "doc": method.doc }))
                    }).collect::<serde_json::Map<_, _>>(),
                })
            })
            .collect();
        let components: Vec<Value> = defs
            .components()
            .map(|(plugin, def)| {
                json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "fields": types(&def.fields),
                    "traits": def.traits.iter().map(ToString::to_string).collect::<Vec<_>>(),
                })
            })
            .collect();
        let schemas: Vec<Value> = defs
            .schemas()
            .map(|(plugin, def)| {
                let id = def.id.clone();
                json!({
                    "id": id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "components": def.compose.iter().map(|(alias, component)| {
                        (alias.clone(), json!({
                            "component": component.name.to_string(),
                            "optional": component.optional,
                        }))
                    }).collect::<serde_json::Map<_, _>>(),
                    "fields": types(&def.fields),
                    "construct": def.construct_args.as_ref().map(|args| json!({
                        "args": types(args),
                        "returns": "flat record of component fields and own fields; required ones must be present",
                    })),
                    "traits": self.registry().schema_traits(&id)
                        .into_iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                    "entities": counts.get(&id.name.to_string()).copied().unwrap_or(0),
                })
            })
            .collect();
        let projections: Vec<Value> = self
            .registry()
            .projection_metas()
            .into_iter()
            .map(|meta| json!({ "name": meta.name, "plugin": meta.plugin_id, "from": meta.trait_id.to_string() }))
            .collect();
        let issues: Vec<Value> = self
            .issues()
            .into_iter()
            .map(|issue| json!({ "subject": issue.subject, "message": issue.message }))
            .collect();
        Ok(json!({
            "plugins": plugins,
            "traits": traits,
            "components": components,
            "schemas": schemas,
            "projections": projections,
            "issues": issues,
            "authoring_guide": AUTHORING_GUIDE,
        }))
    }

    /// 读一份草稿的定义。`root` 为 main 时和 [`describe`](Self::describe) 相同。
    pub fn describe_at(&self, root: &str) -> Result<Value, EngineError> {
        if root == synap_store::MAIN_ROOT {
            return self.describe();
        }
        let registry = self.registry_at(root)?;
        let defs = registry.definitions();
        let plugins: Vec<Value> = defs
            .plugins()
            .iter()
            .map(|plugin| json!({ "id": plugin.id() }))
            .collect();
        let schemas: Vec<Value> = defs
            .schemas()
            .map(|(plugin, def)| {
                json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "fields": types(&def.fields),
                })
            })
            .collect();
        let issues: Vec<Value> = self
            .issues()
            .into_iter()
            .map(|issue| json!({ "subject": issue.subject, "message": issue.message }))
            .collect();
        Ok(json!({
            "plugins": plugins,
            "schemas": schemas,
            "issues": issues,
            "authoring_guide": AUTHORING_GUIDE,
            "root": root,
        }))
    }

    /// UI 的启动目录：插件、Trait、Schema、投影的一行清单 + 问题 + 迁移状态。
    /// 不带完整字段类型与写作指南；详情用下面的三个单取接口按需拿。
    /// `describe` 是 AI 的汇总入口，形状保持不变。
    pub fn catalog(&self) -> Result<Value, EngineError> {
        let defs = self.registry().definitions_arc();
        let counts = self.schema_counts()?;
        let version_facts = self.version_facts()?;
        let mut plugins = Vec::new();
        for plugin in defs.plugins() {
            plugins.push(json!({
                "id": plugin.id(),
                "version": self.plugin_version(plugin.id()).map(|hash| hash.to_string()),
                "versions": version_facts
                    .iter()
                    .filter(|fact| fact["plugin"] == plugin.id())
                    .cloned()
                    .collect::<Vec<_>>(),
            }));
        }
        let traits: Vec<Value> = defs
            .traits()
            .map(|(plugin, def)| {
                json!({ "id": def.id.to_string(), "plugin": plugin.id(), "doc": def.doc })
            })
            .collect();
        let schemas: Vec<Value> = defs
            .schemas()
            .map(|(plugin, def)| {
                json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "traits": self.registry().schema_traits(&def.id)
                        .into_iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                    "entities": counts.get(&def.id.name.to_string()).copied().unwrap_or(0),
                })
            })
            .collect();
        let projections: Vec<Value> = self
            .registry()
            .projection_metas()
            .into_iter()
            .map(|meta| json!({ "name": meta.name, "plugin": meta.plugin_id, "from": meta.trait_id.to_string() }))
            .collect();
        Ok(json!({
            "plugins": plugins,
            "traits": traits,
            "schemas": schemas,
            "projections": projections,
            "issues": self.issues_json(),
        }))
    }

    /// 一个 Schema 的完整定义：组件组合、自有字段、`construct` 输入面、能力。
    /// `name` 形如 `mem/note@1`，必须带大版本。
    pub fn schema_info(&self, name: &str) -> Result<Value, EngineError> {
        let id = crate::types::VersionedName::parse(name)?;
        let defs = self.registry().definitions_arc();
        let counts = self.schema_counts()?;
        for (plugin, def) in defs.schemas() {
            if def.id == id {
                return Ok(json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "components": def.compose.iter().map(|(alias, component)| {
                        (alias.clone(), json!({
                            "component": component.name.to_string(),
                            "optional": component.optional,
                        }))
                    }).collect::<serde_json::Map<_, _>>(),
                    "fields": types(&def.fields),
                    "construct": def.construct_args.as_ref().map(|args| json!({
                        "args": types(args),
                        "returns": "flat record of component fields and own fields; required ones must be present",
                    })),
                    "traits": self.registry().schema_traits(&id)
                        .into_iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                    "entities": counts.get(&id.name.to_string()).copied().unwrap_or(0),
                }));
            }
        }
        Err(EngineError::UnknownSchema(name.to_owned()))
    }

    /// 一个 Trait 的完整定义：读取形状、写方法签名与文档。
    /// `name` 形如 `std/Titled@1`，必须带大版本。
    pub fn trait_info(&self, name: &str) -> Result<Value, EngineError> {
        let id = crate::types::parse_trait(name)?;
        let defs = self.registry().definitions_arc();
        for (plugin, def) in defs.traits() {
            if def.id == id {
                return Ok(json!({
                    "id": def.id.to_string(),
                    "plugin": plugin.id(),
                    "doc": def.doc,
                    "read": types(&def.read),
                    "write": def.write.iter().map(|(method_name, method)| {
                        (method_name.clone(), json!({ "args": types(&method.args), "doc": method.doc }))
                    }).collect::<serde_json::Map<_, _>>(),
                }));
            }
        }
        Err(crate::error::PluginError::manifest(format!("trait `{name}` is unknown")).into())
    }

    /// 一个投影的静态位置：名字、所属插件、数据源 Trait。
    pub fn projection_info(&self, name: &str) -> Result<Value, EngineError> {
        for meta in self.registry().projection_metas() {
            if meta.name == name {
                return Ok(json!({ "name": meta.name, "plugin": meta.plugin_id, "from": meta.trait_id.to_string() }));
            }
        }
        Err(EngineError::UnknownProjection(name.to_owned()))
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

    pub fn get_entity_at(&self, root: &str, entity: EntityId) -> Result<Value, EngineError> {
        let draft_registry;
        let registry = if root == synap_store::MAIN_ROOT {
            self.registry()
        } else {
            draft_registry = self.registry_at(root)?;
            &draft_registry
        };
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


    fn latest_blocks(&self, view: &synap_store::View) -> Result<Vec<Block>, EngineError> {
        // 各实体的头里 Hlc 最大的那个；删掉的不算。
        let mut out = Vec::new();
        for entity in view.entities()? {
            let mut latest: Option<Block> = None;
            for hash in view.heads(&entity)? {
                let Some(block) = view.block(&hash)? else {
                    continue;
                };
                if is_runtime_block(&block.header.schema_id) {
                    continue;
                }
                if latest
                    .as_ref()
                    .is_none_or(|current: &Block| block.header.hlc > current.header.hlc)
                {
                    latest = Some(block);
                }
            }
            if let Some(block) = latest.filter(|block| !block.header.is_tombstone) {
                out.push(block);
            }
        }
        Ok(out)
    }

    fn schema_counts(&self) -> Result<BTreeMap<String, usize>, EngineError> {
        let view = self.volume().view(synap_store::MAIN_ROOT)?;
        let mut counts = BTreeMap::new();
        for block in self.latest_blocks(&view)? {
            *counts
                .entry(block.header.schema_id.to_string())
                .or_insert(0) += 1;
        }
        Ok(counts)
    }
}

fn types(map: &BTreeMap<String, TypeSpec>) -> Value {
    Value::Object(
        map.iter()
            .map(|(name, spec)| (name.clone(), json!(spec.describe())))
            .collect(),
    )
}
