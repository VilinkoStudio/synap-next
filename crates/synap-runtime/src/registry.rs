//! 定义与解释器分离。
//!
//! [`Definitions`] 只保存形状、实现表与函数 id，是 `Send + Sync` 的；
//! [`Registry`] 把定义和每个插件自己的 Lua 状态配在一起，执行纯函数。
//! 任务跨线程只携带 `CanonicalValue`，不携带 Lua 指针。

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mlua::Value;
use synap_core::{
    BlockHash, CanonicalValue, EntityId, Hlc, IndexKey, KeyComponent, KeyScalar, TraitId,
};

use crate::error::PluginError;
use crate::fnid::FnId;
use crate::lua_value;
use crate::manifest::{ComponentDef, ImplDef, ProjectionDef, SchemaDef, TraitDef, ViewDef};
use crate::plugin::{push_args, Interpreter, Invoked, Plugin};
use crate::projection::{self, Stage};
use crate::revision::{self, DefKey, DefinitionRecord, PARTITION_REV};
use crate::task::{Budget, Task, TaskOutcome};
use crate::types::{TypeSpec, VersionedName};

/// Schema 自有字段在 payload 里的分区名。用户别名不能以 `$` 开头。
pub const SELF_PARTITION: &str = "$self";

/// 显式挂载共享的关系契约；具体能力和构造参数由插件决定。
pub(crate) fn attached_to() -> TraitId {
    TraitId::parse("std/AttachedTo", 1).expect("standard attachment trait")
}

/// 一条 `flat_map` 投影对单个实体最多产出的行数。写错的遍历不能把索引撑爆。
pub const MAX_PROJECTION_ROWS: usize = 512;

type Site = (usize, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    Component(String),
    SelfFields,
}

struct ResolvedSchema {
    site: Site,
    components: BTreeMap<String, Site>,
    owners: BTreeMap<String, Owner>,
    traits: BTreeSet<TraitId>,
}

/// 投影的静态位置。
#[derive(Debug, Clone)]
pub struct ProjectionMeta {
    /// 插件下标。
    pub plugin: usize,
    /// 插件内声明下标。
    pub index: usize,
    /// 投影名。
    pub name: String,
    /// 实体源命中其中任意一个 Trait 就进入投影。组合投影的输入是行，此列表为空。
    ///
    /// 它只决定谁进得来。实体进来之后，算子还能读到 Schema 上别的 Trait，
    /// 那些是影响结果的依赖，由 `Definitions::projection_hash` 一并覆盖。
    pub traits: Vec<TraitId>,
    /// 插件 id。
    pub plugin_id: String,
}

enum ImplSite {
    Explicit(Site),
    Delegated { alias: String },
}

struct FlatRecord {
    fields: BTreeMap<String, CanonicalValue>,
    extras: BTreeMap<String, CanonicalValue>,
    present: BTreeSet<String>,
}

/// 跨线程共享的纯元数据。
struct Revisions {
    records: BTreeMap<DefKey, DefinitionRecord>,
    traits: BTreeMap<TraitId, [u8; 32]>,
    components: BTreeMap<VersionedName, [u8; 32]>,
    schemas: BTreeMap<VersionedName, [u8; 32]>,
    impls: BTreeMap<(TraitId, VersionedName), [u8; 32]>,
    projections: BTreeMap<String, [u8; 32]>,
}

impl Revisions {
    fn from_plugins(plugins: &[Plugin]) -> Self {
        let mut revisions = Self {
            records: BTreeMap::new(),
            traits: BTreeMap::new(),
            components: BTreeMap::new(),
            schemas: BTreeMap::new(),
            impls: BTreeMap::new(),
            projections: BTreeMap::new(),
        };
        for plugin in plugins {
            for record in plugin.records() {
                match record.key() {
                    DefKey::Trait(id) => {
                        revisions.traits.insert(id.clone(), record.revision());
                    }
                    DefKey::Component(id) => {
                        revisions.components.insert(id.clone(), record.revision());
                    }
                    DefKey::Schema(id) => {
                        revisions.schemas.insert(id.clone(), record.revision());
                    }
                    DefKey::Impl(trait_id, schema) => {
                        revisions
                            .impls
                            .insert((trait_id.clone(), schema.clone()), record.revision());
                    }
                    DefKey::Projection(name) => {
                        revisions
                            .projections
                            .insert(name.clone(), record.revision());
                    }
                    // 视图不参与投影与实体读取，记录本身已在 `records` 里。
                    DefKey::View(_) => {}
                }
                revisions
                    .records
                    .insert(record.key().clone(), record.clone());
            }
        }
        revisions
    }
}

pub struct Definitions {
    plugins: Vec<Plugin>,
    traits: BTreeMap<TraitId, Site>,
    components: BTreeMap<VersionedName, Site>,
    schemas: BTreeMap<VersionedName, ResolvedSchema>,
    impls: BTreeMap<(TraitId, VersionedName), ImplSite>,
    revisions: Revisions,
    pub(crate) projections: Vec<Stage>,
}

impl std::fmt::Debug for Definitions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Definitions")
            .field("plugins", &self.plugins)
            .finish_non_exhaustive()
    }
}

