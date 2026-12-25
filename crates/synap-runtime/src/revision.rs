//! 定义的修订。
//!
//! 修订是规范字节的 blake3，不含块的 `entity_id` 和 `hlc`。
//! 数据块的 `schema_version` 写 Schema 的修订；组件修订写在自己的分区里。
//! 定义块用修订派生身份，同一份定义在两台设备上是同一块。

use std::collections::{BTreeMap, BTreeSet};

use synap_core::{Block, BlockHash, BlockHeader, EntityId, Hlc, SchemaId, TraitId};

use crate::error::PluginError;
use crate::fnid::FnId;
use crate::manifest::{
    Aggregate, ComponentDef, ConstructEntry, Declarations, ImplDef, ProjectionDef, SchemaDef,
    TraitDef, ViewDef,
};
use crate::types::{parse_trait, TypeSpec, VersionedName};

/// payload 分区里记下组件修订的键。字段名不能以 `$` 开头，所以不会和用户字段相撞。
pub const PARTITION_REV: &str = "$rev";

const MAGIC: &str = "synap-def-v1";
/// 写在种类之前的标记：这条定义在 `--!strict` 下写成。没有它的旧定义字节不变。
const STRICT: &str = "strict";

/// 一条定义的身份。大版本算在里面：`note@1` 和 `note@2` 是两条定义。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DefKey {
    /// Trait。
    Trait(TraitId),
    /// 组件。
    Component(VersionedName),
    /// Schema。
    Schema(VersionedName),
    /// 显式 Impl。
    Impl(TraitId, VersionedName),
    /// 投影。
    Projection(String),
    /// 声明式视图。
    View(VersionedName),
}

impl DefKey {
    /// 在根的 `defs` 树里的键。就是它的显示形式：种类前缀让不同种类不会撞。
    pub fn encode(&self) -> Vec<u8> {
        self.to_string().into_bytes()
    }
}

impl std::fmt::Display for DefKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Trait(id) => write!(f, "trait {id}"),
            Self::Component(id) => write!(f, "component {id}"),
            Self::Schema(id) => write!(f, "schema {id}"),
            Self::Impl(trait_id, schema) => write!(f, "impl {trait_id} for {schema}"),
            Self::Projection(name) => write!(f, "projection {name}"),
            Self::View(id) => write!(f, "view {id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MethodShape {
    args: BTreeMap<String, String>,
    doc: String,
}

/// 参与兼容性比较的形状。函数体不在这里：改函数只是新修订。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    Trait {
        id: TraitId,
        doc: String,
        read: BTreeMap<String, String>,
        write: BTreeMap<String, MethodShape>,
    },
    Component {
        id: VersionedName,
        doc: String,
        fields: BTreeMap<String, String>,
        merge: Option<String>,
        traits: Vec<String>,
    },
    Schema {
        id: VersionedName,
        doc: String,
        compose: BTreeMap<String, (String, bool)>,
        fields: BTreeMap<String, String>,
        merge: BTreeMap<String, String>,
        delegates: BTreeMap<String, String>,
        args: Option<BTreeMap<String, String>>,
        on_delete_conflict: Option<String>,
        entry: Option<ConstructEntry>,
    },
    Impl {
        trait_id: TraitId,
        schema: VersionedName,
        doc: String,
    },
    Projection {
        name: String,
        traits: Vec<TraitId>,
        upstream: Option<String>,
        join: Option<(String, usize)>,
        distinct: bool,
        index: bool,
        aggregate: Option<Aggregate>,
    },
    /// 声明式视图。`render` 只经由 `source` 参与修订：布局调整就是新修订，不改形状。
    View {
        id: VersionedName,
        schema: Option<VersionedName>,
        projection: Option<String>,
        traits: Vec<TraitId>,
        slot: String,
        densities: Vec<String>,
        label: Option<String>,
        doc: Option<String>,
        /// 原始声明片段。`synthesize` 原样写回，`render` 由它重新解析出来。
        source: String,
    },
}

/// 一条已规范化的定义。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionRecord {
    key: DefKey,
    owner: String,
    shape: Shape,
    functions: BTreeMap<String, String>,
    strict: bool,
    canonical: Vec<u8>,
    revision: [u8; 32],
}

impl DefinitionRecord {
    /// 身份。
    pub fn key(&self) -> &DefKey {
        &self.key
    }

    /// 声明它的插件。
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// 规范字节的 blake3。
    pub fn revision(&self) -> [u8; 32] {
        self.revision
    }

    /// 进库的字节，就是参与哈希的那些。
    pub fn canonical(&self) -> &[u8] {
        &self.canonical
    }

    fn has_code(&self) -> bool {
        !self.functions.is_empty() || matches!(self.shape, Shape::View { .. })
    }

    #[cfg(test)]
    pub(crate) fn is_strict(&self) -> bool {
        self.strict
    }

    /// Schema 的名义身份。别的种类没有。
    pub fn schema_name(&self) -> Option<&SchemaId> {
        match &self.key {
            DefKey::Schema(name) => Some(&name.name),
            _ => None,
        }
    }

    /// 从定义块的 payload 还原。
    pub fn decode(bytes: &[u8]) -> Result<Self, PluginError> {
        let (owner, strict, shape, functions) = parse(bytes)?;
        let key = shape.key();
        let revision = *blake3::hash(bytes).as_bytes();
        Ok(Self {
            key,
            owner,
            shape,
            functions,
            strict,
            canonical: bytes.to_vec(),
            revision,
        })
    }

    /// 这条定义引用到的其他定义，按身份去重。字段类型不算引用：
    /// 它们只能是内置标量，不指向另一条定义。
    ///
    /// 依赖解析（[`crate::resolve`]）用它把一组候选定义连成图；同一条记录
    /// 引用自己所属插件的另一条定义时也照常返回，由调用方忽略自环。
    pub fn references(&self) -> Vec<DefKey> {
        let mut found = std::collections::BTreeSet::new();
        match &self.shape {
            // Trait 的读写形状只由类型描述组成，不引用别的定义。
            Shape::Trait { .. } => {}
            Shape::Component { traits, .. } => {
                for text in traits {
                    if let Ok(id) = crate::types::parse_trait(text) {
                        found.insert(DefKey::Trait(id));
                    }
                }
            }
            Shape::Schema {
                compose,
                delegates,
                entry,
                ..
            } => {
                for (name, _) in compose.values() {
                    if let Ok(id) = VersionedName::parse(name) {
                        found.insert(DefKey::Component(id));
                    }
                }
                for text in delegates.keys() {
                    if let Ok(id) = crate::types::parse_trait(text) {
                        found.insert(DefKey::Trait(id));
                    }
                }
                if let Some(entry) = entry.as_ref() {
                    if let Some(requires) = &entry.requires {
                        found.insert(DefKey::Trait(requires.clone()));
                    }
                    if let Some(provides) = &entry.provides {
                        found.insert(DefKey::Trait(provides.clone()));
                    }
                }
            }
            Shape::Impl {
                trait_id, schema, ..
            } => {
                found.insert(DefKey::Trait(trait_id.clone()));
                found.insert(DefKey::Schema(schema.clone()));
            }
            Shape::Projection {
                traits,
                upstream,
                join,
                ..
            } => {
                for id in traits {
                    found.insert(DefKey::Trait(id.clone()));
                }
                if let Some(name) = upstream {
                    found.insert(DefKey::Projection(name.clone()));
                }
                if let Some((right, _)) = join {
                    found.insert(DefKey::Projection(right.clone()));
                }
            }
            Shape::View {
                schema,
                projection,
                traits,
                ..
            } => {
                if let Some(schema) = schema {
                    found.insert(DefKey::Schema(schema.clone()));
                }
                // 系统投影由内核提供，没有对应的插件定义。
                if let Some(projection) = projection
                    .as_ref()
                    .filter(|name| !crate::view_validate::system_projection(name))
                {
                    found.insert(DefKey::Projection(projection.clone()));
                }
                for id in traits {
                    found.insert(DefKey::Trait(id.clone()));
                }
            }
        }
        found.into_iter().collect()
    }

    /// 同号下的结构变化。函数体和文档的变化不是破坏。
    ///
    /// 破坏时返回给人看的原因，调用方应拒绝安装。
    pub fn ensure_compatible(&self, next: &Self) -> Result<(), String> {
        if self.key != next.key {
            return Ok(());
        }
        let breaks = shape_breaks(&self.shape, &next.shape);
        // 投影同名即兼容：`from` 增减 Trait、`map`↔`flat_map` 切换只改变同一条
        // 定义的修订（`def_hash` 覆盖它们），命名空间随之切换并重建，
        // 不拒绝安装。读侧按修订解析游标，旧命名空间在重建期间继续服务。
        if breaks.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "incompatible change to `{}`: {}; declare the next major and write upgrade",
                self.key,
                breaks.join("; ")
            ))
        }
    }
}

