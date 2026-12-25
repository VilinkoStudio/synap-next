//! 安装期静态校验：`view` 的组件白名单与选择器/动作契约。
//!
//! 校验分两层：
//!
//! 1. 纯形状校验（[`check_render`]）：`$node` 种类、属性名与枚举 Token 必须属于
//!    v1 受控词表；Lua 构造器已经拦过一遍，这里保证从记录重建的定义同样合规。
//! 2. 契约校验（[`validate_views`]）：`ui.get` 的字段路径必须落在 `match` 声明的
//!    Trait `read` 形状、投影 `row.*`、`each` 变量或 `id` 上；`ui.call` / `ui.construct`
//!    必须命中已加载 Trait 的写方法与 Schema 的构造参数。
//!
//! 所有错误都以 `view '<id>': <路径>: <原因>` 开头，便于人读与 AI 自我修正。

use std::collections::{BTreeMap, BTreeSet};

use synap_core::{CanonicalValue, TraitId};

use crate::error::PluginError;
use crate::manifest::{ViewDef, ViewMatch};
use crate::types::VersionedName;

/// 一个写方法的参数形状。
#[derive(Debug, Clone)]
pub(crate) struct MethodShape {
    /// 全部参数名。
    pub args: BTreeSet<String>,
    /// 必填参数名（类型不是 `T?`）。
    pub required: BTreeSet<String>,
}

/// 一个 Trait 的读写形状。
#[derive(Debug, Clone)]
pub(crate) struct TraitShape {
    /// `read` 字段。
    pub read: BTreeSet<String>,
    /// `write` 方法。
    pub write: BTreeMap<String, MethodShape>,
}

/// 一个 Schema 在校验里需要的形状。
#[derive(Debug, Clone)]
pub(crate) struct SchemaShape {
    /// 构造参数；`None` 表示没有显式构造函数。
    pub construct_args: Option<BTreeSet<String>>,
    /// 只有只读扩展 Impl 的 Trait。
    pub readonly_traits: BTreeSet<TraitId>,
}

/// 校验视图时用到的定义快照。
#[derive(Debug, Clone, Default)]
pub(crate) struct ViewEnv {
    /// Trait 形状。
    pub traits: BTreeMap<TraitId, TraitShape>,
    /// Schema 形状。
    pub schemas: BTreeMap<VersionedName, SchemaShape>,
    /// 已加载的投影名。
    pub projections: BTreeSet<String>,
}

/// 校验一批视图。调用方负责提供当前根（含本批安装）的全部定义。
pub(crate) fn validate_views<'a>(
    views: impl IntoIterator<Item = &'a ViewDef>,
    env: &ViewEnv,
) -> Result<(), PluginError> {
    for view in views {
        validate_view(view, env)?;
    }
    Ok(())
}

fn validate_view(view: &ViewDef, env: &ViewEnv) -> Result<(), PluginError> {
    let id = view.id.to_string();
    check_render(&id, &view.render)?;
    check_match(&id, &view.match_spec, env)?;
    let scope = BTreeSet::new();
    walk_node(&id, &view.render, "render", &scope, &view.match_spec, env)
}

fn check_match(id: &str, spec: &ViewMatch, env: &ViewEnv) -> Result<(), PluginError> {
    for trait_id in &spec.traits {
        if !env.traits.contains_key(trait_id) {
            return Err(view_error(
                id,
                "match.traits",
                format!("no loaded trait `{trait_id}`"),
            ));
        }
    }
    if let Some(schema) = &spec.schema {
        if !env.schemas.contains_key(schema) {
            return Err(view_error(
                id,
                "match.schema",
                format!("no loaded schema `{schema}`"),
            ));
        }
    }
    if let Some(projection) = &spec.projection {
        if !known_projection(projection, env) {
            return Err(view_error(
                id,
                "match.projection",
                format!("no loaded projection `{projection}`"),
            ));
        }
    }
    Ok(())
}

/// 系统投影不随插件装载登记，但任何视图/容器都可以直接引用。
pub(crate) fn system_projection(projection: &str) -> bool {
    matches!(projection, crate::SYS_TIMELINE | crate::SYS_BACKLINKS)
}