impl Definitions {
    /// 解析源码，只保留元数据。Lua 状态在这里创建后立即丢弃。
    pub fn load<'a>(sources: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, PluginError> {
        let mut plugins = Vec::new();
        for source in sources {
            plugins.push(Plugin::load(source)?);
        }
        Self::from_plugins(plugins)
    }

    /// 从已解析的插件构造定义。
    pub fn from_plugins(plugins: Vec<Plugin>) -> Result<Self, PluginError> {
        let revisions = Revisions::from_plugins(&plugins);
        let mut definitions = Self {
            plugins,
            traits: BTreeMap::new(),
            components: BTreeMap::new(),
            schemas: BTreeMap::new(),
            impls: BTreeMap::new(),
            revisions,
            projections: Vec::new(),
        };
        definitions.index()?;
        definitions.validate_impls()?;
        definitions.validate_delegation()?;
        definitions.collect_traits()?;
        definitions.projections = definitions.compile_projections()?;
        for (_, schema) in definitions.schemas() {
            let Some(entry) = &schema.entry else { continue };
            if let Some(required) = &entry.requires {
                definitions.trait_def(required)?;
            }
            if let Some(provides) = &entry.provides {
                let resolved = definitions.schema(&schema.id)?;
                for id in [provides, &attached_to()] {
                    if !resolved.traits.contains(id) {
                        return Err(PluginError::manifest(format!(
                            "schema `{}`: attachment entry must implement `{id}`",
                            schema.id
                        )));
                    }
                }
            }
        }
        definitions.validate_views()?;
        Ok(definitions)
    }

    /// 插件元数据。
    pub fn plugins(&self) -> &[Plugin] {
        &self.plugins
    }

    /// 所有 Trait 定义。
    pub fn traits(&self) -> impl Iterator<Item = (&Plugin, &TraitDef)> {
        self.plugins.iter().flat_map(|plugin| {
            plugin
                .declarations()
                .traits
                .iter()
                .map(move |def| (plugin, def))
        })
    }

    /// 所有组件定义。
    pub fn components(&self) -> impl Iterator<Item = (&Plugin, &ComponentDef)> {
        self.plugins.iter().flat_map(|plugin| {
            plugin
                .declarations()
                .components
                .iter()
                .map(move |def| (plugin, def))
        })
    }

    /// 所有 Schema 定义。
    pub fn schemas(&self) -> impl Iterator<Item = (&Plugin, &SchemaDef)> {
        self.plugins.iter().flat_map(|plugin| {
            plugin
                .declarations()
                .schemas
                .iter()
                .map(move |def| (plugin, def))
        })
    }

    /// 所有声明式视图。
    pub fn views(&self) -> impl Iterator<Item = (&Plugin, &ViewDef)> {
        self.plugins.iter().flat_map(|plugin| {
            plugin
                .declarations()
                .views
                .iter()
                .map(move |def| (plugin, def))
        })
    }

    /// 可从外部读取的投影，不含插件内的中间流。
    pub fn projection_metas(&self) -> Vec<ProjectionMeta> {
        self.projections
            .iter()
            .filter(|stage| self.projection_def(&stage.meta).index)
            .map(|stage| stage.meta.clone())
            .collect()
    }

    pub(crate) fn projection_def(&self, meta: &ProjectionMeta) -> &ProjectionDef {
        &self.plugins[meta.plugin].declarations().projections[meta.index]
    }

    pub(crate) fn public_projection(&self, name: &str) -> Option<&Stage> {
        self.projections
            .iter()
            .find(|stage| stage.meta.name == name && self.projection_def(&stage.meta).index)
    }

    /// 一个 Schema 可能具备的全部 Trait（实现表里有的）。
    pub fn schema_traits(&self, schema: &VersionedName) -> Vec<TraitId> {
        self.schemas
            .get(schema)
            .map(|resolved| resolved.traits.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 这个名义身份当前加载的 Schema。有两个大版本时不选。
    pub fn sole_schema(&self, id: &synap_core::SchemaId) -> Option<VersionedName> {
        let mut found = None;
        for (_, def) in self.schemas() {
            if def.id.name != *id {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(def.id.clone());
        }
        found
    }

    /// 一个 Schema 所属插件的 id。
    pub fn schema_plugin_id(&self, schema: &VersionedName) -> Option<&str> {
        let resolved = self.schemas.get(schema)?;
        Some(self.plugins[resolved.site.0].id())
    }

    /// 这条 Schema 当前的修订。写进数据块的 `schema_version`。
    pub fn schema_revision(&self, schema: &VersionedName) -> Option<BlockHash> {
        self.revisions
            .schemas
            .get(schema)
            .copied()
            .map(BlockHash::from_bytes)
    }

    /// 已装定义里，和 `key` 相同的那一条。安装时拿来做兼容性比较。
    pub fn record(&self, key: &DefKey) -> Option<&DefinitionRecord> {
        self.revisions.records.get(key)
    }

    /// 投影命名空间的定义哈希，包含传递依赖的上游修订。
    pub fn projection_hash(&self, meta: &ProjectionMeta) -> [u8; 32] {
        self.projections
            .iter()
            .find(|stage| stage.meta.name == meta.name)
            .map_or_else(
                || self.local_projection_hash(meta),
                |stage| stage.namespace.def_hash,
            )
    }

    /// 实体源的一行内容只取决于两件事，指纹就覆盖这两件事：
    /// - 哪些实体进得来：`from` 的数据源 Trait（`meta.traits`，保持作者写的顺序）。
    ///   进不进得来只看它，指纹不会把 `from` 变宽。
    /// - 算子能读到什么：能进入这条投影的 Schema 上**全部**可读 Trait、它们的实现
    ///   和组合进来的组件。辅助 Trait 不在 `from` 里，却同样改变 `t` 的内容，
    ///   换了实现就是换了结果，所以必须进指纹——`synap.workspace/todos` 的 `from`
    ///   只有 `std/Checkable@1`，行却读 `t.Temporal.at`。
    pub(crate) fn local_projection_hash(&self, meta: &ProjectionMeta) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        // v6: 允许按完整来源名区分没有声明和当前实例缺席，旧结果不能混用。
        hasher.update(b"synap-projection-v6");
        hasher.update(meta.name.as_bytes());
        if let Some(revision) = self.revisions.projections.get(&meta.name) {
            hasher.update(revision);
        }
        // `from` 本身有序（作者写的顺序），按原顺序进哈希；短名冲突时它决定谁胜出。
        for trait_id in &meta.traits {
            hasher.update(trait_id.to_string().as_bytes());
            if let Some(revision) = self.revisions.traits.get(trait_id) {
                hasher.update(revision);
            }
        }
        // 能进入这条投影的 Schema（带任意一个数据源 Trait），以及它们暴露给算子的
        // 全部 Trait 与组件。Schema 定义决定实体怎么解码，所以也进指纹。
        let mut schemas: BTreeSet<&VersionedName> = BTreeSet::new();
        let mut reachable: BTreeSet<&TraitId> = BTreeSet::new();
        let mut components: BTreeSet<&VersionedName> = BTreeSet::new();
        for (schema, resolved) in &self.schemas {
            if !resolved.traits.iter().any(|id| meta.traits.contains(id)) {
                continue;
            }
            hasher.update(schema.to_string().as_bytes());
            if let Some(revision) = self.revisions.schemas.get(schema) {
                hasher.update(revision);
            }
            schemas.insert(schema);
            reachable.extend(&resolved.traits);
            for site in resolved.components.values() {
                components.insert(&self.component(*site).1.id);
            }
        }
        // 辅助 Trait 的读形状。数据源 Trait 在上面按 `from` 的顺序进过了。
        for trait_id in &reachable {
            if meta.traits.contains(*trait_id) {
                continue;
            }
            hasher.update(trait_id.to_string().as_bytes());
            if let Some(revision) = self.revisions.traits.get(*trait_id) {
                hasher.update(revision);
            }
        }
        // 实现只算这些 Schema 上的：别的 Schema 进不来，它的实现改不了这一行。
        for ((trait_id, schema), revision) in &self.revisions.impls {
            if reachable.contains(trait_id) && schemas.contains(schema) {
                hasher.update(trait_id.to_string().as_bytes());
                hasher.update(schema.to_string().as_bytes());
                hasher.update(revision);
            }
        }
        for name in components {
            hasher.update(name.to_string().as_bytes());
            if let Some(revision) = self.revisions.components.get(name) {
                hasher.update(revision);
            }
        }
        hasher.update(&crate::plugin::HOST_API.to_le_bytes());
        *hasher.finalize().as_bytes()
    }

    /// 每个组件分区上的修订是不是当前这一条。缺了 `$rev` 也算旧。
    pub fn partitions_current(&self, schema: &VersionedName, payload: &CanonicalValue) -> bool {
        let Some(resolved) = self.schemas.get(schema) else {
            return false;
        };
        let Some(parts) = payload.as_map() else {
            return false;
        };
        for (alias, site) in &resolved.components {
            let Some(part) = parts.get(alias) else {
                continue;
            };
            let Some(fields) = part.as_map() else {
                return false;
            };
            let component = &self.plugins[site.0].declarations().components[site.1];
            let Some(expected) = self.revisions.components.get(&component.id) else {
                return false;
            };
            match fields.get(PARTITION_REV) {
                Some(CanonicalValue::String(text)) if text == &revision::revision_hex(expected) => {
                }
                _ => return false,
            }
        }
        true
    }

    /// Schema 的构造函数与所属插件。测试与任务派发用。
    pub fn schema_construct(&self, schema: &VersionedName) -> Option<(String, FnId)> {
        let resolved = self.schemas.get(schema)?;
        let (_, def) = self.schema_def(resolved);
        let function = def.construct.clone()?;
        Some((self.plugins[resolved.site.0].id().to_owned(), function))
    }

    /// 一条 payload 的平坦字段视图。
    pub fn fields(
        &self,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<BTreeMap<String, CanonicalValue>, PluginError> {
        let resolved = self.schema(schema)?;
        Ok(self.decode(schema, resolved, payload)?.fields)
    }

    // ---- 查表与校验 -----------------------------------------------------

    fn index(&mut self) -> Result<(), PluginError> {
        let mut traits: BTreeMap<TraitId, Site> = BTreeMap::new();
        let mut components: BTreeMap<VersionedName, Site> = BTreeMap::new();
        let mut schemas: BTreeMap<VersionedName, ResolvedSchema> = BTreeMap::new();
        for (plugin_index, plugin) in self.plugins.iter().enumerate() {
            for (index, def) in plugin.declarations().traits.iter().enumerate() {
                if traits
                    .insert(def.id.clone(), (plugin_index, index))
                    .is_some()
                {
                    return Err(PluginError::Duplicate {
                        plugin: plugin.id().to_owned(),
                        kind: "trait",
                        name: def.id.to_string(),
                    });
                }
            }
            for (index, def) in plugin.declarations().components.iter().enumerate() {
                if components
                    .insert(def.id.clone(), (plugin_index, index))
                    .is_some()
                {
                    return Err(PluginError::Duplicate {
                        plugin: plugin.id().to_owned(),
                        kind: "component",
                        name: def.id.to_string(),
                    });
                }
            }
            for (index, def) in plugin.declarations().schemas.iter().enumerate() {
                if let Some(earlier) = plugin
                    .declarations()
                    .schemas
                    .iter()
                    .take(index)
                    .find(|earlier| earlier.id.name == def.id.name)
                {
                    return Err(PluginError::manifest(format!(
                        "schema `{}` declares @{} and @{} in one plugin",
                        def.id.name, earlier.id.major, def.id.major
                    )));
                }
                if schemas.contains_key(&def.id) {
                    return Err(PluginError::Duplicate {
                        plugin: plugin.id().to_owned(),
                        kind: "schema",
                        name: def.id.to_string(),
                    });
                }
                let resolved =
                    resolve_schema(&self.plugins, &components, (plugin_index, index), def)?;
                schemas.insert(def.id.clone(), resolved);
            }
        }
        self.traits = traits;
        self.components = components;
        self.schemas = schemas;
        Ok(())
    }

    fn validate_impls(&mut self) -> Result<(), PluginError> {
        let mut grouped: BTreeMap<(TraitId, VersionedName), Vec<Site>> = BTreeMap::new();
        for (plugin_index, plugin) in self.plugins.iter().enumerate() {
            for (index, def) in plugin.declarations().impls.iter().enumerate() {
                self.trait_def(&def.trait_id)?;
                if !self.schemas.contains_key(&def.schema) {
                    return Err(PluginError::UnknownSchema(def.schema.to_string()));
                }
                let trait_def = self.trait_def(&def.trait_id)?;
                for method in def.methods.keys() {
                    if !trait_def.write.contains_key(method) {
                        return Err(PluginError::UnknownMethod {
                            trait_id: def.trait_id.to_string(),
                            method: method.clone(),
                        });
                    }
                }
                let owns_schema =
                    self.schemas.get(&def.schema).expect("checked above").site.0 == plugin_index;
                // 扩展 Impl 只读，不要求实现写方法；作者自己的 Impl 要实现全部写方法。
                if owns_schema {
                    for method in trait_def.write.keys() {
                        if !def.methods.contains_key(method) {
                            return Err(PluginError::manifest(format!(
                                "impl `{}` for `{}` is missing write method `{method}`",
                                def.trait_id, def.schema
                            )));
                        }
                    }
                }
                grouped
                    .entry((def.trait_id.clone(), def.schema.clone()))
                    .or_default()
                    .push((plugin_index, index));
            }
        }
        let mut impls = BTreeMap::new();
        for ((trait_id, schema), sites) in grouped {
            let resolved = self.schemas.get(&schema).expect("checked above");
            let owner = resolved.site.0;
            let owned: Vec<Site> = sites
                .iter()
                .copied()
                .filter(|site| site.0 == owner)
                .collect();
            // 扩展 Impl（别的插件写的）只读：它没有自己的存储，写方法只能改到原插件的字段。
            // 需要独立数据时，由插件自己的实体持有，引用原实体。
            for site in sites.iter().filter(|site| site.0 != owner) {
                let (plugin, def) = self.impl_def(site);
                if !def.methods.is_empty() {
                    return Err(PluginError::manifest(format!(
                        "plugin `{}` implements `{trait_id}` for `{schema}`, which it does not own; \
                         extension impls are read-only",
                        plugin.id()
                    )));
                }
            }
            if owned.is_empty() {
                // Schema 作者自己用组件委托实现了这个 Trait 时，作者的选择优先。
                let (_, def) = self.schema_def(resolved);
                let delegated = def.delegates.contains_key(&trait_id)
                    || resolved
                        .components
                        .values()
                        .any(|site| self.component(*site).1.traits.contains(&trait_id));
                if delegated {
                    continue;
                }
            }
            let chosen = match owned.len() {
                1 => owned[0],
                _ if sites.len() == 1 => sites[0],
                _ => {
                    return Err(PluginError::AmbiguousImpl {
                        trait_id: trait_id.to_string(),
                        schema: schema.to_string(),
                    });
                }
            };
            impls.insert((trait_id, schema), ImplSite::Explicit(chosen));
        }
        self.impls = impls;
        Ok(())
    }

    fn validate_delegation(&self) -> Result<(), PluginError> {
        for (_, component) in self.components() {
            for (id, functions) in &component.behaviors {
                let contract = self.trait_def(id)?;
                for name in functions.keys() {
                    if name != "extract" && !contract.write.contains_key(name) {
                        return Err(PluginError::UnknownMethod {
                            trait_id: id.to_string(),
                            method: name.clone(),
                        });
                    }
                }
                for name in contract.write.keys() {
                    if !functions.contains_key(name) {
                        return Err(PluginError::manifest(format!(
                            "component {}: implementation of {id} is missing {name}",
                            component.id
                        )));
                    }
                }
            }
        }
        for (name, resolved) in &self.schemas {
            let (_, def) = self.schema_def(resolved);
            let mut candidates: BTreeMap<TraitId, Vec<String>> = BTreeMap::new();
            for (alias, site) in &resolved.components {
                let (_, component) = self.component(*site);
                for trait_id in &component.traits {
                    self.trait_def(trait_id)?;
                    candidates
                        .entry(trait_id.clone())
                        .or_default()
                        .push(alias.clone());
                }
            }
            for (trait_id, aliases) in &candidates {
                match def.delegates.get(trait_id) {
                    Some(alias) => {
                        if !resolved.components.contains_key(alias) {
                            return Err(PluginError::manifest(format!(
                                "schema `{name}` delegates `{trait_id}` to unknown alias `{alias}`"
                            )));
                        }
                        if !aliases.contains(alias) {
                            return Err(PluginError::manifest(format!(
                                "schema `{name}` delegates `{trait_id}` to `{alias}`, which does not implement it"
                            )));
                        }
                    }
                    None if aliases.len() > 1 => {
                        return Err(PluginError::AmbiguousDelegate {
                            schema: name.to_string(),
                            trait_id: trait_id.to_string(),
                            components: aliases.join(", "),
                        });
                    }
                    None => {}
                }
            }
            for trait_id in def.delegates.keys() {
                if !candidates.contains_key(trait_id) {
                    return Err(PluginError::manifest(format!(
                        "schema `{name}` delegates `{trait_id}`, but no component implements it"
                    )));
                }
            }
        }
        Ok(())
    }

    fn compile_projections(&self) -> Result<Vec<Stage>, PluginError> {
        let mut declarations = BTreeMap::new();
        for (plugin, owner) in self.plugins.iter().enumerate() {
            for (index, def) in owner.declarations().projections.iter().enumerate() {
                for trait_id in &def.traits {
                    self.trait_def(trait_id)?;
                }
                let meta = ProjectionMeta {
                    plugin,
                    index,
                    name: def.name.clone(),
                    traits: def.traits.clone(),
                    plugin_id: owner.id().to_owned(),
                };
                if declarations.insert(def.name.clone(), meta).is_some() {
                    return Err(PluginError::Duplicate {
                        plugin: owner.id().to_owned(),
                        kind: "projection",
                        name: def.name.clone(),
                    });
                }
            }
        }
        projection::compile(self, declarations)
    }

    fn collect_traits(&mut self) -> Result<(), PluginError> {
        let schemas: Vec<VersionedName> = self.schemas.keys().cloned().collect();
        let traits: Vec<TraitId> = self.traits.keys().cloned().collect();
        let mut found_by_schema = BTreeMap::new();
        for schema in schemas {
            let resolved = self.schemas.get(&schema).expect("listed above");
            let mut found = BTreeSet::new();
            for trait_id in &traits {
                match self.impl_site(&schema, resolved, trait_id) {
                    Ok(_) => {
                        found.insert(trait_id.clone());
                    }
                    Err(PluginError::MissingImpl { .. }) => {}
                    Err(error) => return Err(error),
                }
            }
            found_by_schema.insert(schema, found);
        }
        for (schema, found) in found_by_schema {
            if let Some(resolved) = self.schemas.get_mut(&schema) {
                resolved.traits = found;
            }
        }
        Ok(())
    }

    /// 安装期校验全部视图：`match` 引用、字段路径、窄腰动作与组件白名单。
    fn validate_views(&self) -> Result<(), PluginError> {
        let env = self.view_env();
        for plugin in &self.plugins {
            crate::view_validate::validate_views(plugin.views(), &env)?;
        }
        Ok(())
    }

    /// 从当前定义（含本批安装的全部插件）抽出校验用的形状快照。
    fn view_env(&self) -> crate::view_validate::ViewEnv {
        use crate::view_validate::{MethodShape, SchemaShape, TraitShape, ViewEnv};

        let mut env = ViewEnv::default();
        for (id, site) in &self.traits {
            let def = &self.plugins[site.0].declarations().traits[site.1];
            let write = def
                .write
                .iter()
                .map(|(name, method)| {
                    let required = method
                        .args
                        .iter()
                        .filter(|(_, spec)| !matches!(spec, TypeSpec::Optional(_)))
                        .map(|(arg, _)| arg.clone())
                        .collect();
                    (
                        name.clone(),
                        MethodShape {
                            args: method.args.keys().cloned().collect(),
                            required,
                        },
                    )
                })
                .collect();
            env.traits.insert(
                id.clone(),
                TraitShape {
                    read: def.read.keys().cloned().collect(),
                    write,
                },
            );
        }
        for (name, resolved) in &self.schemas {
            let (_, def) = self.schema_def(resolved);
            let construct_args = def
                .construct_args
                .as_ref()
                .map(|args| args.keys().cloned().collect());
            let mut readonly_traits = BTreeSet::new();
            for ((trait_id, schema), site) in &self.impls {
                if schema != name {
                    continue;
                }
                if let ImplSite::Explicit(site) = site {
                    // 扩展 Impl 来自别的插件：静态上只读，写方法不能落到它上面。
                    if site.0 != resolved.site.0 {
                        readonly_traits.insert(trait_id.clone());
                    }
                }
            }
            env.schemas.insert(
                name.clone(),
                SchemaShape {
                    construct_args,
                    readonly_traits,
                },
            );
        }
        env.projections = self
            .projections
            .iter()
            .filter(|stage| self.projection_def(&stage.meta).index)
            .map(|stage| stage.meta.name.clone())
            .collect();
        env
    }

    fn schema(&self, name: &VersionedName) -> Result<&ResolvedSchema, PluginError> {
        self.schemas
            .get(name)
            .ok_or_else(|| PluginError::UnknownSchema(name.to_string()))
    }

    fn schema_def<'a>(&'a self, resolved: &ResolvedSchema) -> (&'a Plugin, &'a SchemaDef) {
        let plugin = &self.plugins[resolved.site.0];
        (plugin, &plugin.declarations().schemas[resolved.site.1])
    }

    fn trait_def(&self, id: &TraitId) -> Result<&TraitDef, PluginError> {
        let (plugin, index) = self
            .traits
            .get(id)
            .ok_or_else(|| PluginError::UnknownTrait(id.to_string()))?;
        Ok(&self.plugins[*plugin].declarations().traits[*index])
    }

    fn component(&self, site: Site) -> (&Plugin, &ComponentDef) {
        let plugin = &self.plugins[site.0];
        (plugin, &plugin.declarations().components[site.1])
    }

    fn impl_def(&self, site: &Site) -> (&Plugin, &ImplDef) {
        let plugin = &self.plugins[site.0];
        (plugin, &plugin.declarations().impls[site.1])
    }

    fn field_spec<'a>(
        &'a self,
        resolved: &'a ResolvedSchema,
        field: &str,
        owner: &Owner,
    ) -> &'a TypeSpec {
        match owner {
            Owner::Component(alias) => {
                let site = resolved
                    .components
                    .get(alias)
                    .expect("owner has a component");
                let (_, component) = self.component(*site);
                component.fields.get(field).expect("owner has the field")
            }
            Owner::SelfFields => {
                let (_, def) = self.schema_def(resolved);
                def.fields.get(field).expect("owner has the field")
            }
        }
    }

    fn push_record(
        &self,
        lua: &mlua::Lua,
        resolved: &ResolvedSchema,
        fields: &BTreeMap<String, CanonicalValue>,
    ) -> Result<mlua::Table, PluginError> {
        Ok(lua_value::push_fields(lua, fields, |name| {
            resolved
                .owners
                .get(name)
                .map(|owner| self.field_spec(resolved, name, owner))
        })?)
    }

    fn impl_site(
        &self,
        schema: &VersionedName,
        resolved: &ResolvedSchema,
        trait_id: &TraitId,
    ) -> Result<ImplSite, PluginError> {
        if let Some(site) = self.impls.get(&(trait_id.clone(), schema.clone())) {
            return Ok(match site {
                ImplSite::Explicit(site) => ImplSite::Explicit(*site),
                ImplSite::Delegated { alias } => ImplSite::Delegated {
                    alias: alias.clone(),
                },
            });
        }
        let (_, def) = self.schema_def(resolved);
        if let Some(alias) = def.delegates.get(trait_id) {
            return Ok(ImplSite::Delegated {
                alias: alias.clone(),
            });
        }
        let mut candidates = Vec::new();
        for (alias, site) in &resolved.components {
            let (_, component) = self.component(*site);
            if component.traits.contains(trait_id) {
                candidates.push((alias, *site));
            }
        }
        match candidates.as_slice() {
            [(alias, _)] => Ok(ImplSite::Delegated {
                alias: (*alias).clone(),
            }),
            [] => Err(PluginError::MissingImpl {
                schema: schema.to_string(),
                trait_id: trait_id.to_string(),
            }),
            _ => Err(PluginError::AmbiguousDelegate {
                schema: schema.to_string(),
                trait_id: trait_id.to_string(),
                components: candidates
                    .iter()
                    .map(|(alias, _)| (*alias).clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            }),
        }
    }

    // ---- 记录编解码 -----------------------------------------------------

    fn decode(
        &self,
        schema: &VersionedName,
        resolved: &ResolvedSchema,
        payload: &CanonicalValue,
    ) -> Result<FlatRecord, PluginError> {
        let mut record = FlatRecord {
            fields: BTreeMap::new(),
            extras: BTreeMap::new(),
            present: BTreeSet::new(),
        };
        let partitions = match payload {
            CanonicalValue::Null => return self.finish_decode(schema, resolved, record),
            CanonicalValue::Map(map) => map,
            _ => {
                return Err(PluginError::manifest(format!(
                    "payload of `{schema}` must be a map"
                )));
            }
        };
        for (partition, value) in partitions {
            let CanonicalValue::Map(fields) = value else {
                return Err(PluginError::manifest(format!(
                    "payload partition `{partition}` of `{schema}` must be a map"
                )));
            };
            if partition == SELF_PARTITION {
                for field in fields.keys() {
                    if !resolved
                        .owners
                        .get(field)
                        .is_some_and(|owner| *owner == Owner::SelfFields)
                    {
                        return Err(PluginError::UnknownField {
                            schema: schema.to_string(),
                            field: field.clone(),
                        });
                    }
                }
                for (field, value) in fields {
                    record.fields.insert(field.clone(), value.clone());
                }
                continue;
            }
            let Some(site) = resolved.components.get(partition) else {
                record.extras.insert(partition.clone(), value.clone());
                continue;
            };
            let (_, component) = self.component(*site);
            for field in fields.keys() {
                if field == PARTITION_REV {
                    continue;
                }
                if !component.fields.contains_key(field) {
                    return Err(PluginError::UnknownField {
                        schema: schema.to_string(),
                        field: field.clone(),
                    });
                }
            }
            record.present.insert(partition.clone());
            for (field, value) in fields {
                if field == PARTITION_REV {
                    continue;
                }
                record.fields.insert(field.clone(), value.clone());
            }
        }
        self.finish_decode(schema, resolved, record)
    }

    fn finish_decode(
        &self,
        schema: &VersionedName,
        resolved: &ResolvedSchema,
        record: FlatRecord,
    ) -> Result<FlatRecord, PluginError> {
        let (_, def) = self.schema_def(resolved);
        for (alias, reference) in &def.compose {
            if !reference.optional && !record.present.contains(alias) {
                return Err(PluginError::MissingComponent {
                    schema: schema.to_string(),
                    component: alias.clone(),
                });
            }
        }
        Ok(record)
    }

    fn encode(
        &self,
        schema: &VersionedName,
        resolved: &ResolvedSchema,
        flat: &BTreeMap<String, CanonicalValue>,
        extras: &BTreeMap<String, CanonicalValue>,
        present: &BTreeSet<String>,
    ) -> Result<CanonicalValue, PluginError> {
        for field in flat.keys() {
            if !resolved.owners.contains_key(field) {
                return Err(PluginError::UnknownField {
                    schema: schema.to_string(),
                    field: field.clone(),
                });
            }
        }
        let (_, def) = self.schema_def(resolved);
        let mut partitions = extras.clone();
        for (alias, site) in &resolved.components {
            let (_, component) = self.component(*site);
            let optional = def
                .compose
                .get(alias)
                .is_some_and(|reference| reference.optional);
            let mut fields = BTreeMap::new();
            let mut touched = false;
            for field in component.fields.keys() {
                if let Some(value) = flat.get(field) {
                    touched = true;
                    fields.insert(field.clone(), value.clone());
                }
            }
            if optional && !present.contains(alias) && !touched {
                continue;
            }
            if let Some(revision) = self.revisions.components.get(&component.id) {
                fields.insert(
                    PARTITION_REV.to_owned(),
                    CanonicalValue::String(revision::revision_hex(revision)),
                );
            }
            partitions.insert(alias.clone(), CanonicalValue::Map(fields));
        }
        if !def.fields.is_empty() {
            let mut fields = BTreeMap::new();
            for field in def.fields.keys() {
                if let Some(value) = flat.get(field) {
                    fields.insert(field.clone(), value.clone());
                }
            }
            partitions.insert(SELF_PARTITION.to_owned(), CanonicalValue::Map(fields));
        }
        Ok(CanonicalValue::Map(partitions))
    }
}