/// 把一个插件的声明收成定义。函数源码按 [`FnId`] 取，`strict` 是严格模式下写成的定义。
pub fn from_declarations(
    owner: &str,
    declarations: &Declarations,
    bodies: &BTreeMap<FnId, String>,
    strict: &BTreeSet<DefKey>,
) -> Result<Vec<DefinitionRecord>, PluginError> {
    let mut records = Vec::new();
    for def in &declarations.traits {
        records.push(trait_record(owner, def)?);
    }
    for def in &declarations.components {
        records.push(component_record(owner, def, bodies)?);
    }
    for def in &declarations.schemas {
        records.push(schema_record(owner, def, bodies)?);
    }
    for def in &declarations.impls {
        records.push(impl_record(owner, def, bodies)?);
    }
    for def in &declarations.projections {
        records.push(projection_record(owner, def, bodies)?);
    }
    for def in &declarations.views {
        records.push(view_record(owner, def));
    }
    for record in &mut records {
        // 只有带代码的定义才有检查模式。给文件加上 `--!strict` 不该让 Trait 换修订。
        if record.has_code() && strict.contains(&record.key) {
            record.strict = true;
            record.canonical = encode(owner, true, &record.shape, &record.functions);
            record.revision = *blake3::hash(&record.canonical).as_bytes();
        }
    }
    Ok(records)
}

/// 已装定义拼回一个可加载的 Lua 文件。每条定义各自一段，不共享局部变量。
pub fn synthesize(owner: &str, api: u32, records: &[DefinitionRecord]) -> String {
    let mut records = records.to_vec();
    records.sort_by(|left, right| left.key.cmp(&right.key));
    let strict = records.iter().any(|record| record.strict);
    let mut out = format!(
        "{}plugin {owner:?} {{ api = {api} }}\n",
        if strict { "--!strict\n" } else { "" }
    );
    for record in records {
        out.push('\n');
        if strict && record.has_code() && !record.strict {
            out.push_str(crate::syntax::NONSTRICT);
            out.push('\n');
        }
        out.push_str(&emit(&record));
        out.push('\n');
    }
    out
}

/// 定义块。身份由修订派生，所以两端算出同一块。
pub fn definition_block(record: &DefinitionRecord) -> Block {
    let mut mixed = blake3::Hasher::new();
    mixed.update(b"synap-definition-entity-v1");
    mixed.update(&record.revision);
    let mixed = *mixed.finalize().as_bytes();
    let mut id = [0u8; 16];
    id.copy_from_slice(&mixed[..16]);
    id[6] = (id[6] & 0x0f) | 0x70;
    id[8] = (id[8] & 0x3f) | 0x80;
    Block {
        header: BlockHeader {
            entity_id: EntityId::try_from_bytes(id).expect("version bits are set"),
            parents: Vec::new(),
            schema_id: SchemaId::parse("sys/definition").expect("constant"),
            schema_version: BlockHash::ZERO,
            // 定义块不在时间轴上：身份和内容都由修订决定，时间戳取零。
            // 不能从哈希派生，否则开库时时钟会被追到一个随机的远期值上。
            hlc: Hlc {
                physical_ms: 0,
                logical: 0,
                node_id: 0,
            },
            author: None,
            is_tombstone: false,
        },
        payload: record.canonical.clone(),
    }
}

/// 一个插件当前全部定义的指纹。给 `plugin_version` 用，不写进数据块。
pub fn fingerprint(records: &[DefinitionRecord]) -> BlockHash {
    let mut records = records.to_vec();
    records.sort_by(|left, right| left.key.cmp(&right.key));
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"synap-plugin-fingerprint-v1");
    for record in records {
        hasher.update(record.key.to_string().as_bytes());
        hasher.update(&record.revision);
    }
    BlockHash::from_bytes(*hasher.finalize().as_bytes())
}