fn known_projection(projection: &str, env: &ViewEnv) -> bool {
    system_projection(projection) || env.projections.contains(projection)
}

/// `ui.container` 的 `projection` 直接变成查询目标：安装期就确认它存在，
/// 而不是等宿主订阅时才收到 `unknown_projection`。
fn check_container_projection(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    env: &ViewEnv,
) -> Result<(), PluginError> {
    let Some(CanonicalValue::String(projection)) = map.get("projection") else {
        return Ok(());
    };
    if projection.is_empty() || !known_projection(projection, env) {
        return Err(view_error(
            id,
            path,
            format!("`ui.container` refers to no loaded projection `{projection}`"),
        ));
    }
    Ok(())
}

/// 递归校验一棵 `ui.*` 树，`scope` 累积外层 `ui.each` 绑定的变量。
fn walk_node(
    id: &str,
    value: &CanonicalValue,
    path: &str,
    scope: &BTreeSet<String>,
    spec: &ViewMatch,
    env: &ViewEnv,
) -> Result<(), PluginError> {
    match value {
        CanonicalValue::Map(map) => {
            let kind = match map.get("$node") {
                Some(CanonicalValue::String(kind)) => kind.as_str(),
                // 非节点映射（例如动作实参）也要继续向下找节点。
                _ => {
                    for (key, item) in map {
                        walk_node(id, item, &format!("{path}.{key}"), scope, spec, env)?;
                    }
                    return Ok(());
                }
            };
            match kind {
                "get" => {
                    if let Some(CanonicalValue::String(target)) = map.get("path") {
                        check_path(id, path, target, scope, spec, env)?;
                    }
                }
                "each" => {
                    if let Some(list) = map.get("list") {
                        walk_node(id, list, &format!("{path}.list"), scope, spec, env)?;
                    }
                    let mut inner = scope.clone();
                    if let Some(CanonicalValue::String(var)) = map.get("var") {
                        inner.insert(var.clone());
                    }
                    if let Some(item) = map.get("item") {
                        walk_node(id, item, &format!("{path}.item"), &inner, spec, env)?;
                    }
                    // `list` 与 `item` 已按各自作用域走过，不再重复。
                    return Ok(());
                }
                "call" => check_call(id, path, map, spec, env)?,
                "construct" => check_construct(id, path, map, env)?,
                "container" => check_container_projection(id, path, map, env)?,
                _ => {}
            }
            for (key, item) in map {
                if key == "$node" || (kind == "get" && key == "path") {
                    continue;
                }
                walk_node(id, item, &format!("{path}.{key}"), scope, spec, env)?;
            }
            Ok(())
        }
        CanonicalValue::List(items) => {
            for (index, item) in items.iter().enumerate() {
                walk_node(id, item, &format!("{path}[{index}]"), scope, spec, env)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_path(
    id: &str,
    path: &str,
    target: &str,
    scope: &BTreeSet<String>,
    spec: &ViewMatch,
    env: &ViewEnv,
) -> Result<(), PluginError> {
    if target == "id" {
        return Ok(());
    }
    let (head, rest) = match target.split_once('.') {
        Some((head, rest)) => (head, Some(rest)),
        None => (target, None),
    };
    if head == "row" {
        return match spec.projection {
            Some(_) => Ok(()),
            None => Err(view_error(
                id,
                path,
                format!("`ui.get(\"{target}\")` reads `row.*`, which needs `match.projection`"),
            )),
        };
    }
    if scope.contains(head) {
        // `<var>` 或 `<var>.<field>`：投影/EACH 项的字段形状不可静态得知。
        return Ok(());
    }
    let candidates: Vec<&TraitId> = spec
        .traits
        .iter()
        .filter(|trait_id| short_name(trait_id) == head)
        .collect();
    let Some(trait_id) = (match candidates.len() {
        1 => Some(candidates[0]),
        0 => None,
        _ => {
            return Err(view_error(
                id,
                path,
                format!(
                    "`ui.get(\"{target}\")` is ambiguous: `{head}` matches several traits in `match.traits`"
                ),
            ));
        }
    }) else {
        return Err(view_error(
            id,
            path,
            format!(
                "`ui.get(\"{target}\")` does not match any trait in `match.traits` (use `<Trait>.<field>`, `id`, `row.*` or an `ui.each` variable)"
            ),
        ));
    };
    let Some(field) = rest else {
        return Err(view_error(
            id,
            path,
            format!("`ui.get(\"{target}\")` must name a field: use `{head}.<field>`"),
        ));
    };
    let shape = env.traits.get(trait_id).expect("match checked above");
    if !shape.read.contains(field) {
        return Err(view_error(
            id,
            path,
            format!("`ui.get(\"{target}\")` refers to unknown field `{field}` on `{trait_id}`"),
        ));
    }
    Ok(())
}

fn short_name(trait_id: &TraitId) -> &str {
    trait_id
        .name()
        .rsplit_once('/')
        .map_or(trait_id.name(), |(_, short)| short)
}

fn check_call(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    spec: &ViewMatch,
    env: &ViewEnv,
) -> Result<(), PluginError> {
    let Some(CanonicalValue::String(trait_text)) = map.get("trait") else {
        return Ok(());
    };
    let Some(CanonicalValue::String(method)) = map.get("method") else {
        return Ok(());
    };
    let trait_id =
        crate::types::parse_trait(trait_text).map_err(|error| view_error_from(id, path, error))?;
    let shape = env.traits.get(&trait_id).ok_or_else(|| {
        view_error(
            id,
            path,
            format!("`ui.call` targets unknown trait `{trait_id}`"),
        )
    })?;
    let Some(method_shape) = shape.write.get(method) else {
        return Err(view_error(
            id,
            path,
            format!("`{trait_id}` has no write method `{method}`"),
        ));
    };
    let Some(CanonicalValue::Map(args)) = map.get("args") else {
        return Ok(());
    };
    for arg in args.keys() {
        if !method_shape.args.contains(arg) {
            return Err(view_error(
                id,
                path,
                format!("write method `{method}` on `{trait_id}` does not take argument `{arg}`"),
            ));
        }
    }
    for required in &method_shape.required {
        if !args.contains_key(required) {
            return Err(view_error(
                id,
                path,
                format!("write method `{method}` on `{trait_id}` is missing required argument `{required}`"),
            ));
        }
    }
    if let Some(schema) = &spec.schema {
        if env
            .schemas
            .get(schema)
            .is_some_and(|shape| shape.readonly_traits.contains(&trait_id))
        {
            return Err(view_error(
                id,
                path,
                format!(
                    "`{schema}` only has a read-only extension impl for `{trait_id}`; `ui.call` needs a writable impl"
                ),
            ));
        }
    }
    Ok(())
}

fn check_construct(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    env: &ViewEnv,
) -> Result<(), PluginError> {
    let Some(CanonicalValue::String(schema_text)) = map.get("schema") else {
        return Ok(());
    };
    let schema =
        VersionedName::parse(schema_text).map_err(|error| view_error_from(id, path, error))?;
    let Some(shape) = env.schemas.get(&schema) else {
        return Err(view_error(
            id,
            path,
            format!("`ui.construct` targets unknown schema `{schema}`"),
        ));
    };
    let Some(CanonicalValue::Map(args)) = map.get("args") else {
        return Ok(());
    };
    for arg in args.keys() {
        let known = shape
            .construct_args
            .as_ref()
            .is_some_and(|known| known.contains(arg));
        if !known {
            return Err(view_error(
                id,
                path,
                format!("schema `{schema}` constructor does not take `{arg}`"),
            ));
        }
    }
    Ok(())
}

fn view_error(id: &str, path: &str, message: impl std::fmt::Display) -> PluginError {
    PluginError::manifest(format!("view '{id}': {path}: {message}"))
}

/// 解析错误本身已是 `manifest:` 前缀，嵌进视图上下文时只取正文。
fn view_error_from(id: &str, path: &str, error: PluginError) -> PluginError {
    match error {
        PluginError::Manifest(message) => view_error(id, path, message),
        other => other,
    }
}

const GAP_TOKENS: &[&str] = &["xs", "sm", "md", "lg"];
const ALIGN_TOKENS: &[&str] = &["start", "center", "end", "stretch"];
const ROLE_TOKENS: &[&str] = &["title", "subtitle", "body", "caption", "code"];
const TONE_TOKENS: &[&str] = &["neutral", "accent", "ok", "warn", "danger"];
const KIND_TOKENS: &[&str] = &["primary", "secondary", "ghost", "danger"];
const DENSITY_TOKENS: &[&str] = &["chip", "row", "card", "page"];

pub(crate) fn check_render(id: &str, render: &CanonicalValue) -> Result<(), PluginError> {
    check_node(id, render, "render")
}

fn render_error(id: &str, path: &str, message: impl std::fmt::Display) -> PluginError {
    PluginError::manifest(format!("view '{id}': {path}: {message}"))
}

fn canonical_kind(value: &CanonicalValue) -> &'static str {
    match value {
        CanonicalValue::Null => "null",
        CanonicalValue::Bool(_) => "bool",
        CanonicalValue::Int(_) => "int",
        CanonicalValue::Float(_) => "float",
        CanonicalValue::String(_) => "string",
        CanonicalValue::Bytes(_) => "bytes",
        CanonicalValue::List(_) => "list",
        CanonicalValue::Map(_) => "map",
        CanonicalValue::Ref(_) => "ref",
        CanonicalValue::Blob(_) => "blob",
        CanonicalValue::Hlc(_) => "hlc",
    }
}

fn check_fields(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    allowed: &[&str],
) -> Result<(), PluginError> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(render_error(id, path, format!("unknown field `{key}`")));
        }
    }
    Ok(())
}