/// 定义 + 每个插件自己的 Lua 状态。
///
/// Lua 状态第一次要跑这个插件的函数时才建：查定义、读索引和搜索都不需要它。
pub struct Registry {
    defs: Arc<Definitions>,
    interpreters: Vec<OnceCell<Interpreter>>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("plugins", &self.defs.plugins)
            .finish_non_exhaustive()
    }
}

impl Registry {
    /// 解析并加载所有插件。
    pub fn load<'a>(sources: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, PluginError> {
        Ok(Self::from_definitions(Definitions::load(sources)?))
    }

    /// 从已解析的插件构造。
    pub fn from_plugins(plugins: Vec<Plugin>) -> Result<Self, PluginError> {
        Ok(Self::from_definitions(Definitions::from_plugins(plugins)?))
    }

    /// 从已校验的定义构造。
    pub fn from_definitions(defs: Definitions) -> Self {
        Self::from_shared(Arc::new(defs))
    }

    /// 用一份共享定义构造。多个 worker 各有一套解释器，定义只解析一次。
    pub fn from_shared(defs: Arc<Definitions>) -> Self {
        let interpreters = defs.plugins.iter().map(|_| OnceCell::new()).collect();
        Self { defs, interpreters }
    }

    /// 这个插件的解释器，第一次用到时在当前线程里建。
    /// 建不起来就把错误交给这一次调用，不留半成品，下次重新建。
    fn interpreter(&self, plugin: usize) -> Result<&Interpreter, PluginError> {
        let slot = &self.interpreters[plugin];
        if let Some(ready) = slot.get() {
            return Ok(ready);
        }
        let ready = Interpreter::load(&self.defs.plugins[plugin])?;
        Ok(slot.get_or_init(|| ready))
    }

    /// 纯元数据。
    pub fn definitions(&self) -> &Definitions {
        &self.defs
    }

    /// 共享定义。worker 用它各建一套解释器。
    pub fn definitions_arc(&self) -> Arc<Definitions> {
        self.defs.clone()
    }

    /// 所有 Trait 定义。
    pub fn traits(&self) -> impl Iterator<Item = (&Plugin, &TraitDef)> {
        self.defs.traits()
    }

    /// 所有组件定义。
    pub fn components(&self) -> impl Iterator<Item = (&Plugin, &ComponentDef)> {
        self.defs.components()
    }

    /// 所有 Schema 定义。
    pub fn schemas(&self) -> impl Iterator<Item = (&Plugin, &SchemaDef)> {
        self.defs.schemas()
    }

    /// 所有声明式视图。
    pub fn views(&self) -> impl Iterator<Item = (&Plugin, &ViewDef)> {
        self.defs.views()
    }

    /// 可从外部读取的投影。
    pub fn projection_metas(&self) -> Vec<ProjectionMeta> {
        self.defs.projection_metas()
    }

    /// 一个 Schema 可能具备的全部 Trait。
    pub fn schema_traits(&self, schema: &VersionedName) -> Vec<TraitId> {
        self.defs.schema_traits(schema)
    }

    /// 一个 Schema 所属插件的 id。
    pub fn schema_plugin_id(&self, schema: &VersionedName) -> Option<&str> {
        self.defs.schema_plugin_id(schema)
    }

    /// 这个名义身份当前加载的 Schema。有两个大版本时不选。
    pub fn sole_schema(&self, id: &synap_core::SchemaId) -> Option<VersionedName> {
        self.defs.sole_schema(id)
    }

    /// 这条 Schema 当前的修订。
    pub fn schema_revision(&self, schema: &VersionedName) -> Option<BlockHash> {
        self.defs.schema_revision(schema)
    }

    /// 已装的同名定义，安装前做兼容性比较。
    pub fn record(&self, key: &DefKey) -> Option<&DefinitionRecord> {
        self.defs.record(key)
    }

    /// 组件分区是不是都停在当前修订上。
    pub fn partitions_current(&self, schema: &VersionedName, payload: &CanonicalValue) -> bool {
        self.defs.partitions_current(schema, payload)
    }

    /// 投影命名空间用的依赖哈希。
    pub fn projection_hash(&self, meta: &ProjectionMeta) -> [u8; 32] {
        self.defs.projection_hash(meta)
    }

    /// 用当前组件修订重写分区里的 `$rev`。明文导入走这里。
    pub fn restamp(
        &self,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<CanonicalValue, PluginError> {
        let resolved = self.defs.schema(schema)?;
        let record = self.defs.decode(schema, resolved, payload)?;
        self.defs.encode(
            schema,
            resolved,
            &record.fields,
            &record.extras,
            &record.present,
        )
    }

    /// Schema 构造函数，任务派发用。
    pub fn schema_construct(&self, schema: &VersionedName) -> Option<(String, FnId)> {
        self.defs.schema_construct(schema)
    }

    /// 一条 payload 的平坦字段视图。
    pub fn fields(
        &self,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<BTreeMap<String, CanonicalValue>, PluginError> {
        self.defs.fields(schema, payload)
    }

    /// 按 Schema 的构造器造一条新记录。没有构造器时按组件与自有字段自动组合。
    ///
    /// 不关心时间的调用方（测试、试运行）用它；库里走 [`Registry::construct_at`]。
    pub fn construct(
        &self,
        schema: &VersionedName,
        args: &CanonicalValue,
    ) -> Result<CanonicalValue, PluginError> {
        self.construct_at(
            schema,
            args,
            Hlc {
                physical_ms: 0,
                logical: 0,
                node_id: 0,
            },
        )
    }

    /// 带写入时刻的构造。构造器只能从 `ctx.now` 读时间，读不到墙钟。
    pub fn construct_at(
        &self,
        schema: &VersionedName,
        args: &CanonicalValue,
        now: Hlc,
    ) -> Result<CanonicalValue, PluginError> {
        self.construct_with_budget(schema, args, now, Budget::default())
    }

    /// 带预算的构造。
    pub fn construct_with_budget(
        &self,
        schema: &VersionedName,
        args: &CanonicalValue,
        now: Hlc,
        budget: Budget,
    ) -> Result<CanonicalValue, PluginError> {
        let resolved = self.defs.schema(schema)?;
        let (_, def) = self.defs.schema_def(resolved);
        let args = normalize_args(args)?;

        if let Some(function) = &def.construct {
            let signature = def.construct_args.as_ref().ok_or_else(|| {
                PluginError::manifest(format!(
                    "schema `{schema}`: `construct` has no `args` signature"
                ))
            })?;
            for name in args.keys() {
                if !signature.contains_key(name) {
                    return Err(PluginError::UnknownArgument {
                        schema: schema.to_string(),
                        arg: name.clone(),
                    });
                }
            }
            let index = resolved.site.0;
            let lua = self.interpreter(index)?.lua();
            let args_table = lua.create_table()?;
            for (name, spec) in signature {
                match args.get(name) {
                    Some(value) if !matches!(value, CanonicalValue::Null) => {
                        let value = coerce(value.clone(), spec);
                        lua_value::check(&value, spec, &format!("{schema}.construct.{name}"))?;
                        args_table
                            .raw_set(name.as_str(), lua_value::push_typed(lua, &value, spec)?)?;
                    }
                    _ => {
                        if !matches!(spec, TypeSpec::Optional(_) | TypeSpec::Any) {
                            return Err(PluginError::MissingField {
                                schema: schema.to_string(),
                                field: name.clone(),
                            });
                        }
                    }
                }
            }
            let ctx = lua.create_table()?;
            ctx.raw_set("now", lua_value::push(lua, &CanonicalValue::Hlc(now))?)?;
            let value = self.invoke(index, function, (args_table, ctx), budget)?;
            let Value::Table(table) = value else {
                return Err(PluginError::NotATable {
                    where_: format!("schema `{schema}` construct"),
                });
            };
            let mut flat = BTreeMap::new();
            let mut present = BTreeSet::new();
            for pair in table.pairs::<String, Value>() {
                let (field, value) = pair?;
                let Some(owner) = resolved.owners.get(&field) else {
                    return Err(PluginError::UnknownField {
                        schema: schema.to_string(),
                        field,
                    });
                };
                let spec = self.defs.field_spec(resolved, &field, owner);
                let canonical = if matches!(value, Value::Nil) {
                    CanonicalValue::Null
                } else {
                    lua_value::take(value, spec, &format!("{schema}.{field}"))?
                };
                if let Owner::Component(alias) = owner {
                    present.insert(alias.clone());
                }
                flat.insert(field, canonical);
            }
            self.require_complete(schema, resolved, def, &flat, &present)?;
            return self
                .defs
                .encode(schema, resolved, &flat, &BTreeMap::new(), &present);
        }

        // 没写构造器：按声明从参数自动组合。组件读自己的参数名，所以这里不校验
        // 未知参数；要严格签名就写构造器。
        let mut flat = BTreeMap::new();
        let mut present = BTreeSet::new();
        for alias in resolved.components.keys() {
            let component_ref = def
                .compose
                .get(alias)
                .expect("resolved component comes from compose");
            if component_ref.optional && !args.contains_key(alias) {
                continue;
            }
            let site = *resolved.components.get(alias).expect("resolved site");
            let (_, component) = self.defs.component(site);
            let lua = self.interpreter(site.0)?.lua();
            let args_table = lua_value::push_fields(lua, &args, |name| component.fields.get(name))?;
            let value = self.invoke(site.0, &component.construct, (args_table,), budget)?;
            let Value::Table(table) = value else {
                return Err(PluginError::NotATable {
                    where_: format!("component `{}` construct", component.id),
                });
            };
            for (field, spec) in &component.fields {
                let value: Value = table.raw_get(field.as_str())?;
                let canonical = if matches!(value, Value::Nil) {
                    CanonicalValue::Null
                } else {
                    lua_value::take(value, spec, &format!("{}.{field}", component.id))?
                };
                flat.insert(field.clone(), canonical);
            }
            present.insert(alias.clone());
        }

        // 自有字段直接从同名参数里取，按声明的类型校验。必填字段缺了要报错。
        for (field, spec) in &def.fields {
            match args.get(field) {
                Some(value) if !matches!(value, CanonicalValue::Null) => {
                    let value = coerce(value.clone(), spec);
                    lua_value::check(&value, spec, &format!("{schema}.{field}"))?;
                    flat.insert(field.clone(), value);
                }
                _ => {
                    if !matches!(spec, TypeSpec::Optional(_) | TypeSpec::Any) {
                        return Err(PluginError::MissingField {
                            schema: schema.to_string(),
                            field: field.clone(),
                        });
                    }
                    flat.insert(field.clone(), CanonicalValue::Null);
                }
            }
        }

        self.defs
            .encode(schema, resolved, &flat, &BTreeMap::new(), &present)
    }

    /// 构造器返回的记录必须带齐必需组件与必填字段。
    fn require_complete(
        &self,
        schema: &VersionedName,
        resolved: &ResolvedSchema,
        def: &SchemaDef,
        flat: &BTreeMap<String, CanonicalValue>,
        present: &BTreeSet<String>,
    ) -> Result<(), PluginError> {
        fn required(spec: &TypeSpec) -> bool {
            !matches!(spec, TypeSpec::Optional(_) | TypeSpec::Any)
        }
        let missing = |field: &str| PluginError::MissingField {
            schema: schema.to_string(),
            field: field.to_owned(),
        };
        for (alias, reference) in &def.compose {
            if reference.optional && !present.contains(alias) {
                continue;
            }
            if !reference.optional && !present.contains(alias) {
                return Err(PluginError::ComponentAbsent {
                    schema: schema.to_string(),
                    component: alias.clone(),
                });
            }
            let (_, component) = self.defs.component(resolved.components[alias]);
            for (field, spec) in &component.fields {
                if !required(spec) {
                    continue;
                }
                if !matches!(flat.get(field), Some(value) if !matches!(value, CanonicalValue::Null))
                {
                    return Err(missing(field));
                }
            }
        }
        for (field, spec) in &def.fields {
            if !required(spec) {
                continue;
            }
            if !matches!(flat.get(field), Some(value) if !matches!(value, CanonicalValue::Null)) {
                return Err(missing(field));
            }
        }
        Ok(())
    }

    /// 组件实现只能看见自己的分区；同一 Schema 的其它组件和自有字段不进入 Lua。
    fn component_table(
        &self,
        plugin: usize,
        component: &ComponentDef,
        flat: &BTreeMap<String, CanonicalValue>,
    ) -> Result<mlua::Table, PluginError> {
        let lua = self.interpreter(plugin)?.lua();
        let table = lua.create_table()?;
        for (name, spec) in &component.fields {
            if let Some(value) = flat.get(name) {
                table.raw_set(name.as_str(), lua_value::push_typed(lua, value, spec)?)?;
            }
        }
        Ok(table)
    }

    /// 取一个实体当前具备的 Trait 值。`None` 表示此刻不具备。
    pub fn extract(
        &self,
        schema: &VersionedName,
        trait_id: &TraitId,
        payload: &CanonicalValue,
    ) -> Result<Option<CanonicalValue>, PluginError> {
        self.extract_with_budget(schema, trait_id, payload, Budget::default())
    }

    /// 带预算的 extract。
    pub fn extract_with_budget(
        &self,
        schema: &VersionedName,
        trait_id: &TraitId,
        payload: &CanonicalValue,
        budget: Budget,
    ) -> Result<Option<CanonicalValue>, PluginError> {
        let resolved = self.defs.schema(schema)?;
        let trait_def = self.defs.trait_def(trait_id)?;
        let record = self.defs.decode(schema, resolved, payload)?;
        let (plugin, extract, input) = match self.defs.impl_site(schema, resolved, trait_id)? {
            ImplSite::Explicit(site) => {
                let (_, def) = self.defs.impl_def(&site);
                let lua = self.interpreter(site.0)?.lua();
                (
                    site.0,
                    &def.extract,
                    self.defs.push_record(lua, resolved, &record.fields)?,
                )
            }
            ImplSite::Delegated { alias } => {
                if !record.present.contains(&alias) {
                    return Ok(None);
                }
                let site = resolved.components[&alias];
                let (_, component) = self.defs.component(site);
                let Some(behavior) = component.behaviors.get(trait_id) else {
                    let mut out = BTreeMap::new();
                    for field in trait_def.read.keys() {
                        if !component.fields.contains_key(field) {
                            return Err(PluginError::manifest(format!(
                                "`{trait_id}` is delegated to `{}`, which has no field `{field}`",
                                component.id
                            )));
                        }
                        out.insert(
                            field.clone(),
                            record
                                .fields
                                .get(field)
                                .cloned()
                                .unwrap_or(CanonicalValue::Null),
                        );
                    }
                    return Ok(Some(CanonicalValue::Map(out)));
                };
                (
                    site.0,
                    &behavior["extract"],
                    self.component_table(site.0, component, &record.fields)?,
                )
            }
        };
        let value = self.invoke(plugin, extract, (input,), budget)?;
        let table = match value {
            Value::Table(table) => table,
            Value::Nil => return Ok(None),
            other => {
                return Err(PluginError::NotATable {
                    where_: format!("{trait_id}.extract (got {})", other.type_name()),
                });
            }
        };
        let mut out = BTreeMap::new();
        for pair in table.pairs::<String, Value>() {
            let (field, value) = pair?;
            let Some(spec) = trait_def.read.get(&field) else {
                return Err(PluginError::manifest(format!(
                    "impl `{trait_id}` for `{schema}` returned unknown field `{field}`"
                )));
            };
            out.insert(
                field.clone(),
                if matches!(value, Value::Nil) {
                    CanonicalValue::Null
                } else {
                    lua_value::take(value, spec, &format!("{trait_id}.{field}"))?
                },
            );
        }
        // read 声明了就必须交：可选字段缺席补 null，必填字段缺席当场报错，
        // 不留到投影里变成一句 nil 索引。
        for (field, spec) in &trait_def.read {
            if out.contains_key(field) {
                continue;
            }
            if matches!(spec, TypeSpec::Optional(_) | TypeSpec::Any) {
                out.insert(field.clone(), CanonicalValue::Null);
            } else {
                return Err(PluginError::manifest(format!(
                    "impl `{trait_id}` for `{schema}`: extract returned no `{field}`, but read declares it"
                )));
            }
        }
        Ok(Some(CanonicalValue::Map(out)))
    }

    /// 把旧版本的 payload 升到当前 Schema。
    ///
    /// 先跑组件的 `upgrade`（只改自己的分区），再跑 Schema 的 `upgrade`（整条记录）。
    /// 迁移是纯函数：不注入时间，同一份输入必须得到同一份输出。
    pub fn upgrade(
        &self,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<CanonicalValue, PluginError> {
        let resolved = self.defs.schema(schema)?;
        let (_, def) = self.defs.schema_def(resolved);
        let Some(partitions) = payload.as_map().cloned() else {
            return Err(PluginError::manifest(format!(
                "schema `{schema}`: payload is not a map"
            )));
        };
        let mut partitions = partitions;

        for (alias, site) in &resolved.components {
            let (_, component) = self.defs.component(*site);
            let Some(function) = &component.upgrade else {
                continue;
            };
            let Some(mut fields) = partitions
                .get(alias)
                .and_then(CanonicalValue::as_map)
                .cloned()
            else {
                continue;
            };
            fields.remove(PARTITION_REV);
            let lua = self.interpreter(site.0)?.lua();
            let table = lua_value::push_fields(lua, &fields, |name| component.fields.get(name))?;
            let value = self.invoke(site.0, function, (table,), Budget::default())?;
            let Value::Table(returned) = value else {
                return Err(PluginError::NotATable {
                    where_: format!("component `{}` upgrade", component.id),
                });
            };
            let mut upgraded = BTreeMap::new();
            for pair in returned.pairs::<String, Value>() {
                let (field, value) = pair?;
                let Some(spec) = component.fields.get(&field) else {
                    return Err(PluginError::UnknownField {
                        schema: schema.to_string(),
                        field,
                    });
                };
                let canonical = if matches!(value, Value::Nil) {
                    CanonicalValue::Null
                } else {
                    lua_value::take(value, spec, &format!("{}.{field} upgrade", component.id))?
                };
                upgraded.insert(field, canonical);
            }
            partitions.insert(alias.clone(), CanonicalValue::Map(upgraded));
        }

        let mut flat = BTreeMap::new();
        let mut present = BTreeSet::new();
        for (alias, site) in &resolved.components {
            let (_, component) = self.defs.component(*site);
            let Some(fields) = partitions.get(alias).and_then(CanonicalValue::as_map) else {
                continue;
            };
            present.insert(alias.clone());
            for field in component.fields.keys() {
                if let Some(value) = fields.get(field) {
                    flat.insert(field.clone(), value.clone());
                }
            }
        }
        if let Some(fields) = partitions
            .get(SELF_PARTITION)
            .and_then(CanonicalValue::as_map)
        {
            for (field, value) in fields {
                flat.insert(field.clone(), value.clone());
            }
        }
        let mut extras = BTreeMap::new();
        for (name, value) in &partitions {
            if name == SELF_PARTITION || resolved.components.contains_key(name) {
                continue;
            }
            extras.insert(name.clone(), value.clone());
        }

        match &def.upgrade {
            Some(function) => {
                let index = resolved.site.0;
                let lua = self.interpreter(index)?.lua();
                let table = self.defs.push_record(lua, resolved, &flat)?;
                let value = self.invoke(index, function, (table,), Budget::default())?;
                let Value::Table(returned) = value else {
                    return Err(PluginError::NotATable {
                        where_: format!("schema `{schema}` upgrade"),
                    });
                };
                let mut upgraded = BTreeMap::new();
                for pair in returned.pairs::<String, Value>() {
                    let (field, value) = pair?;
                    let Some(owner) = resolved.owners.get(&field) else {
                        return Err(PluginError::UnknownField {
                            schema: schema.to_string(),
                            field,
                        });
                    };
                    let spec = self.defs.field_spec(resolved, &field, owner);
                    let canonical = if matches!(value, Value::Nil) {
                        CanonicalValue::Null
                    } else {
                        lua_value::take(value, spec, &format!("{schema}.{field} upgrade"))?
                    };
                    upgraded.insert(field, canonical);
                }
                flat = upgraded;
            }
            None => {
                // 没有 upgrade：只接受"加东西"的变化，旧字段必须仍被当前 Schema 认识。
                for field in flat.keys() {
                    if !resolved.owners.contains_key(field) {
                        return Err(PluginError::UnknownField {
                            schema: schema.to_string(),
                            field: field.clone(),
                        });
                    }
                }
            }
        }

        self.require_complete(schema, resolved, def, &flat, &present)?;
        self.defs.encode(schema, resolved, &flat, &extras, &present)
    }

    /// 调用 Trait 写方法，返回新的 payload。测试用；库里走 [`Registry::call_at`]。
    pub fn call(
        &self,
        schema: &VersionedName,
        trait_id: &TraitId,
        method: &str,
        payload: &CanonicalValue,
        args: &CanonicalValue,
    ) -> Result<CanonicalValue, PluginError> {
        self.call_at(
            schema,
            trait_id,
            method,
            payload,
            args,
            Hlc {
                physical_ms: 0,
                logical: 0,
                node_id: 0,
            },
        )
    }

    /// 带写入时刻的写方法调用。写方法只能从 `ctx.now` 读时间。
    pub fn call_at(
        &self,
        schema: &VersionedName,
        trait_id: &TraitId,
        method: &str,
        payload: &CanonicalValue,
        args: &CanonicalValue,
        now: Hlc,
    ) -> Result<CanonicalValue, PluginError> {
        self.call_with_budget(
            schema,
            trait_id,
            method,
            payload,
            args,
            now,
            Budget::default(),
        )
    }

    /// 带预算的写方法调用。
    #[expect(
        clippy::too_many_arguments,
        reason = "写方法要同时带上旧记录、参数、写入时刻和预算"
    )]
    pub fn call_with_budget(
        &self,
        schema: &VersionedName,
        trait_id: &TraitId,
        method: &str,
        payload: &CanonicalValue,
        args: &CanonicalValue,
        now: Hlc,
        budget: Budget,
    ) -> Result<CanonicalValue, PluginError> {
        let resolved = self.defs.schema(schema)?;
        let trait_def = self.defs.trait_def(trait_id)?;
        let Some(signature) = trait_def.write.get(method) else {
            return Err(PluginError::UnknownMethod {
                trait_id: trait_id.to_string(),
                method: method.to_owned(),
            });
        };
        let args = normalize_args(args)?;
        for (name, spec) in &signature.args {
            match args.get(name) {
                Some(CanonicalValue::Null) | None => {
                    if !matches!(spec, TypeSpec::Optional(_)) {
                        return Err(PluginError::MissingField {
                            schema: trait_id.to_string(),
                            field: name.clone(),
                        });
                    }
                }
                Some(value) => {
                    lua_value::check(value, spec, &format!("{trait_id}.{method}.{name}"))?;
                }
            }
        }
        for name in args.keys() {
            if !signature.args.contains_key(name) {
                return Err(PluginError::UnknownField {
                    schema: trait_id.to_string(),
                    field: name.clone(),
                });
            }
        }

        let record = self.defs.decode(schema, resolved, payload)?;
        let site = self.defs.impl_site(schema, resolved, trait_id)?;
        let mut flat = record.fields;
        let present = record.present;
        let (plugin, function, input, component) = match site {
            ImplSite::Explicit(site) => {
                let (_, def) = self.defs.impl_def(&site);
                let function =
                    def.methods
                        .get(method)
                        .ok_or_else(|| PluginError::UnknownMethod {
                            trait_id: trait_id.to_string(),
                            method: method.to_owned(),
                        })?;
                let lua = self.interpreter(site.0)?.lua();
                (
                    site.0,
                    function,
                    self.defs.push_record(lua, resolved, &flat)?,
                    None,
                )
            }
            ImplSite::Delegated { alias } => {
                if !present.contains(&alias) {
                    return Err(PluginError::ComponentAbsent {
                        schema: schema.to_string(),
                        component: alias,
                    });
                }
                let site = resolved.components[&alias];
                let (_, component) = self.defs.component(site);
                let Some(behavior) = component.behaviors.get(trait_id) else {
                    for (name, value) in args {
                        let Some(field_spec) = component.fields.get(&name) else {
                            return Err(PluginError::manifest(format!(
                            "`{trait_id}.{method}` is delegated to `{}`, which has no field `{name}`",
                            component.id
                        )));
                        };
                        lua_value::check(
                            &value,
                            field_spec,
                            &format!("{trait_id}.{method}.{name}"),
                        )?;
                        flat.insert(name, value);
                    }
                    return self
                        .defs
                        .encode(schema, resolved, &flat, &record.extras, &present);
                };
                (
                    site.0,
                    &behavior[method],
                    self.component_table(site.0, component, &flat)?,
                    Some(component),
                )
            }
        };
        let lua = self.interpreter(plugin)?.lua();
        let args_table = lua_value::push_fields(lua, &args, |name| signature.args.get(name))?;
        let ctx = lua.create_table()?;
        ctx.raw_set("now", lua_value::push(lua, &CanonicalValue::Hlc(now))?)?;
        let value = self.invoke(plugin, function, (input, args_table, ctx), budget)?;
        let Value::Table(table) = value else {
            return Err(PluginError::NotATable {
                where_: format!("{trait_id}.{method}"),
            });
        };
        // nil 清除字段。组件委托只能替换自己的字段，其他分区原样保留。
        for (name, value) in &mut flat {
            if component.is_none_or(|c| c.fields.contains_key(name)) {
                *value = CanonicalValue::Null;
            }
        }
        for pair in table.pairs::<String, Value>() {
            let (field, value) = pair?;
            let spec = match component {
                Some(c) => c.fields.get(&field),
                None => resolved
                    .owners
                    .get(&field)
                    .map(|owner| self.defs.field_spec(resolved, &field, owner)),
            }
            .ok_or_else(|| PluginError::UnknownField {
                schema: schema.to_string(),
                field: field.clone(),
            })?;
            let canonical = lua_value::take(value, spec, &format!("{schema}.{field}"))?;
            flat.insert(field, canonical);
        }
        if let Some(component) = component {
            for (field, spec) in &component.fields {
                if !matches!(spec, TypeSpec::Optional(_) | TypeSpec::Any)
                    && matches!(flat.get(field), None | Some(CanonicalValue::Null))
                {
                    return Err(PluginError::MissingField {
                        schema: schema.to_string(),
                        field: field.clone(),
                    });
                }
            }
        }
        self.defs
            .encode(schema, resolved, &flat, &record.extras, &present)
    }

    /// 一个实体当前具备的 Trait 值，按短名分组。
    pub fn trait_table(
        &self,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<BTreeMap<String, CanonicalValue>, PluginError> {
        let resolved = self.defs.schema(schema)?;
        let traits: Vec<TraitId> = resolved.traits.iter().cloned().collect();
        let mut out = BTreeMap::new();
        for trait_id in traits {
            if let Some(value) = self.extract(schema, &trait_id, payload)? {
                let short = trait_id
                    .name()
                    .rsplit('/')
                    .next()
                    .unwrap_or(trait_id.name())
                    .to_owned();
                if out.insert(short.clone(), value).is_some() {
                    return Err(PluginError::manifest(format!(
                        "schema `{schema}` has two traits with the short name `{short}`"
                    )));
                }
            }
        }
        Ok(out)
    }

    /// 一条实体在这条投影里的全部行。
    ///
    /// `from` 是 OR 并集：命中任意一个数据源 Trait 的实体都进来。
    /// `map` 产出 0～1 行，`flat_map` 产出 0～N 行（上限 [`MAX_PROJECTION_ROWS`]）。
    pub fn projection_rows(
        &self,
        meta: &ProjectionMeta,
        entity: EntityId,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<BTreeMap<IndexKey, Vec<u8>>, PluginError> {
        // 数据源按完整的 TraitId（含命名空间和大版本）匹配，不按短名。
        let resolved = self.defs.schema(schema)?;
        if !meta.traits.iter().any(|id| resolved.traits.contains(id)) {
            return Ok(BTreeMap::new());
        }
        let Some(table) = self.projection_table(meta, entity, schema, resolved, payload)? else {
            return Ok(BTreeMap::new());
        };
        self.map_input(meta, entity, table)
    }

    /// 上游只传逻辑键和覆盖值；物理行的身份不作为实体引用交给 Lua。
    pub(crate) fn derived_rows(
        &self,
        meta: &ProjectionMeta,
        identity: EntityId,
        left: &CanonicalValue,
        right: Option<&CanonicalValue>,
    ) -> Result<BTreeMap<IndexKey, Vec<u8>>, PluginError> {
        let lua = self.interpreter(meta.plugin)?.lua();
        let push = |row| lua_value::push_typed(lua, row, &TypeSpec::Map);
        let table = if let Some(right) = right {
            let pair = lua.create_table_with_capacity(0, 2)?;
            pair.raw_set("left", push(left)?)?;
            pair.raw_set("right", push(right)?)?;
            pair
        } else {
            let Value::Table(row) = push(left)? else {
                unreachable!("upstream records are maps")
            };
            row
        };
        self.map_input(meta, identity, table)
    }

    fn map_input(
        &self,
        meta: &ProjectionMeta,
        entity: EntityId,
        table: mlua::Table,
    ) -> Result<BTreeMap<IndexKey, Vec<u8>>, PluginError> {
        let def = self.defs.projection_def(meta);
        if let Some(filter) = &def.filter {
            let verdict = self.invoke(meta.plugin, filter, (table.clone(),), Budget::default())?;
            match verdict {
                Value::Nil | Value::Boolean(false) => return Ok(BTreeMap::new()),
                _ => {}
            }
        }
        if let Some(map) = &def.map {
            return self.map_row(meta, entity, map, table);
        }
        let Some(flat_map) = &def.flat_map else {
            return Err(PluginError::manifest(format!(
                "projection `{}` has neither `map` nor `flat_map`",
                meta.name
            )));
        };
        self.flat_map_rows(meta, entity, flat_map, table)
    }

    /// 跑一条投影的一行。`flat_map` 投影只取第一行；需要全部行时用
    /// [`Registry::projection_rows`]。
    pub fn projection_row(
        &self,
        meta: &ProjectionMeta,
        entity: EntityId,
        schema: &VersionedName,
        payload: &CanonicalValue,
    ) -> Result<Option<(IndexKey, Vec<u8>)>, PluginError> {
        Ok(self
            .projection_rows(meta, entity, schema, payload)?
            .into_iter()
            .next())
    }

    /// 算子看到的 `t`：一个实体当前具备的全部 Trait 值，按短名分组。
    ///
    /// 数据源 Trait 按 `from` 的顺序先占短名；其余 Trait 短名冲突时 std/ 优先，
    /// 再按 TraitId 顺序。某个无关 Trait 的 extract 出错只让它缺席，不连累这一行；
    /// 数据源 Trait 读不出来是这条投影的错误。
    ///
    /// 这里放进 `t` 的每个 Trait 都是这一行结果的依赖，`projection_hash` 必须
    /// 覆盖它们的定义；`from` 只决定哪些实体值得算这一行。
    fn projection_table(
        &self,
        meta: &ProjectionMeta,
        entity: EntityId,
        schema: &VersionedName,
        resolved: &ResolvedSchema,
        payload: &CanonicalValue,
    ) -> Result<Option<mlua::Table>, PluginError> {
        let mut ordered: Vec<&TraitId> = Vec::new();
        for trait_id in &meta.traits {
            if resolved.traits.contains(trait_id) && !ordered.contains(&trait_id) {
                ordered.push(trait_id);
            }
        }
        let mut others: Vec<&TraitId> = resolved
            .traits
            .iter()
            .filter(|id| !meta.traits.contains(id))
            .collect();
        others.sort_by_key(|id| (!id.name().starts_with("std/"), (*id).clone()));
        ordered.extend(others);

        let lua = self.interpreter(meta.plugin)?.lua();
        let table = lua.create_table()?;
        // 完整名只指向声明的来源。放在 __index 中，不改变 pairs(t) 的旧形状。
        let sources = lua.create_table()?;
        let mut used = BTreeSet::new();
        let mut matched = false;
        for trait_id in ordered {
            let source = meta.traits.contains(trait_id);
            // 来源排在辅助能力前。没有来源就不用解码其他分区。
            if !source && !matched {
                return Ok(None);
            }
            let short = short_name(trait_id);
            if !source && used.contains(&short) {
                continue;
            }
            match self.extract(schema, trait_id, payload) {
                Ok(Some(value)) => {
                    matched |= source;
                    let read = &self.defs.trait_def(trait_id)?.read;
                    let fields = value.as_map().expect("extracted trait is a map");
                    let fields = lua_value::push_fields(lua, fields, |name| read.get(name))?;
                    if source {
                        sources.raw_set(trait_id.to_string(), &fields)?;
                    }
                    if used.insert(short.clone()) {
                        table.raw_set(short, fields)?;
                    }
                }
                // 区分“声明了但这个实例不提供”和没有声明，避免错误回落到其他能力。
                Ok(None) if source => sources.raw_set(trait_id.to_string(), false)?,
                Ok(None) => {}
                Err(error) => {
                    if source {
                        return Err(error);
                    }
                }
            }
        }
        if !matched {
            return Ok(None);
        }
        let meta = lua.create_table()?;
        meta.raw_set("__index", sources)?;
        meta.raw_set("__metatable", false)?;
        table.set_metatable(Some(meta))?;
        table.raw_set("id", lua_value::push(lua, &CanonicalValue::Ref(entity))?)?;
        table.raw_set("schema", schema.to_string())?;
        Ok(Some(table))
    }

    /// `map`：一次调用产出 0～1 行（`key` 数组，`value` 覆盖值）。
    fn map_row(
        &self,
        meta: &ProjectionMeta,
        entity: EntityId,
        id: &FnId,
        table: mlua::Table,
    ) -> Result<BTreeMap<IndexKey, Vec<u8>>, PluginError> {
        let values =
            self.interpreter(meta.plugin)?
                .invoke_multi(id, (table,), Budget::default())?;
        let mut values = values.into_iter();
        let key = values.next().unwrap_or(Value::Nil);
        let value = values.next().unwrap_or(Value::Nil);
        let Value::Table(key) = key else {
            return Ok(BTreeMap::new());
        };
        let mut parts = Vec::new();
        for (index, item) in key.sequence_values::<Value>().enumerate() {
            let item = item?;
            let canonical = lua_value::take_any(item, &format!("{} key[{index}]", meta.name))?;
            parts.push(KeyComponent::asc(key_scalar(canonical, &meta.name)?));
        }
        let value = projection_value(self.defs.projection_def(meta), value)?;
        Ok(BTreeMap::from([(IndexKey::new(parts, entity), value)]))
    }

    /// `flat_map`：一次调用产出一张 `{ key = {...}, value = ... }` 的数组。
    fn flat_map_rows(
        &self,
        meta: &ProjectionMeta,
        entity: EntityId,
        id: &FnId,
        table: mlua::Table,
    ) -> Result<BTreeMap<IndexKey, Vec<u8>>, PluginError> {
        let values =
            self.interpreter(meta.plugin)?
                .invoke_multi(id, (table,), Budget::default())?;
        let rows = values.into_iter().next().unwrap_or(Value::Nil);
        let Value::Table(rows) = rows else {
            return Ok(BTreeMap::new());
        };
        // 只有旧式公开实体索引按 (逻辑键, 实体) 覆盖；流里的每个展开项都是一份贡献。
        // 求和也一样：同一次 flat_map 里重复的逻辑键各算一份，不能在进聚合前被覆盖掉。
        let def = self.defs.projection_def(meta);
        let per_slot =
            def.upstream.is_some() || !def.index || def.distinct || def.aggregate.is_some();
        let mut out: BTreeMap<IndexKey, Vec<u8>> = BTreeMap::new();
        for (index, pair) in rows.sequence_values::<Value>().enumerate() {
            if index >= MAX_PROJECTION_ROWS {
                return Err(PluginError::manifest(format!(
                    "projection `{}` too many rows for entity {entity} (>{MAX_PROJECTION_ROWS})",
                    meta.name
                )));
            }
            let pair = pair?;
            let Value::Table(pair) = pair else {
                return Err(PluginError::manifest(format!(
                    "projection `{}` flat_map row {index} must be a table with `key` and `value`",
                    meta.name
                )));
            };
            let key = pair.raw_get::<Value>("key")?;
            let Value::Table(key) = key else {
                return Err(PluginError::manifest(format!(
                    "projection `{}` flat_map row {index} must have a `key` array",
                    meta.name
                )));
            };
            let mut parts = Vec::new();
            for (slot, item) in key.sequence_values::<Value>().enumerate() {
                let item = item?;
                let canonical = lua_value::take_any(item, &format!("{} key[{slot}]", meta.name))?;
                parts.push(KeyComponent::asc(key_scalar(canonical, &meta.name)?));
            }
            let value = projection_value(def, pair.raw_get("value")?)?;
            let source = if per_slot {
                projection::output_slot(entity, index)
            } else {
                entity
            };
            out.insert(IndexKey::new(parts, source), value);
        }
        Ok(out)
    }

    /// 跑一条跨线程可描述的单函数任务。
    pub fn run_task(&self, task: &Task) -> Result<TaskOutcome, PluginError> {
        let index = self
            .defs
            .plugins
            .iter()
            .position(|plugin| plugin.id() == task.plugin)
            .ok_or_else(|| PluginError::manifest(format!("no plugin `{}`", task.plugin)))?;
        let interpreter = self.interpreter(index)?;
        let lua = interpreter.lua();
        let invoked = match task.args.as_slice() {
            [] => interpreter.invoke(&task.function, (), task.budget),
            [one] => interpreter.invoke(&task.function, (push_args(lua, one)?,), task.budget),
            [one, two] => interpreter.invoke(
                &task.function,
                (push_args(lua, one)?, push_args(lua, two)?),
                task.budget,
            ),
            _ => {
                return Err(PluginError::manifest(
                    "task supports at most two arguments".to_owned(),
                ));
            }
        };
        match invoked? {
            Invoked::Preempted => Ok(TaskOutcome::Preempted),
            Invoked::Value(value) => Ok(TaskOutcome::Value(lua_value::take_any(value, "task")?)),
        }
    }

    fn invoke(
        &self,
        plugin: usize,
        function: &FnId,
        args: impl mlua::IntoLuaMulti,
        budget: Budget,
    ) -> Result<Value, PluginError> {
        match self.interpreter(plugin)?.invoke(function, args, budget)? {
            Invoked::Value(value) => Ok(value),
            Invoked::Preempted => Err(PluginError::Preempted),
        }
    }
}

fn resolve_schema(
    plugins: &[Plugin],
    components: &BTreeMap<VersionedName, Site>,
    site: Site,
    def: &SchemaDef,
) -> Result<ResolvedSchema, PluginError> {
    let mut resolved_components = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for (alias, reference) in &def.compose {
        let Some(component_site) = components.get(&reference.name).copied() else {
            return Err(PluginError::UnknownComponent {
                schema: def.id.to_string(),
                component: reference.name.to_string(),
            });
        };
        let component = &plugins[component_site.0].declarations().components[component_site.1];
        for field in component.fields.keys() {
            if let Some(previous) = owners.insert(field.clone(), Owner::Component(alias.clone())) {
                return Err(duplicate_field(def, field, &previous, alias));
            }
        }
        resolved_components.insert(alias.clone(), component_site);
    }
    for field in def.fields.keys() {
        if let Some(previous) = owners.insert(field.clone(), Owner::SelfFields) {
            return Err(duplicate_field(def, field, &previous, SELF_PARTITION));
        }
    }
    Ok(ResolvedSchema {
        site,
        components: resolved_components,
        owners,
        traits: BTreeSet::new(),
    })
}

fn normalize_args(args: &CanonicalValue) -> Result<BTreeMap<String, CanonicalValue>, PluginError> {
    match args {
        CanonicalValue::Null => Ok(BTreeMap::new()),
        CanonicalValue::Map(map) => Ok(map.clone()),
        _ => Err(PluginError::manifest("arguments must be a map")),
    }
}

// 在差分抵消之前检查贡献，实体源和派生源共用这个边界。
fn projection_value(def: &ProjectionDef, value: Value) -> Result<Vec<u8>, PluginError> {
    if def.aggregate.is_some() {
        let Value::Integer(n) = value else {
            return Err(PluginError::manifest(format!(
                "{}: aggregate sum contribution must be an integer",
                def.name
            )));
        };
        let n = lua_value::lua_to_i64(n);
        if !(-lua_value::MAX_SAFE_INT..=lua_value::MAX_SAFE_INT).contains(&n) {
            return Err(PluginError::manifest(format!(
                "{}: aggregate sum contribution exceeds Lua's exact range",
                def.name
            )));
        }
        return Ok(CanonicalValue::Int(n).encode());
    }
    Ok(lua_value::take_any(value, &format!("{} value", def.name))?.encode())
}

fn key_scalar(value: CanonicalValue, projection: &str) -> Result<KeyScalar, PluginError> {
    Ok(match value {
        CanonicalValue::Null => KeyScalar::Null,
        CanonicalValue::Bool(value) => KeyScalar::Bool(value),
        CanonicalValue::Int(value) => KeyScalar::Int(value),
        CanonicalValue::String(value) => KeyScalar::Text(value),
        CanonicalValue::Bytes(value) => KeyScalar::Bytes(value),
        CanonicalValue::Ref(entity) => KeyScalar::Ref(entity),
        CanonicalValue::Hlc(hlc) => {
            KeyScalar::Int(i64::try_from(hlc.physical_ms).map_err(|_| {
                PluginError::manifest(format!(
                    "projection `{projection}` key time is out of range"
                ))
            })?)
        }
        CanonicalValue::Float(_) => {
            return Err(PluginError::manifest(format!(
                "projection `{projection}` key cannot be a float"
            )));
        }
        CanonicalValue::List(_) | CanonicalValue::Map(_) | CanonicalValue::Blob(_) => {
            return Err(PluginError::manifest(format!(
                "projection `{projection}` key must be a scalar"
            )));
        }
    })
}

fn duplicate_field(def: &SchemaDef, field: &str, previous: &Owner, next: &str) -> PluginError {
    PluginError::DuplicateField {
        schema: def.id.to_string(),
        field: field.to_owned(),
        left: match previous {
            Owner::Component(alias) => alias.clone(),
            Owner::SelfFields => SELF_PARTITION.to_owned(),
        },
        right: next.to_owned(),
    }
}

fn short_name(trait_id: &TraitId) -> String {
    trait_id
        .name()
        .rsplit('/')
        .next()
        .unwrap_or(trait_id.name())
        .to_owned()
}

/// 整数写进浮点字段时提升为浮点，和 Lua 侧 `take` 的规则一致。
fn coerce(value: CanonicalValue, spec: &TypeSpec) -> CanonicalValue {
    match (spec, value) {
        (TypeSpec::Optional(inner), value) => coerce(value, inner),
        (TypeSpec::Float, CanonicalValue::Int(number)) => CanonicalValue::Float(number as f64),
        (_, value) => value,
    }
}