/// 修订的十六进制，写进分区。
pub fn revision_hex(revision: &[u8; 32]) -> String {
    revision.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn trait_record(owner: &str, def: &TraitDef) -> Result<DefinitionRecord, PluginError> {
    let write = def
        .write
        .iter()
        .map(|(name, method)| {
            (
                name.clone(),
                MethodShape {
                    args: types(&method.args),
                    doc: method.doc.clone(),
                },
            )
        })
        .collect();
    Ok(finish(
        owner,
        Shape::Trait {
            id: def.id.clone(),
            doc: def.doc.clone(),
            read: types(&def.read),
            write,
        },
        BTreeMap::new(),
    ))
}

fn component_behavior_key(trait_id: &TraitId, method: Option<&str>) -> String {
    let trait_id = trait_id.to_string();
    match method {
        None => format!("impl:{}:{trait_id}:extract", trait_id.len()),
        Some(method) => format!("impl:{}:{trait_id}:method:{method}", trait_id.len()),
    }
}

fn parse_component_behavior_key(key: &str) -> Option<(TraitId, Option<String>)> {
    let rest = key.strip_prefix("impl:")?;
    let (len, rest) = rest.split_once(':')?;
    let len: usize = len.parse().ok()?;
    if len > rest.len() || !rest.is_char_boundary(len) {
        return None;
    }
    let (trait_id, rest) = rest.split_at(len);
    let rest = rest.strip_prefix(':')?;
    let trait_id = parse_trait(trait_id).ok()?;
    if rest == "extract" {
        return Some((trait_id, None));
    }
    let method = rest.strip_prefix("method:")?;
    Some((trait_id, Some(method.to_owned())))
}

fn component_record(
    owner: &str,
    def: &ComponentDef,
    bodies: &BTreeMap<FnId, String>,
) -> Result<DefinitionRecord, PluginError> {
    let mut functions = BTreeMap::new();
    functions.insert("construct".to_owned(), body(bodies, &def.construct)?);
    if let Some(upgrade) = &def.upgrade {
        functions.insert("upgrade".to_owned(), body(bodies, upgrade)?);
    }
    for (trait_id, methods) in &def.behaviors {
        let extract = methods.get("extract").ok_or_else(|| {
            PluginError::manifest(format!(
                "component `{}`: impl `{trait_id}` needs `extract`",
                def.id
            ))
        })?;
        functions.insert(
            component_behavior_key(trait_id, None),
            body(bodies, extract)?,
        );
        for (method, id) in methods {
            if method == "extract" {
                continue;
            }
            functions.insert(
                component_behavior_key(trait_id, Some(method)),
                body(bodies, id)?,
            );
        }
    }
    let mut traits: Vec<String> = def.traits.iter().map(ToString::to_string).collect();
    traits.sort();
    Ok(finish(
        owner,
        Shape::Component {
            id: def.id.clone(),
            doc: def.doc.clone(),
            fields: types(&def.fields),
            merge: def.merge.clone(),
            traits,
        },
        functions,
    ))
}

fn schema_record(
    owner: &str,
    def: &SchemaDef,
    bodies: &BTreeMap<FnId, String>,
) -> Result<DefinitionRecord, PluginError> {
    let mut functions = BTreeMap::new();
    if let Some(construct) = &def.construct {
        functions.insert("construct".to_owned(), body(bodies, construct)?);
    }
    if let Some(upgrade) = &def.upgrade {
        functions.insert("upgrade".to_owned(), body(bodies, upgrade)?);
    }
    for (name, id) in &def.actions {
        functions.insert(format!("action:{name}"), body(bodies, id)?);
    }
    let compose = def
        .compose
        .iter()
        .map(|(alias, reference)| {
            (
                alias.clone(),
                (reference.name.to_string(), reference.optional),
            )
        })
        .collect();
    Ok(finish(
        owner,
        Shape::Schema {
            id: def.id.clone(),
            doc: def.doc.clone(),
            compose,
            fields: types(&def.fields),
            merge: def.merge.clone(),
            delegates: def
                .delegates
                .iter()
                .map(|(trait_id, alias)| (trait_id.to_string(), alias.clone()))
                .collect(),
            args: def.construct_args.as_ref().map(types),
            on_delete_conflict: def.on_delete_conflict.clone(),
            entry: def.entry.clone(),
        },
        functions,
    ))
}

fn impl_record(
    owner: &str,
    def: &ImplDef,
    bodies: &BTreeMap<FnId, String>,
) -> Result<DefinitionRecord, PluginError> {
    let mut functions = BTreeMap::new();
    functions.insert("extract".to_owned(), body(bodies, &def.extract)?);
    for (name, id) in &def.methods {
        functions.insert(format!("method:{name}"), body(bodies, id)?);
    }
    Ok(finish(
        owner,
        Shape::Impl {
            trait_id: def.trait_id.clone(),
            schema: def.schema.clone(),
            doc: def.doc.clone(),
        },
        functions,
    ))
}

fn projection_record(
    owner: &str,
    def: &ProjectionDef,
    bodies: &BTreeMap<FnId, String>,
) -> Result<DefinitionRecord, PluginError> {
    let mut functions = BTreeMap::new();
    if let Some(filter) = &def.filter {
        functions.insert("filter".to_owned(), body(bodies, filter)?);
    }
    // 行的基数改变就是形状改变：`map` 与 `flat_map` 各占一个函数槽。
    let (slot, id) = match (&def.map, &def.flat_map) {
        (Some(id), None) => ("map", id),
        (None, Some(id)) => ("flat_map", id),
        _ => {
            return Err(PluginError::manifest(format!(
                "projection `{}` must declare exactly one of `map` / `flat_map`",
                def.name
            )));
        }
    };
    functions.insert(slot.to_owned(), body(bodies, id)?);
    Ok(finish(
        owner,
        Shape::Projection {
            name: def.name.clone(),
            traits: def.traits.clone(),
            upstream: def.upstream.clone(),
            join: def.join.clone(),
            distinct: def.distinct,
            index: def.index,
            aggregate: def.aggregate,
        },
        functions,
    ))
}

fn view_record(owner: &str, def: &ViewDef) -> DefinitionRecord {
    let mut traits = def.match_spec.traits.clone();
    traits.sort();
    finish(
        owner,
        Shape::View {
            id: def.id.clone(),
            schema: def.match_spec.schema.clone(),
            projection: def.match_spec.projection.clone(),
            traits,
            slot: def.slot.as_str().to_owned(),
            densities: def
                .densities
                .iter()
                .map(|density| density.as_str().to_owned())
                .collect(),
            label: def.label.clone(),
            doc: def.doc.clone(),
            source: def.source.clone(),
        },
        BTreeMap::new(),
    )
}

fn body(bodies: &BTreeMap<FnId, String>, id: &FnId) -> Result<String, PluginError> {
    bodies
        .get(id)
        .cloned()
        .ok_or_else(|| PluginError::manifest(format!("function `{id:?}` has no source span")))
}

fn types(fields: &BTreeMap<String, TypeSpec>) -> BTreeMap<String, String> {
    fields
        .iter()
        .map(|(name, spec)| (name.clone(), spec.describe()))
        .collect()
}

fn finish(owner: &str, shape: Shape, functions: BTreeMap<String, String>) -> DefinitionRecord {
    let key = shape.key();
    let canonical = encode(owner, false, &shape, &functions);
    let revision = *blake3::hash(&canonical).as_bytes();
    DefinitionRecord {
        key,
        owner: owner.to_owned(),
        shape,
        functions,
        strict: false,
        canonical,
        revision,
    }
}

impl Shape {
    fn key(&self) -> DefKey {
        match self {
            Self::Trait { id, .. } => DefKey::Trait(id.clone()),
            Self::Component { id, .. } => DefKey::Component(id.clone()),
            Self::Schema { id, .. } => DefKey::Schema(id.clone()),
            Self::Impl {
                trait_id, schema, ..
            } => DefKey::Impl(trait_id.clone(), schema.clone()),
            Self::Projection { name, .. } => DefKey::Projection(name.clone()),
            Self::View { id, .. } => DefKey::View(id.clone()),
        }
    }
}

fn shape_breaks(old: &Shape, new: &Shape) -> Vec<String> {
    match (old, new) {
        (
            Shape::Trait {
                read: old_read,
                write: old_write,
                ..
            },
            Shape::Trait {
                read: new_read,
                write: new_write,
                ..
            },
        ) => {
            let mut breaks = field_breaks(old_read, new_read);
            for (name, method) in old_write {
                match new_write.get(name) {
                    None => breaks.push(format!("removed method `{name}`")),
                    Some(next) => breaks.extend(field_breaks(&method.args, &next.args)),
                }
            }
            breaks
        }
        (
            Shape::Component {
                fields: old_fields,
                merge: old_merge,
                traits: old_traits,
                ..
            },
            Shape::Component {
                fields: new_fields,
                merge: new_merge,
                traits: new_traits,
                ..
            },
        ) => {
            let mut breaks = field_breaks(old_fields, new_fields);
            if old_merge != new_merge {
                breaks.push("merge strategy changed".to_owned());
            }
            for name in old_traits {
                if !new_traits.contains(name) {
                    breaks.push(format!("removed trait `{name}`"));
                }
            }
            breaks
        }
        (
            Shape::Schema {
                compose: old_compose,
                fields: old_fields,
                merge: old_merge,
                delegates: old_delegates,
                args: old_args,
                on_delete_conflict: old_policy,
                ..
            },
            Shape::Schema {
                compose: new_compose,
                fields: new_fields,
                merge: new_merge,
                delegates: new_delegates,
                args: new_args,
                on_delete_conflict: new_policy,
                ..
            },
        ) => {
            let mut breaks = field_breaks(old_fields, new_fields);
            breaks.extend(compose_breaks(old_compose, new_compose));
            if old_merge != new_merge {
                breaks.push("field merge changed".to_owned());
            }
            if old_delegates != new_delegates {
                breaks.push("delegate changed".to_owned());
            }
            if old_policy != new_policy {
                breaks.push("on_delete_conflict changed".to_owned());
            }
            match (old_args, new_args) {
                (Some(old_args), Some(new_args)) => breaks.extend(field_breaks(old_args, new_args)),
                (Some(_), None) | (None, Some(_)) => {
                    breaks.push("construct args changed".to_owned());
                }
                (None, None) => {}
            }
            breaks
        }
        (
            Shape::View {
                schema: old_schema,
                projection: old_projection,
                traits: old_traits,
                slot: old_slot,
                densities: old_densities,
                ..
            },
            Shape::View {
                schema: new_schema,
                projection: new_projection,
                traits: new_traits,
                slot: new_slot,
                densities: new_densities,
                ..
            },
        ) => {
            let mut breaks = Vec::new();
            if old_slot != new_slot {
                breaks.push(format!("slot changed from `{old_slot}` to `{new_slot}`"));
            }
            for density in old_densities {
                if !new_densities.contains(density) {
                    breaks.push(format!("removed density `{density}`"));
                }
            }
            breaks.extend(match_breaks(
                old_schema.as_ref().map(ToString::to_string).as_deref(),
                new_schema.as_ref().map(ToString::to_string).as_deref(),
                "schema",
            ));
            breaks.extend(match_breaks(
                old_projection.as_deref(),
                new_projection.as_deref(),
                "projection",
            ));
            for trait_id in new_traits {
                if !old_traits.contains(trait_id) {
                    breaks.push(format!("now requires trait `{trait_id}`"));
                }
            }
            breaks
        }
        (Shape::Projection { .. }, Shape::Projection { .. }) => Vec::new(),
        _ => Vec::new(),
    }
}

/// `match` 收窄：换绑定的目标，或者从「不限定」变成「限定」。
/// 反过来是放宽，不破坏同号兼容。
fn match_breaks(old: Option<&str>, new: Option<&str>, kind: &str) -> Vec<String> {
    match (old, new) {
        (Some(old), Some(new)) if old != new => {
            vec![format!("{kind} match changed from `{old}` to `{new}`")]
        }
        (None, Some(new)) => vec![format!("now requires {kind} `{new}`")],
        (Some(_), None) | (None, None) | (Some(_), Some(_)) => Vec::new(),
    }
}

fn field_breaks(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Vec<String> {
    let mut breaks = Vec::new();
    for (name, old_ty) in old {
        match new.get(name) {
            None => breaks.push(format!("removed field `{name}`")),
            Some(new_ty) if new_ty == old_ty || new_ty == &format!("{old_ty}?") => {}
            Some(new_ty) => breaks.push(format!(
                "field `{name}` changed from `{old_ty}` to `{new_ty}`"
            )),
        }
    }
    for (name, new_ty) in new {
        if !old.contains_key(name) && !new_ty.ends_with('?') {
            breaks.push(format!("added required field `{name}`"));
        }
    }
    breaks
}

fn compose_breaks(
    old: &BTreeMap<String, (String, bool)>,
    new: &BTreeMap<String, (String, bool)>,
) -> Vec<String> {
    let mut breaks = Vec::new();
    for (alias, (name, optional)) in old {
        match new.get(alias) {
            None => breaks.push(format!("removed component `{alias}`")),
            Some((next, next_optional)) if next != name => {
                breaks.push(format!(
                    "component `{alias}` changed from `{name}` to `{next}`"
                ));
            }
            Some((_, next_optional)) if *optional && !next_optional => {
                breaks.push(format!("component `{alias}` became required"));
            }
            Some(_) => {}
        }
    }
    for (alias, (_, optional)) in new {
        if !old.contains_key(alias) && !optional {
            breaks.push(format!("added required component `{alias}`"));
        }
    }
    breaks
}

// 旧定义可能保存裸函数，也可能保存 `key = function(...) ... end,`。
// 合成时统一去掉字段名和尾逗号，再由外层写回。
pub(crate) fn body_of<'a>(key: &str, source: &'a str) -> &'a str {
    let mut body = source.trim();
    if let Some(stripped) = body.strip_suffix(',') {
        body = stripped.trim_end();
    }
    let prefix = format!("{key} =");
    if let Some(stripped) = body.strip_prefix(&prefix) {
        body = stripped.trim_start();
    }
    body
}