fn require_value<'a>(
    id: &str,
    path: &str,
    map: &'a BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<&'a CanonicalValue, PluginError> {
    map.get(key)
        .ok_or_else(|| render_error(id, path, format!("missing `{key}`")))
}

fn require_string<'a>(
    id: &str,
    path: &str,
    map: &'a BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<&'a str, PluginError> {
    match require_value(id, path, map, key)? {
        CanonicalValue::String(text) => Ok(text),
        other => Err(render_error(
            id,
            path,
            format!("`{key}` must be a string, got {}", canonical_kind(other)),
        )),
    }
}

fn require_bool(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<(), PluginError> {
    match require_value(id, path, map, key)? {
        CanonicalValue::Bool(_) => Ok(()),
        other => Err(render_error(
            id,
            path,
            format!("`{key}` must be a bool, got {}", canonical_kind(other)),
        )),
    }
}

fn opt_string_field(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<(), PluginError> {
    match map.get(key) {
        None | Some(CanonicalValue::Null) => Ok(()),
        Some(CanonicalValue::String(_)) => Ok(()),
        Some(other) => Err(render_error(
            id,
            path,
            format!("`{key}` must be a string, got {}", canonical_kind(other)),
        )),
    }
}

fn opt_int_field(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<(), PluginError> {
    match map.get(key) {
        None | Some(CanonicalValue::Null) => Ok(()),
        Some(CanonicalValue::Int(value)) if *value >= 1 => Ok(()),
        Some(CanonicalValue::Int(value)) => Err(render_error(
            id,
            path,
            format!("`{key}` must be >= 1, got {value}"),
        )),
        Some(other) => Err(render_error(
            id,
            path,
            format!(
                "`{key}` must be a positive int, got {}",
                canonical_kind(other)
            ),
        )),
    }
}

fn require_token(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
    allowed: &[&str],
) -> Result<(), PluginError> {
    let text = require_string(id, path, map, key)?;
    if allowed.contains(&text) {
        Ok(())
    } else {
        Err(render_error(
            id,
            path,
            format!("`{key}` must be one of {}, got `{text}`", allowed.join("/")),
        ))
    }
}

fn opt_token(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
    allowed: &[&str],
) -> Result<(), PluginError> {
    match map.get(key) {
        None | Some(CanonicalValue::Null) => Ok(()),
        Some(_) => require_token(id, path, map, key, allowed),
    }
}

fn require_node(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<(), PluginError> {
    check_node(
        id,
        require_value(id, path, map, key)?,
        &format!("{path}.{key}"),
    )
}

fn opt_node(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<(), PluginError> {
    match map.get(key) {
        None | Some(CanonicalValue::Null) => Ok(()),
        Some(value) => check_node(id, value, &format!("{path}.{key}")),
    }
}

fn check_node_list(id: &str, value: &CanonicalValue, path: &str) -> Result<(), PluginError> {
    let CanonicalValue::List(items) = value else {
        return Err(render_error(
            id,
            path,
            format!("expected a list of nodes, got {}", canonical_kind(value)),
        ));
    };
    for (index, item) in items.iter().enumerate() {
        check_node(id, item, &format!("{path}[{index}]"))?;
    }
    Ok(())
}

fn require_node_list(
    id: &str,
    path: &str,
    map: &BTreeMap<String, CanonicalValue>,
    key: &str,
) -> Result<(), PluginError> {
    check_node_list(
        id,
        require_value(id, path, map, key)?,
        &format!("{path}.{key}"),
    )
}

fn check_expr(id: &str, value: &CanonicalValue, path: &str) -> Result<(), PluginError> {
    match value {
        CanonicalValue::Map(map) if map.contains_key("$node") => check_node(id, value, path),
        CanonicalValue::Map(map) => {
            for (key, item) in map {
                check_expr(id, item, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        CanonicalValue::List(items) => {
            for (index, item) in items.iter().enumerate() {
                check_expr(id, item, &format!("{path}[{index}]"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_expr_list(id: &str, value: &CanonicalValue, path: &str) -> Result<(), PluginError> {
    let CanonicalValue::List(items) = value else {
        return Err(render_error(
            id,
            path,
            format!("expected a list, got {}", canonical_kind(value)),
        ));
    };
    for (index, item) in items.iter().enumerate() {
        check_expr(id, item, &format!("{path}[{index}]"))?;
    }
    Ok(())
}

fn check_node(id: &str, value: &CanonicalValue, path: &str) -> Result<(), PluginError> {
    let CanonicalValue::Map(map) = value else {
        return Err(render_error(
            id,
            path,
            format!("expected a ui.* node map, got {}", canonical_kind(value)),
        ));
    };
    let node = match map.get("$node") {
        Some(CanonicalValue::String(name)) => name.as_str(),
        Some(other) => {
            return Err(render_error(
                id,
                path,
                format!("\"$node\" must be a string, got {}", canonical_kind(other)),
            ));
        }
        None => return Err(render_error(id, path, "missing \"$node\"")),
    };
    match node {
        "get" => {
            check_fields(id, path, map, &["$node", "path"])?;
            require_string(id, path, map, "path")?;
        }
        "arg" | "param" => {
            check_fields(id, path, map, &["$node", "name"])?;
            require_string(id, path, map, "name")?;
        }
        "density" => check_fields(id, path, map, &["$node"])?,
        "coalesce" | "and" | "or" => {
            check_fields(id, path, map, &["$node", "items"])?;
            let value = require_value(id, path, map, "items")?;
            let CanonicalValue::List(items) = value else {
                return Err(render_error(
                    id,
                    &format!("{path}.items"),
                    format!("expected a list, got {}", canonical_kind(value)),
                ));
            };
            if items.is_empty() {
                return Err(render_error(
                    id,
                    &format!("{path}.items"),
                    "must not be empty",
                ));
            }
            check_expr_list(id, value, &format!("{path}.items"))?;
        }
        "fmt" => {
            check_fields(id, path, map, &["$node", "tpl", "args"])?;
            require_string(id, path, map, "tpl")?;
            check_expr_list(
                id,
                require_value(id, path, map, "args")?,
                &format!("{path}.args"),
            )?;
        }
        "eq" | "ne" | "gt" | "gte" | "lt" | "lte" => {
            check_fields(id, path, map, &["$node", "left", "right"])?;
            check_expr(
                id,
                require_value(id, path, map, "left")?,
                &format!("{path}.left"),
            )?;
            check_expr(
                id,
                require_value(id, path, map, "right")?,
                &format!("{path}.right"),
            )?;
        }
        "not" => {
            check_fields(id, path, map, &["$node", "expr"])?;
            check_expr(
                id,
                require_value(id, path, map, "expr")?,
                &format!("{path}.expr"),
            )?;
        }
        "when" => {
            check_fields(id, path, map, &["$node", "cond", "then", "else"])?;
            check_expr(
                id,
                require_value(id, path, map, "cond")?,
                &format!("{path}.cond"),
            )?;
            require_node(id, path, map, "then")?;
            opt_node(id, path, map, "else")?;
        }
        "switch" => {
            check_fields(id, path, map, &["$node", "expr", "cases", "default"])?;
            check_expr(
                id,
                require_value(id, path, map, "expr")?,
                &format!("{path}.expr"),
            )?;
            let cases = require_value(id, path, map, "cases")?;
            let CanonicalValue::Map(cases) = cases else {
                return Err(render_error(
                    id,
                    &format!("{path}.cases"),
                    format!("expected a map, got {}", canonical_kind(cases)),
                ));
            };
            for (key, item) in cases {
                check_node(id, item, &format!("{path}.cases.{key}"))?;
            }
            opt_node(id, path, map, "default")?;
        }
        "each" => {
            check_fields(id, path, map, &["$node", "list", "var", "item"])?;
            check_expr(
                id,
                require_value(id, path, map, "list")?,
                &format!("{path}.list"),
            )?;
            require_string(id, path, map, "var")?;
            require_node(id, path, map, "item")?;
        }
        "col" => {
            check_fields(id, path, map, &["$node", "gap", "align", "children"])?;
            opt_token(id, path, map, "gap", GAP_TOKENS)?;
            opt_token(id, path, map, "align", ALIGN_TOKENS)?;
            require_node_list(id, path, map, "children")?;
        }
        "row" => {
            check_fields(
                id,
                path,
                map,
                &["$node", "gap", "align", "wrap", "children"],
            )?;
            opt_token(id, path, map, "gap", GAP_TOKENS)?;
            opt_token(id, path, map, "align", ALIGN_TOKENS)?;
            match map.get("wrap") {
                None | Some(CanonicalValue::Null) => {}
                Some(CanonicalValue::Bool(_)) => {}
                Some(other) => {
                    return Err(render_error(
                        id,
                        path,
                        format!("`wrap` must be a bool, got {}", canonical_kind(other)),
                    ));
                }
            }
            require_node_list(id, path, map, "children")?;
        }
        "section" => {
            check_fields(id, path, map, &["$node", "title", "collapsible", "child"])?;
            require_string(id, path, map, "title")?;
            require_bool(id, path, map, "collapsible")?;
            require_node(id, path, map, "child")?;
        }
        "text" => {
            check_fields(id, path, map, &["$node", "value", "role", "max_lines"])?;
            require_node(id, path, map, "value")?;
            require_token(id, path, map, "role", ROLE_TOKENS)?;
            opt_int_field(id, path, map, "max_lines")?;
        }
        "markdown" => {
            check_fields(id, path, map, &["$node", "value"])?;
            require_node(id, path, map, "value")?;
        }
        "badge" => {
            check_fields(id, path, map, &["$node", "value", "tone"])?;
            require_node(id, path, map, "value")?;
            require_token(id, path, map, "tone", TONE_TOKENS)?;
        }
        "tag_list" => {
            check_fields(id, path, map, &["$node", "value"])?;
            require_node(id, path, map, "value")?;
        }
        "metric" => {
            check_fields(id, path, map, &["$node", "label", "value", "unit"])?;
            require_string(id, path, map, "label")?;
            require_node(id, path, map, "value")?;
            opt_string_field(id, path, map, "unit")?;
        }
        "progress" => {
            check_fields(id, path, map, &["$node", "value", "max"])?;
            require_node(id, path, map, "value")?;
            require_node(id, path, map, "max")?;
        }
        "bar_chart" => {
            check_fields(id, path, map, &["$node", "items", "label", "value"])?;
            require_node(id, path, map, "items")?;
            require_string(id, path, map, "label")?;
            require_string(id, path, map, "value")?;
        }
        "sparkline" => {
            check_fields(id, path, map, &["$node", "points"])?;
            require_node(id, path, map, "points")?;
        }
        "media" => {
            check_fields(id, path, map, &["$node", "blob"])?;
            require_node(id, path, map, "blob")?;
        }
        "button" => {
            check_fields(id, path, map, &["$node", "label", "icon", "kind", "on_tap"])?;
            require_string(id, path, map, "label")?;
            opt_string_field(id, path, map, "icon")?;
            opt_token(id, path, map, "kind", KIND_TOKENS)?;
            require_node(id, path, map, "on_tap")?;
        }
        "toggle" => {
            check_fields(id, path, map, &["$node", "value", "label", "on_change"])?;
            require_node(id, path, map, "value")?;
            opt_string_field(id, path, map, "label")?;
            require_node(id, path, map, "on_change")?;
        }
        "stars" => {
            check_fields(id, path, map, &["$node", "value", "max", "on_change"])?;
            require_node(id, path, map, "value")?;
            match require_value(id, path, map, "max")? {
                CanonicalValue::Int(value) if *value >= 1 => {}
                other => {
                    return Err(render_error(
                        id,
                        path,
                        format!(
                            "`max` must be a positive int, got {}",
                            canonical_kind(other)
                        ),
                    ));
                }
            }
            require_node(id, path, map, "on_change")?;
        }
        "select" => {
            check_fields(id, path, map, &["$node", "value", "options", "on_change"])?;
            require_node(id, path, map, "value")?;
            check_expr_list(
                id,
                require_value(id, path, map, "options")?,
                &format!("{path}.options"),
            )?;
            require_node(id, path, map, "on_change")?;
        }
        "call" => {
            check_fields(id, path, map, &["$node", "trait", "method", "args"])?;
            require_string(id, path, map, "trait")?;
            require_string(id, path, map, "method")?;
            let args = require_value(id, path, map, "args")?;
            let CanonicalValue::Map(args) = args else {
                return Err(render_error(
                    id,
                    &format!("{path}.args"),
                    format!("expected a map, got {}", canonical_kind(args)),
                ));
            };
            for (key, item) in args {
                check_expr(id, item, &format!("{path}.args.{key}"))?;
            }
        }
        "construct" => {
            check_fields(id, path, map, &["$node", "schema", "args"])?;
            require_string(id, path, map, "schema")?;
            let args = require_value(id, path, map, "args")?;
            let CanonicalValue::Map(args) = args else {
                return Err(render_error(
                    id,
                    &format!("{path}.args"),
                    format!("expected a map, got {}", canonical_kind(args)),
                ));
            };
            for (key, item) in args {
                check_expr(id, item, &format!("{path}.args.{key}"))?;
            }
        }
        "open" => {
            // 动作只把引用交给宿主打开；页面密度由实体页自己决定，不接受
            // 一个宿主无处接收的 `density`（避免“后端收下、前端静默忽略”）。
            check_fields(id, path, map, &["$node", "ref"])?;
            require_node(id, path, map, "ref")?;
        }
        "embed" => {
            check_fields(id, path, map, &["$node", "ref", "density"])?;
            require_node(id, path, map, "ref")?;
            opt_token(id, path, map, "density", DENSITY_TOKENS)?;
        }
        "container" => {
            check_fields(
                id,
                path,
                map,
                &["$node", "projection", "key_prefix", "lens", "item_density"],
            )?;
            let projection = require_string(id, path, map, "projection")?;
            if projection.is_empty() {
                return Err(render_error(id, path, "`projection` must not be empty"));
            }
            opt_node(id, path, map, "key_prefix")?;
            opt_string_field(id, path, map, "lens")?;
            opt_token(id, path, map, "item_density", DENSITY_TOKENS)?;
        }
        other => {
            return Err(render_error(id, path, format!("unknown ui node `{other}`")));
        }
    }
    Ok(())
}