// 去掉 `key =` 前缀与行尾逗号，取函数体原文。
fn emit(record: &DefinitionRecord) -> String {
    match &record.shape {
        Shape::Trait {
            id,
            doc,
            read,
            write,
            ..
        } => {
            let mut out = format!("trait \"{id}\" {{\n  read = {{ {} }},\n", map_types(read));
            if !write.is_empty() {
                out.push_str("  write = {\n");
                for (name, method) in write {
                    out.push_str(&format!(
                        "    {name} = {{ args = {{ {} }}, doc = {} }},\n",
                        map_types(&method.args),
                        lua_string(&method.doc)
                    ));
                }
                out.push_str("  },\n");
            }
            if !doc.is_empty() {
                out.push_str(&format!("  doc = {},\n", lua_string(doc)));
            }
            out.push('}');
            out
        }
        Shape::Component {
            id,
            doc,
            fields,
            merge,
            traits,
        } => {
            let mut out = format!(
                "component \"{id}\" {{\n  fields = {{ {} }},\n",
                map_types(fields)
            );
            if let Some(merge) = merge {
                out.push_str(&format!("  merge = {},\n", lua_string(merge)));
            }
            if !traits.is_empty() {
                let mut behaviors: BTreeMap<TraitId, BTreeMap<String, &str>> = BTreeMap::new();
                for (key, source) in &record.functions {
                    if let Some((trait_id, method)) = parse_component_behavior_key(key) {
                        behaviors.entry(trait_id).or_default().insert(
                            method.unwrap_or_else(|| "extract".to_owned()),
                            source.as_str(),
                        );
                    }
                }
                if behaviors.is_empty() {
                    let list = traits
                        .iter()
                        .map(|name| format!("\"{name}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("  impl = {{ {list} }},\n"));
                } else {
                    out.push_str("  impl = {\n");
                    for name in traits {
                        let behavior = parse_trait(name)
                            .ok()
                            .and_then(|trait_id| behaviors.get(&trait_id));
                        let Some(behavior) = behavior else {
                            out.push_str(&format!("    \"{name}\",\n"));
                            continue;
                        };
                        out.push_str(&format!("    [\"{name}\"] = {{\n"));
                        if let Some(source) = behavior.get("extract") {
                            out.push_str(&format!(
                                "      extract = {},\n",
                                body_of("extract", source)
                            ));
                        }
                        for (method, source) in behavior {
                            if method == "extract" {
                                continue;
                            }
                            out.push_str(&format!(
                                "      {method} = {},\n",
                                body_of(method, source)
                            ));
                        }
                        out.push_str("    },\n");
                    }
                    out.push_str("  },\n");
                }
            }
            out.push_str(&format!(
                "  construct = {},\n",
                record
                    .functions
                    .get("construct")
                    .map(|source| body_of("construct", source))
                    .unwrap_or("function() return {} end")
            ));
            if let Some(upgrade) = record.functions.get("upgrade") {
                out.push_str(&format!("  upgrade = {},\n", body_of("upgrade", upgrade)));
            }
            if !doc.is_empty() {
                out.push_str(&format!("  doc = {},\n", lua_string(doc)));
            }
            out.push('}');
            out
        }
        Shape::Schema {
            id,
            doc,
            compose,
            fields,
            merge,
            delegates,
            args,
            on_delete_conflict,
            entry,
        } => {
            let mut out = format!("schema \"{id}\" {{\n");
            if !compose.is_empty() {
                out.push_str("  compose = {\n");
                for (alias, (name, optional)) in compose {
                    let mark = if *optional { "?" } else { "" };
                    out.push_str(&format!("    {alias} = \"{name}{mark}\",\n"));
                }
                out.push_str("  },\n");
            }
            if !fields.is_empty() {
                out.push_str(&format!("  fields = {{ {} }},\n", map_types(fields)));
            }
            if !merge.is_empty() {
                out.push_str(&format!("  merge = {{ {} }},\n", map_types(merge)));
            }
            if !delegates.is_empty() {
                out.push_str(&format!("  delegate = {{ {} }},\n", map_strings(delegates)));
            }
            if let Some(args) = args {
                out.push_str(&format!("  args = {{ {} }},\n", map_types(args)));
            }
            if let Some(construct) = record.functions.get("construct") {
                out.push_str(&format!(
                    "  construct = {},\n",
                    body_of("construct", construct)
                ));
            }
            if let Some(upgrade) = record.functions.get("upgrade") {
                out.push_str(&format!("  upgrade = {},\n", body_of("upgrade", upgrade)));
            }
            if record
                .functions
                .keys()
                .any(|name| name.starts_with("action:"))
            {
                out.push_str("  actions = {\n");
                for (name, source) in &record.functions {
                    if let Some(action) = name.strip_prefix("action:") {
                        out.push_str(&format!("    {action} = {},\n", body_of(action, source)));
                    }
                }
                out.push_str("  },\n");
            }
            if let Some(policy) = on_delete_conflict {
                out.push_str(&format!("  on_delete_conflict = {},\n", lua_string(policy)));
            }
            if let Some(entry) = entry {
                out.push_str("  entry = {\n");
                out.push_str(&format!("    label = {},\n", lua_string(&entry.label)));
                out.push_str(&format!("    subject = {},\n", lua_string(&entry.subject)));
                if let Some(prefill) = &entry.prefill {
                    out.push_str(&format!("    prefill = {},\n", lua_string(prefill)));
                }
                if let Some(requires) = &entry.requires {
                    out.push_str(&format!(
                        "    requires = {},\n",
                        lua_string(&requires.to_string())
                    ));
                }
                if let Some(provides) = &entry.provides {
                    out.push_str(&format!(
                        "    provides = {},\n",
                        lua_string(&provides.to_string())
                    ));
                }
                out.push_str("  },\n");
            }
            if !doc.is_empty() {
                out.push_str(&format!("  doc = {},\n", lua_string(doc)));
            }
            out.push('}');
            out
        }
        Shape::Impl {
            trait_id,
            schema,
            doc,
        } => {
            let mut out = format!("impl \"{trait_id}\" {{\n  schema = \"{schema}\",\n");
            if let Some(extract) = record.functions.get("extract") {
                out.push_str(&format!("  extract = {},\n", body_of("extract", extract)));
            }
            for (name, source) in &record.functions {
                if let Some(method) = name.strip_prefix("method:") {
                    out.push_str(&format!("  {method} = {},\n", body_of(method, source)));
                }
            }
            if !doc.is_empty() {
                out.push_str(&format!("  doc = {},\n", lua_string(doc)));
            }
            out.push('}');
            out
        }
        Shape::Projection {
            name,
            traits,
            upstream,
            join,
            distinct,
            index,
            aggregate,
        } => {
            let from = if let Some(upstream) = upstream {
                format!("{{ projection = {upstream:?} }}")
            } else if traits.len() == 1 {
                format!("\"{}\"", traits[0])
            } else {
                let list = traits
                    .iter()
                    .map(|trait_id| format!("\"{trait_id}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{{ {list} }}")
            };
            let mut out = format!("projection {name:?} {{\n  from = {from},\n");
            if let Some((right, on)) = join {
                out.push_str(&format!(
                    "  join = {{ projection = {right:?}, on = {on} }},\n"
                ));
            }
            if *distinct {
                out.push_str("  distinct = true,\n");
            }
            if let Some(Aggregate::Sum) = aggregate {
                out.push_str("  aggregate = \"sum\",\n");
            }
            if let Some(filter) = record.functions.get("filter") {
                out.push_str(&format!("  filter = {},\n", body_of("filter", filter)));
            }
            for slot in ["map", "flat_map"] {
                if let Some(source) = record.functions.get(slot) {
                    out.push_str(&format!("  {slot} = {},\n", body_of(slot, source)));
                }
            }
            out.push_str(&format!("  index = {index},\n}}"));
            out
        }
        // 视图声明原样写回：`render` 是 `ui.*` 构造出来的树，重新合成它没有意义，
        // 也不该因为序列化口径不同而改掉修订。
        Shape::View { source, .. } => source.clone(),
    }
}

fn map_types(fields: &BTreeMap<String, String>) -> String {
    fields
        .iter()
        .map(|(name, spec)| format!("{name} = \"{spec}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn map_strings(fields: &BTreeMap<String, String>) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{name} = {}", lua_string(value)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn lua_string(text: &str) -> String {
    if !text.contains("]=]") {
        format!("[=[{text}]=]")
    } else {
        format!("[===[{text}]===]")
    }
}

fn encode(
    owner: &str,
    strict: bool,
    shape: &Shape,
    functions: &BTreeMap<String, String>,
) -> Vec<u8> {
    let mut buf = Vec::new();
    put_str(&mut buf, MAGIC);
    put_str(&mut buf, owner);
    if strict {
        put_str(&mut buf, STRICT);
    }
    match shape {
        Shape::Trait {
            id,
            doc,
            read,
            write,
            ..
        } => {
            put_str(&mut buf, "trait");
            put_trait(&mut buf, id);
            put_str(&mut buf, doc);
            put_map(&mut buf, read);
            put_u32(&mut buf, write.len() as u32);
            for (name, method) in write {
                put_str(&mut buf, name);
                put_map(&mut buf, &method.args);
                put_str(&mut buf, &method.doc);
            }
        }
        Shape::Component {
            id,
            doc,
            fields,
            merge,
            traits,
        } => {
            put_str(&mut buf, "component");
            put_name(&mut buf, id);
            put_str(&mut buf, doc);
            put_map(&mut buf, fields);
            put_opt_str(&mut buf, merge.as_deref());
            put_u32(&mut buf, traits.len() as u32);
            for name in traits {
                put_str(&mut buf, name);
            }
        }
        Shape::Schema {
            id,
            doc,
            compose,
            fields,
            merge,
            delegates,
            args,
            on_delete_conflict,
            entry,
        } => {
            // 没有入口声明的旧 Schema 继续用旧布局与旧标签，规范字节不变。
            // 只有显式 `provides` 才用扩展布局与标签。
            put_str(
                &mut buf,
                match entry {
                    Some(entry) if entry.provides.is_some() => "schema-entry-provides",
                    Some(_) => "schema-entry",
                    None => "schema",
                },
            );
            put_name(&mut buf, id);
            put_str(&mut buf, doc);
            put_u32(&mut buf, compose.len() as u32);
            for (alias, (name, optional)) in compose {
                put_str(&mut buf, alias);
                put_str(&mut buf, name);
                buf.push(u8::from(*optional));
            }
            put_map(&mut buf, fields);
            put_map(&mut buf, merge);
            put_map(&mut buf, delegates);
            match args {
                None => buf.push(0),
                Some(args) => {
                    buf.push(1);
                    put_map(&mut buf, args);
                }
            }
            put_opt_str(&mut buf, on_delete_conflict.as_deref());
            if let Some(entry) = entry {
                put_str(&mut buf, &entry.label);
                put_str(&mut buf, &entry.subject);
                put_opt_str(&mut buf, entry.prefill.as_deref());
                put_opt_str(
                    &mut buf,
                    entry.requires.as_ref().map(ToString::to_string).as_deref(),
                );
                if entry.provides.is_some() {
                    put_opt_str(
                        &mut buf,
                        entry.provides.as_ref().map(ToString::to_string).as_deref(),
                    );
                }
            }
        }
        Shape::Impl {
            trait_id,
            schema,
            doc,
        } => {
            put_str(&mut buf, "impl");
            put_trait(&mut buf, trait_id);
            put_name(&mut buf, schema);
            put_str(&mut buf, doc);
        }
        Shape::Projection {
            name,
            traits,
            upstream,
            join,
            distinct,
            index,
            aggregate,
        } => {
            // 没有求和的投影保持旧标签与旧布局，字节和修订不变。
            // 只有 `aggregate` 才追加名字，并因此改用 projection-v3。
            let extended = upstream.is_some() || *distinct || !*index;
            let summed = aggregate.is_some();
            put_str(
                &mut buf,
                if summed {
                    "projection-v3"
                } else if extended {
                    "projection-v2"
                } else {
                    "projection"
                },
            );
            put_str(&mut buf, name);
            put_u32(&mut buf, traits.len() as u32);
            for trait_id in traits {
                put_trait(&mut buf, trait_id);
            }
            if extended || summed {
                put_opt_str(&mut buf, upstream.as_deref());
                match join {
                    None => buf.push(0),
                    Some((right, on)) => {
                        buf.push(1);
                        put_str(&mut buf, right);
                        put_u32(&mut buf, *on as u32);
                    }
                }
                buf.push(u8::from(*distinct));
                buf.push(u8::from(*index));
            }
            if let Some(Aggregate::Sum) = aggregate {
                put_str(&mut buf, "sum");
            }
        }
        Shape::View {
            id,
            schema,
            projection,
            traits,
            slot,
            densities,
            label,
            doc,
            source,
        } => {
            put_str(&mut buf, "view");
            put_name(&mut buf, id);
            put_opt_str(
                &mut buf,
                schema.as_ref().map(ToString::to_string).as_deref(),
            );
            put_opt_str(&mut buf, projection.as_deref());
            put_u32(&mut buf, traits.len() as u32);
            for trait_id in traits {
                put_trait(&mut buf, trait_id);
            }
            put_str(&mut buf, slot);
            put_u32(&mut buf, densities.len() as u32);
            for density in densities {
                put_str(&mut buf, density);
            }
            put_opt_str(&mut buf, label.as_deref());
            put_opt_str(&mut buf, doc.as_deref());
            put_str(&mut buf, source);
        }
    }
    put_u32(&mut buf, functions.len() as u32);
    for (name, source) in functions {
        put_str(&mut buf, name);
        put_str(&mut buf, source);
    }
    buf
}

/// 所有者、是否严格模式、形状、函数源码。
type Parsed = (String, bool, Shape, BTreeMap<String, String>);

fn parse(bytes: &[u8]) -> Result<Parsed, PluginError> {
    let mut cur = bytes;
    let magic = take_str(&mut cur)?;
    if magic != MAGIC {
        return Err(PluginError::manifest("definition block has a bad header"));
    }
    let owner = take_str(&mut cur)?;
    let mut kind = take_str(&mut cur)?;
    let strict = kind == STRICT;
    if strict {
        kind = take_str(&mut cur)?;
    }
    let shape = match kind.as_str() {
        "trait" => {
            let id = take_trait(&mut cur)?;
            let doc = take_str(&mut cur)?;
            let read = take_map(&mut cur)?;
            let count = take_u32(&mut cur)?;
            let mut write = BTreeMap::new();
            for _ in 0..count {
                let name = take_str(&mut cur)?;
                let args = take_map(&mut cur)?;
                let doc = take_str(&mut cur)?;
                write.insert(name, MethodShape { args, doc });
            }
            Shape::Trait {
                id,
                doc,
                read,
                write,
            }
        }
        "component" => {
            let id = take_name(&mut cur)?;
            let doc = take_str(&mut cur)?;
            let fields = take_map(&mut cur)?;
            let merge = take_opt_str(&mut cur)?;
            let count = take_u32(&mut cur)?;
            let mut traits = Vec::new();
            for _ in 0..count {
                traits.push(take_str(&mut cur)?);
            }
            Shape::Component {
                id,
                doc,
                fields,
                merge,
                traits,
            }
        }
        kind @ ("schema" | "schema-entry" | "schema-entry-provides") => {
            let id = take_name(&mut cur)?;
            let doc = take_str(&mut cur)?;
            let count = take_u32(&mut cur)?;
            let mut compose = BTreeMap::new();
            for _ in 0..count {
                let alias = take_str(&mut cur)?;
                let name = take_str(&mut cur)?;
                let optional = take_u8(&mut cur)? == 1;
                compose.insert(alias, (name, optional));
            }
            let fields = take_map(&mut cur)?;
            let merge = take_map(&mut cur)?;
            let delegates = take_map(&mut cur)?;
            let args = if take_u8(&mut cur)? == 1 {
                Some(take_map(&mut cur)?)
            } else {
                None
            };
            let on_delete_conflict = take_opt_str(&mut cur)?;
            let entry = if kind != "schema" {
                let label = take_str(&mut cur)?;
                let subject = take_str(&mut cur)?;
                let prefill = take_opt_str(&mut cur)?;
                let requires = match take_opt_str(&mut cur)? {
                    None => None,
                    Some(text) => Some(parse_trait(&text).map_err(|_| {
                        PluginError::manifest("definition schema entry requires is bad")
                    })?),
                };
                let provides = if kind == "schema-entry-provides" {
                    match take_opt_str(&mut cur)? {
                        None => None,
                        Some(text) => Some(parse_trait(&text).map_err(|_| {
                            PluginError::manifest("definition schema entry provides is bad")
                        })?),
                    }
                } else {
                    None
                };
                Some(ConstructEntry {
                    label,
                    subject,
                    prefill,
                    requires,
                    provides,
                })
            } else {
                None
            };
            Shape::Schema {
                id,
                doc,
                compose,
                fields,
                merge,
                delegates,
                args,
                on_delete_conflict,
                entry,
            }
        }
        "impl" => Shape::Impl {
            trait_id: take_trait(&mut cur)?,
            schema: take_name(&mut cur)?,
            doc: take_str(&mut cur)?,
        },
        "projection" => {
            let name = take_str(&mut cur)?;
            let after_name = cur;
            let modern = (|| -> Result<_, PluginError> {
                let mut next = after_name;
                let traits = take_projection_traits(&mut next)?;
                let functions = take_functions(&mut next)?;
                Ok((traits, functions))
            })();
            match modern {
                Ok((traits, functions)) => {
                    // 两种布局都读得通时拒绝：损坏的记录不能悄悄落进另一种合法格式。
                    let mut older = after_name;
                    if legacy_projection(&mut older).is_ok() {
                        return Err(PluginError::manifest(
                            "definition projection block is ambiguous between the current and the \
                             legacy layout",
                        ));
                    }
                    return Ok((
                        owner,
                        strict,
                        Shape::Projection {
                            name,
                            traits,
                            upstream: None,
                            join: None,
                            distinct: false,
                            index: true,
                            aggregate: None,
                        },
                        functions,
                    ));
                }
                Err(modern_error) => {
                    // 历史块（e00e1b0 之前）没有 traits 数组长度前缀。单独隔离在这里，
                    // 只在当前布局严格解析失败后尝试，并用真实旧字节样本回归。
                    let mut older = after_name;
                    let (traits, functions) = legacy_projection(&mut older).map_err(|_| {
                        PluginError::manifest(format!(
                            "definition projection block is not a valid layout (current: {modern_error})"
                        ))
                    })?;
                    return Ok((
                        owner,
                        strict,
                        Shape::Projection {
                            name,
                            traits,
                            upstream: None,
                            join: None,
                            distinct: false,
                            index: true,
                            aggregate: None,
                        },
                        functions,
                    ));
                }
            }
        }
        kind @ ("projection-v2" | "projection-v3") => {
            let name = take_str(&mut cur)?;
            let traits = take_projection_traits(&mut cur)?;
            let upstream = take_opt_str(&mut cur)?;
            let join = if take_bool(&mut cur)? {
                let right = take_str(&mut cur)?;
                let on = take_u32(&mut cur)? as usize;
                if on == 0 {
                    return Err(PluginError::manifest(
                        "definition projection join index must be positive",
                    ));
                }
                Some((right, on))
            } else {
                None
            };
            let distinct = take_bool(&mut cur)?;
            let index = take_bool(&mut cur)?;
            let aggregate = if kind == "projection-v3" {
                match take_str(&mut cur)?.as_str() {
                    "sum" => Some(Aggregate::Sum),
                    other => {
                        return Err(PluginError::manifest(format!(
                            "definition projection has unknown aggregate `{other}`"
                        )));
                    }
                }
            } else {
                None
            };
            if traits.is_empty() != upstream.is_some() || (join.is_some() && upstream.is_none()) {
                return Err(PluginError::manifest(
                    "definition projection has inconsistent sources",
                ));
            }
            if distinct && aggregate.is_some() {
                return Err(PluginError::manifest(
                    "definition projection combines distinct with aggregate",
                ));
            }
            Shape::Projection {
                name,
                traits,
                upstream,
                join,
                distinct,
                index,
                aggregate,
            }
        }
        "view" => {
            let id = take_name(&mut cur)?;
            let schema = match take_opt_str(&mut cur)? {
                Some(text) => Some(VersionedName::parse(&text).map_err(|_| {
                    PluginError::manifest("definition view has a bad schema match")
                })?),
                None => None,
            };
            let projection = take_opt_str(&mut cur)?;
            let count = take_u32(&mut cur)?;
            let mut traits = Vec::new();
            for _ in 0..count {
                traits.push(take_trait(&mut cur)?);
            }
            let slot = take_str(&mut cur)?;
            let count = take_u32(&mut cur)?;
            let mut densities = Vec::new();
            for _ in 0..count {
                densities.push(take_str(&mut cur)?);
            }
            let label = take_opt_str(&mut cur)?;
            let doc = take_opt_str(&mut cur)?;
            let source = take_str(&mut cur)?;
            Shape::View {
                id,
                schema,
                projection,
                traits,
                slot,
                densities,
                label,
                doc,
                source,
            }
        }
        other => {
            return Err(PluginError::manifest(format!(
                "definition block has unknown kind `{other}`"
            )));
        }
    };
    let functions = take_functions(&mut cur)?;
    Ok((owner, strict, shape, functions))
}

/// 当前布局的投影 Trait 列表：长度前缀 + 若干 Trait 引用。
fn take_projection_traits(cur: &mut &[u8]) -> Result<Vec<TraitId>, PluginError> {
    let count = take_u32(cur)?;
    let mut traits = Vec::new();
    for _ in 0..count {
        traits.push(take_trait(cur)?);
    }
    Ok(traits)
}

/// 历史布局（`e00e1b0` 之前）的单 Trait 投影：名字后直接是 Trait 引用。
///
/// 这段历史格式只在这里解码，不参与当前布局的编码，也不新增版本标记。
fn legacy_projection(
    cur: &mut &[u8],
) -> Result<(Vec<TraitId>, BTreeMap<String, String>), PluginError> {
    let trait_id = take_trait(cur)?;
    let functions = take_functions(cur)?;
    Ok((vec![trait_id], functions))
}

fn take_functions(cur: &mut &[u8]) -> Result<BTreeMap<String, String>, PluginError> {
    let count = take_u32(cur)?;
    let mut functions = BTreeMap::new();
    for _ in 0..count {
        let name = take_str(cur)?;
        let source = take_str(cur)?;
        functions.insert(name, source);
    }
    if !cur.is_empty() {
        return Err(PluginError::manifest("definition block has trailing bytes"));
    }
    Ok(functions)
}

fn put_str(buf: &mut Vec<u8>, text: &str) {
    put_u32(buf, text.len() as u32);
    buf.extend_from_slice(text.as_bytes());
}

fn put_opt_str(buf: &mut Vec<u8>, text: Option<&str>) {
    match text {
        None => buf.push(0),
        Some(text) => {
            buf.push(1);
            put_str(buf, text);
        }
    }
}

fn put_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_map(buf: &mut Vec<u8>, map: &BTreeMap<String, String>) {
    put_u32(buf, map.len() as u32);
    for (key, value) in map {
        put_str(buf, key);
        put_str(buf, value);
    }
}

fn put_trait(buf: &mut Vec<u8>, id: &TraitId) {
    put_str(buf, id.name());
    buf.extend_from_slice(&id.major().to_le_bytes());
}

fn put_name(buf: &mut Vec<u8>, name: &VersionedName) {
    put_str(buf, name.name.as_str());
    buf.extend_from_slice(&name.major.to_le_bytes());
}

fn take_str(cur: &mut &[u8]) -> Result<String, PluginError> {
    let len = take_u32(cur)? as usize;
    if cur.len() < len {
        return Err(PluginError::manifest("definition block is truncated"));
    }
    let text = std::str::from_utf8(&cur[..len])
        .map_err(|_| PluginError::manifest("definition block is not UTF-8"))?
        .to_owned();
    *cur = &cur[len..];
    Ok(text)
}

fn take_opt_str(cur: &mut &[u8]) -> Result<Option<String>, PluginError> {
    if take_bool(cur)? {
        Ok(Some(take_str(cur)?))
    } else {
        Ok(None)
    }
}

fn take_u32(cur: &mut &[u8]) -> Result<u32, PluginError> {
    if cur.len() < 4 {
        return Err(PluginError::manifest("definition block is truncated"));
    }
    let value = u32::from_le_bytes(cur[..4].try_into().expect("4 bytes"));
    *cur = &cur[4..];
    Ok(value)
}

fn take_u8(cur: &mut &[u8]) -> Result<u8, PluginError> {
    let Some((first, rest)) = cur.split_first() else {
        return Err(PluginError::manifest("definition block is truncated"));
    };
    *cur = rest;
    Ok(*first)
}

fn take_bool(cur: &mut &[u8]) -> Result<bool, PluginError> {
    match take_u8(cur)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(PluginError::manifest(
            "definition block has a bad boolean byte",
        )),
    }
}

fn take_map(cur: &mut &[u8]) -> Result<BTreeMap<String, String>, PluginError> {
    let count = take_u32(cur)?;
    let mut map = BTreeMap::new();
    for _ in 0..count {
        let key = take_str(cur)?;
        let value = take_str(cur)?;
        map.insert(key, value);
    }
    Ok(map)
}

fn take_trait(cur: &mut &[u8]) -> Result<TraitId, PluginError> {
    let name = take_str(cur)?;
    if cur.len() < 2 {
        return Err(PluginError::manifest("definition block is truncated"));
    }
    let major = u16::from_le_bytes(cur[..2].try_into().expect("2 bytes"));
    *cur = &cur[2..];
    TraitId::parse(&name, major).map_err(|_| PluginError::manifest("definition trait id is bad"))
}

fn take_name(cur: &mut &[u8]) -> Result<VersionedName, PluginError> {
    let name = take_str(cur)?;
    if cur.len() < 2 {
        return Err(PluginError::manifest("definition block is truncated"));
    }
    let major = u16::from_le_bytes(cur[..2].try_into().expect("2 bytes"));
    *cur = &cur[2..];
    let name =
        SchemaId::parse(&name).map_err(|_| PluginError::manifest("definition schema id is bad"))?;
    Ok(VersionedName { name, major })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(fields: &[(&str, &str)], functions: &[(&str, &str)]) -> DefinitionRecord {
        let shape = Shape::Schema {
            id: VersionedName::parse("test.memo/note@1").unwrap(),
            doc: String::new(),
            compose: BTreeMap::new(),
            fields: fields
                .iter()
                .map(|(name, spec)| ((*name).to_owned(), (*spec).to_owned()))
                .collect(),
            merge: BTreeMap::new(),
            delegates: BTreeMap::new(),
            args: None,
            on_delete_conflict: None,
            entry: None,
        };
        finish(
            "test.memo",
            shape,
            functions
                .iter()
                .map(|(name, source)| ((*name).to_owned(), (*source).to_owned()))
                .collect(),
        )
    }

    #[test]
    fn revision_is_the_canonical_bytes_and_the_block_is_stable() {
        let record = note(&[("note", "text")], &[]);
        let again = DefinitionRecord::decode(record.canonical()).unwrap();
        assert_eq!(again.revision(), record.revision());
        assert_eq!(
            definition_block(&record).hash().unwrap(),
            definition_block(&again).hash().unwrap()
        );
    }

    #[test]
    fn a_function_body_changes_the_revision_without_breaking_the_major() {
        let old = note(&[], &[("construct", "function() return {} end")]);
        let new = note(&[], &[("construct", "function() return { n = 1 } end")]);
        assert_ne!(old.revision(), new.revision());
        assert!(old.ensure_compatible(&new).is_ok());
    }

    #[test]
    fn removing_a_field_at_the_same_major_is_rejected() {
        let old = note(&[("note", "text")], &[]);
        let new = note(&[("title", "text")], &[]);
        let error = old.ensure_compatible(&new).unwrap_err();
        assert!(error.contains("removed field `note`"), "{error}");
        assert!(error.contains("added required field `title`"), "{error}");
    }

    #[test]
    fn an_optional_field_is_a_compatible_revision() {
        let old = note(&[("note", "text")], &[]);
        let new = note(&[("note", "text"), ("extra", "text?")], &[]);
        assert_ne!(old.revision(), new.revision());
        assert!(old.ensure_compatible(&new).is_ok());
    }
}

#[cfg(test)]
mod synthesize_tests {
    use super::synthesize;
    use crate::plugin::Plugin;

    fn roundtrip(source: &str) -> String {
        let plugin = Plugin::load(source.as_bytes()).unwrap();
        let out = synthesize(plugin.id(), 1, plugin.records());
        // 合成产物必须能重新加载，且语义不变（修订一致）。
        let reloaded = Plugin::load(out.as_bytes()).unwrap();
        assert_eq!(reloaded.records().len(), plugin.records().len());
        out
    }

    const SINGLE_LINE: &str = r#"
plugin "test.single" { api = 1 }
schema "test.single/item" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
"#;

    const MULTI_LINE: &str = r#"
plugin "test.multi" { api = 1 }
schema "test.multi/item" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args)
    return { name = args.name }
  end,
  upgrade = function(old) return old end,
}
"#;

    const WITH_PROJECTION: &str = r#"
plugin "test.proj" { api = 1 }
trait "test.proj/Named@1" {
  read = { name = "text" },
}
schema "test.proj/item" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
impl "test.proj/Named@1" {
  schema = "test.proj/item@1",
  extract = function(t) return { name = t.name } end,
}
projection "test.proj/by_name" {
  from = "test.proj/Named@1",
  filter = function(t) return t.name ~= "" end,
  map = function(t)
    return { t.name }, { name = t.name }
  end,
  index = true,
}
"#;

    #[test]
    fn single_line_functions_roundtrip() {
        let out = roundtrip(SINGLE_LINE);
        assert!(out.contains("construct = function(args) return"), "{out}");
        assert!(!out.contains("construct =   construct"), "{out}");
    }

    #[test]
    fn multi_line_functions_roundtrip() {
        let out = roundtrip(MULTI_LINE);
        assert!(
            out.contains("upgrade = function(old) return old end,"),
            "{out}"
        );
    }

    #[test]
    fn filter_and_map_roundtrip() {
        let out = roundtrip(WITH_PROJECTION);
        assert!(out.contains("filter = function(t)"), "{out}");
        assert!(out.contains("map = function(t)"), "{out}");
        assert!(!out.contains("filter = filter ="), "{out}");
    }
}

#[cfg(test)]
mod legacy_tests {
    use super::*;
    use crate::plugin::Plugin;

    /// 从旧版数据库里取出的真实定义块 payload（`synap.workspace/pages`，
    /// e00e1b0 之前的单 Trait 布局，260 字节）。按真实样本回归，不用当前
    /// 编码器自证。
    const LEGACY_PAGES: &str = "\
0c00000073796e61702d6465662d7631\
0f00000073796e61702e776f726b7370616365\
0a00000070726f6a656374696f6e\
1500000073796e61702e776f726b73706163652f7061676573\
1400000073796e61702e776f726b73706163652f506167650100\
01000000030000006d6170\
9100000066756e6374696f6e2874292072657475726e207b20742e506167652e706f736974696f6e2c20742e6964207d2c207b206964203d20742e69642c207469746c65203d20742e5469746c65642e7469746c652c2070726f6a656374696f6e203d20742e506167652e70726f6a656374696f6e2c20766965775f6964203d20742e506167652e766965775f6964207d20656e64";

    fn hex_bytes(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        assert_eq!(digits.len() % 2, 0, "hex sample must have full bytes");
        digits
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("ascii"), 16).expect("hex")
            })
            .collect()
    }

    const MODERN: &str = r#"
plugin "synap.workspace" { api = 1 }
trait "synap.workspace/Page@1" { read = { position = "i64" } }
projection "synap.workspace/pages" {
  from = "synap.workspace/Page@1",
  map = function(t) return { t.Page.position, t.id }, { id = t.id } end,
  index = true,
}
"#;

    fn modern_pages() -> DefinitionRecord {
        let plugin = Plugin::load(MODERN.as_bytes()).expect("modern plugin");
        plugin
            .records()
            .iter()
            .find(|record| record.key() == &DefKey::Projection("synap.workspace/pages".to_owned()))
            .cloned()
            .expect("modern projection record")
    }

    #[test]
    fn decodes_a_captured_legacy_projection_block() {
        let bytes = hex_bytes(LEGACY_PAGES);
        assert_eq!(bytes.len(), 260);
        let decoded = DefinitionRecord::decode(&bytes).expect("legacy block decodes");
        assert_eq!(decoded.owner(), "synap.workspace");
        assert_eq!(
            decoded.key(),
            &DefKey::Projection("synap.workspace/pages".to_owned())
        );
        assert_eq!(decoded.canonical(), bytes.as_slice());
        match &decoded.shape {
            Shape::Projection { name, traits, .. } => {
                assert_eq!(name, "synap.workspace/pages");
                assert_eq!(traits.len(), 1);
                assert_eq!(traits[0].to_string(), "synap.workspace/Page@1");
            }
            other => panic!("unexpected shape: {other:?}"),
        }
        let function = decoded.functions.get("map").expect("map body");
        assert!(function.starts_with("function(t)"), "{function}");
        assert!(function.ends_with("end"), "{function}");

        // 新旧两种布局读回同一条定义（身份与 Trait 集合一致）。
        let modern = modern_pages();
        assert_eq!(modern.key(), decoded.key());
        assert_eq!(modern.references(), decoded.references());
    }

    #[test]
    fn a_truncated_definition_block_is_never_read_as_another_layout() {
        let legacy = hex_bytes(LEGACY_PAGES);
        for length in 0..legacy.len() {
            assert!(
                DefinitionRecord::decode(&legacy[..length]).is_err(),
                "legacy prefix of {length} bytes must not decode"
            );
        }

        let modern = modern_pages();
        let canonical = modern.canonical().to_vec();
        for length in 0..canonical.len() {
            let decoded = DefinitionRecord::decode(&canonical[..length]);
            assert!(
                decoded.is_err(),
                "modern prefix of {length} bytes must not decode: {:?}",
                decoded.map(|record| record.key().clone())
            );
        }
    }

    #[test]
    fn a_corrupt_header_is_rejected_instead_of_guessed() {
        let mut bytes = hex_bytes(LEGACY_PAGES);
        bytes[0] ^= 0x01;
        let error = DefinitionRecord::decode(&bytes).expect_err("bad magic must fail");
        assert!(error.to_string().contains("bad header"), "{error}");

        let mut bytes = hex_bytes(LEGACY_PAGES);
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        // 改的是函数体末字节：布局和长度都对，仍能读回，但修订不同——
        // 解码必须如实给出这条记录，而不是另一条合法定义。
        let decoded = DefinitionRecord::decode(&bytes).expect("length is intact");
        assert_eq!(
            decoded.key(),
            &DefKey::Projection("synap.workspace/pages".to_owned())
        );
        assert_ne!(
            decoded.revision(),
            DefinitionRecord::decode(&hex_bytes(LEGACY_PAGES))
                .unwrap()
                .revision()
        );
    }
}

#[cfg(test)]
mod composition_tests {
    use super::*;
    use crate::plugin::Plugin;

    const COMPOSED: &str = r#"
plugin "test.compose" { api = 1 }
projection "test.compose/up" {
  from = "std/Checkable@1",
  map = function(t) return { t.id }, { id = t.id } end,
  index = false,
}
projection "test.compose/right" { from = "std/Checkable@1", filter = function(t) if t.Checkable.done then return false end return true end, map = function(t) local s = [=[end, }]=]; return { t.id }, { id = t.id, label = s } end, index = false }
projection "test.compose/joined" {
  from = { projection = "test.compose/up" },
  join = { projection = "test.compose/right", on = 2 },
  distinct = true,
  map = function(t) return t.left.key, t.left.value end,
  index = true,
}
"#;

    fn projection<'a>(plugin: &'a Plugin, name: &str) -> &'a DefinitionRecord {
        plugin
            .records()
            .iter()
            .find(|record| record.key() == &DefKey::Projection(name.to_owned()))
            .expect("projection record")
    }

    #[test]
    fn composed_projection_metadata_and_references_roundtrip() {
        let plugin = Plugin::load(COMPOSED.as_bytes()).expect("composed plugin loads");
        let joined = projection(&plugin, "test.compose/joined");
        match &joined.shape {
            Shape::Projection {
                name,
                traits,
                upstream,
                join,
                distinct,
                index,
                aggregate,
            } => {
                assert_eq!(name, "test.compose/joined");
                assert!(traits.is_empty());
                assert_eq!(upstream.as_deref(), Some("test.compose/up"));
                assert_eq!(
                    join.as_ref().map(|(right, on)| (right.as_str(), *on)),
                    Some(("test.compose/right", 2))
                );
                assert!(*distinct);
                assert!(*index);
                assert!(aggregate.is_none());
            }
            other => panic!("unexpected shape: {other:?}"),
        }
        let refs = joined.references();
        assert!(refs.contains(&DefKey::Projection("test.compose/up".to_owned())));
        assert!(refs.contains(&DefKey::Projection("test.compose/right".to_owned())));
        assert_eq!(refs.len(), 2);

        let up = projection(&plugin, "test.compose/up");
        match &up.shape {
            Shape::Projection {
                traits,
                upstream,
                join,
                distinct,
                index,
                ..
            } => {
                assert_eq!(traits.len(), 1);
                assert!(upstream.is_none());
                assert!(join.is_none());
                assert!(!*distinct);
                assert!(!*index);
            }
            other => panic!("unexpected shape: {other:?}"),
        }
        assert_eq!(
            up.references(),
            vec![DefKey::Trait(
                crate::types::parse_trait("std/Checkable@1").unwrap()
            )]
        );
    }

    #[test]
    fn maps_on_one_line_keep_their_own_callbacks() {
        let source = br#"plugin "test.pair" { api = 1 }
projection "test.pair/a" { from = "std/Titled@1", map = function(t) return {t.id}, 1 end, index = true } projection "test.pair/b" { from = "std/Titled@1", map = function(t) return {t.id}, 2 end, index = true }
"#;
        let plugin = Plugin::load(source).expect("each map belongs to its own declaration");
        for (name, value) in [("test.pair/a", 1), ("test.pair/b", 2)] {
            assert_eq!(
                projection(&plugin, name).functions["map"],
                format!("  map = function(t) return {{t.id}}, {value} end,")
            );
        }
    }

    #[test]
    fn composed_projection_synthesizes_and_reloads_with_same_revision() {
        let plugin = Plugin::load(COMPOSED.as_bytes()).expect("composed plugin loads");
        let out = synthesize(plugin.id(), 1, plugin.records());
        let reloaded = Plugin::load(out.as_bytes()).expect("synthesized plugin reloads");
        for record in plugin.records() {
            let again = reloaded
                .records()
                .iter()
                .find(|candidate| candidate.key() == record.key())
                .expect("record survives synthesis");
            assert_eq!(again.revision(), record.revision(), "{:?}", record.key());
            assert_eq!(again.canonical(), record.canonical(), "{:?}", record.key());
        }
    }

    #[test]
    fn composed_projection_block_rejects_every_truncation() {
        let plugin = Plugin::load(COMPOSED.as_bytes()).expect("composed plugin loads");
        let record = projection(&plugin, "test.compose/joined");
        let canonical = record.canonical().to_vec();
        for length in 0..canonical.len() {
            assert!(
                DefinitionRecord::decode(&canonical[..length]).is_err(),
                "composed prefix of {length} bytes must not decode"
            );
        }
        let decoded = DefinitionRecord::decode(&canonical).expect("full record decodes");
        assert_eq!(decoded.revision(), record.revision());
        match &decoded.shape {
            Shape::Projection {
                traits,
                upstream,
                join,
                distinct,
                index,
                ..
            } => {
                assert!(traits.is_empty());
                assert_eq!(upstream.as_deref(), Some("test.compose/up"));
                assert_eq!(
                    join.as_ref().map(|(right, on)| (right.as_str(), *on)),
                    Some(("test.compose/right", 2))
                );
                assert!(*distinct);
                assert!(*index);
            }
            other => panic!("unexpected shape: {other:?}"),
        }
    }

    #[test]
    fn original_entity_projection_keeps_old_layout_and_revision() {
        let mut bytes = Vec::new();
        put_str(&mut bytes, MAGIC);
        put_str(&mut bytes, "test.compose");
        put_str(&mut bytes, "projection");
        put_str(&mut bytes, "test.compose/plain");
        put_u32(&mut bytes, 1);
        put_trait(
            &mut bytes,
            &crate::types::parse_trait("std/Checkable@1").unwrap(),
        );
        put_u32(&mut bytes, 1);
        put_str(&mut bytes, "map");
        put_str(&mut bytes, "function(t) return t.key, t.value end");
        let decoded = DefinitionRecord::decode(&bytes).expect("old layout decodes");
        match &decoded.shape {
            Shape::Projection {
                traits,
                upstream,
                join,
                distinct,
                index,
                aggregate,
                ..
            } => {
                assert_eq!(traits.len(), 1);
                assert!(upstream.is_none());
                assert!(join.is_none());
                assert!(!*distinct);
                assert!(*index);
                assert!(aggregate.is_none());
            }
            other => panic!("unexpected shape: {other:?}"),
        }
        let encoded = encode(decoded.owner(), false, &decoded.shape, &decoded.functions);
        assert_eq!(encoded, bytes, "original layout must not be re-tagged");
        assert_eq!(decoded.revision(), *blake3::hash(&bytes).as_bytes());
    }

    #[test]
    fn projection_v2_round_trips_without_an_aggregate_byte() {
        let mut bytes = Vec::new();
        put_str(&mut bytes, MAGIC);
        put_str(&mut bytes, "test.compose");
        put_str(&mut bytes, "projection-v2");
        put_str(&mut bytes, "test.compose/flow");
        put_u32(&mut bytes, 0);
        put_opt_str(&mut bytes, Some("test.compose/up"));
        bytes.push(0);
        bytes.push(0);
        bytes.push(0);
        put_u32(&mut bytes, 1);
        put_str(&mut bytes, "map");
        put_str(&mut bytes, "function(t) return t.key, t.value end");
        let decoded = DefinitionRecord::decode(&bytes).expect("v2 layout decodes");
        match &decoded.shape {
            Shape::Projection {
                upstream,
                join,
                distinct,
                index,
                aggregate,
                ..
            } => {
                assert_eq!(upstream.as_deref(), Some("test.compose/up"));
                assert!(join.is_none());
                assert!(!*distinct);
                assert!(!*index);
                assert!(aggregate.is_none());
            }
            other => panic!("unexpected shape: {other:?}"),
        }
        let encoded = encode(decoded.owner(), false, &decoded.shape, &decoded.functions);
        assert_eq!(encoded, bytes, "v2 layout must not grow an aggregate byte");
        assert_eq!(decoded.revision(), *blake3::hash(&bytes).as_bytes());
    }

    #[test]
    fn sum_projection_synthesizes_and_keeps_older_layouts() {
        let source = br#"
plugin "test.sumrev" { api = 1 }
projection "test.sumrev/plain" {
  from = "std/Checkable@1",
  map = function(t) return { t.id }, { id = t.id } end,
  index = true,
}
projection "test.sumrev/flow" {
  from = { projection = "test.sumrev/plain" },
  map = function(t) return t.key, 1 end,
  index = false,
}
projection "test.sumrev/total" {
  from = { projection = "test.sumrev/flow" },
  aggregate = "sum",
  map = function(t) return t.key, t.value end,
  index = true,
}
"#;
        let plugin = Plugin::load(source).expect("sum plugin loads");
        let has = |name: &str, needle: &str| {
            projection(&plugin, name)
                .canonical()
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
        };
        assert!(!has("test.sumrev/plain", "projection-v2"));
        assert!(!has("test.sumrev/plain", "projection-v3"));
        assert!(has("test.sumrev/flow", "projection-v2"));
        assert!(!has("test.sumrev/flow", "projection-v3"));
        assert!(has("test.sumrev/total", "projection-v3"));
        assert!(!has("test.sumrev/total", "projection-v2"));
        let total = projection(&plugin, "test.sumrev/total");
        let decoded = DefinitionRecord::decode(total.canonical()).expect("total decodes");
        assert_eq!(decoded.revision(), total.revision());
        assert_eq!(decoded.canonical(), total.canonical());
        match &decoded.shape {
            Shape::Projection {
                aggregate,
                distinct,
                index,
                upstream,
                ..
            } => {
                assert_eq!(*aggregate, Some(crate::manifest::Aggregate::Sum));
                assert!(!*distinct);
                assert!(*index);
                assert_eq!(upstream.as_deref(), Some("test.sumrev/flow"));
            }
            other => panic!("unexpected shape: {other:?}"),
        }

        let out = synthesize(plugin.id(), 1, plugin.records());
        let reloaded = Plugin::load(out.as_bytes()).expect("synthesized sum plugin reloads");
        for record in plugin.records() {
            let again = reloaded
                .records()
                .iter()
                .find(|candidate| candidate.key() == record.key())
                .expect("record survives synthesis");
            assert_eq!(again.revision(), record.revision(), "{:?}", record.key());
            assert_eq!(again.canonical(), record.canonical(), "{:?}", record.key());
        }
    }
}
