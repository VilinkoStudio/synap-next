//! 插件清单：Lua 源码里的声明。
//!
//! 语法是真正的 Lua，不是伪代码：
//!
//! ```lua
//! plugin "vilinko.todo" { api = 1 }
//!
//! trait "std/Checkable@1" {
//!   read  = { done = "bool" },
//!   write = { set_done = { args = { done = "bool" } } },
//! }
//!
//! component "std/Check@1" {
//!   fields = { done = "bool" },
//!   merge = "lww",
//!   impl = { "std/Checkable@1" },
//!   construct = function(args) return { done = args.done == true } end,
//! }
//!
//! schema "vilinko.todo/item" {
//!   compose = { title = "std/Title@1", check = "std/Check@1" },
//!   fields = { priority = "u8" },
//! }
//!
//! impl "std/Checkable@1" {
//!   schema = "vilinko.todo/item@1",
//!   extract = function(r) return { done = r.status == "done" } end,
//!   set_done = function(r, a) r.status = a.done and "done" or "open"; return r end,
//! }
//! ```
//!
//! 每条声明都是 `keyword "id" { ... }`，即 `keyword("id")({ ... })` 的柯里化糖；
//! `impl` 的第二个名义 id（Schema）放在表里的 `schema` 字段。
//! 声明结果只保存 [`FnId`]；函数句柄留在解释器里，定义可以跨线程共享。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mlua::{Function, Lua, RegistryKey, Table, Value};
use synap_core::{CanonicalValue, SchemaId, TraitId};

use crate::error::PluginError;
use crate::fnid::FnId;
use crate::types::{parse_trait, TypeSpec, VersionedName};

/// Trait 的写方法签名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodDef {
    /// 参数名到类型。
    pub args: BTreeMap<String, TypeSpec>,
    /// 文档。
    pub doc: String,
}

/// 能力契约。
#[derive(Debug)]
pub struct TraitDef {
    /// 身份。
    pub id: TraitId,
    /// 读取形状。
    pub read: BTreeMap<String, TypeSpec>,
    /// 写入方法。
    pub write: BTreeMap<String, MethodDef>,
    /// 文档。
    pub doc: String,
}

/// 组件引用；`?` 表示可选组件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentRef {
    /// 组件身份。
    pub name: VersionedName,
    /// 是否可选。
    pub optional: bool,
}

/// 可复用结构片段。
#[derive(Debug)]
pub struct ComponentDef {
    /// 身份。
    pub id: VersionedName,
    /// 自己带的字段。
    pub fields: BTreeMap<String, TypeSpec>,
    /// 内置合并策略名。
    pub merge: Option<String>,
    /// 自动委托的 Trait。
    pub traits: Vec<TraitId>,
    /// 构造纯函数。
    pub construct: FnId,
    /// 小版本迁移。
    pub upgrade: Option<FnId>,
    /// 文档。
    pub doc: String,
}

/// 领域 Schema。
#[derive(Debug)]
pub struct SchemaDef {
    /// 身份，含作者声明的大版本。
    pub id: VersionedName,
    /// 别名到组件的组合。
    pub compose: BTreeMap<String, ComponentRef>,
    /// 自有字段。
    pub fields: BTreeMap<String, TypeSpec>,
    /// 自有字段的合并策略。
    pub merge: BTreeMap<String, String>,
    /// `Trait -> 组件别名` 的消歧。
    pub delegates: BTreeMap<TraitId, String>,
    /// 构造函数。`None` 时按组件与自有字段从参数自动组合。
    pub construct: Option<FnId>,
    /// 构造函数的输入签名。有 `construct` 就必须有它。
    pub construct_args: Option<BTreeMap<String, TypeSpec>>,
    /// 私有动作。
    pub actions: BTreeMap<String, FnId>,
    /// 升级函数或迁移表。
    pub upgrade: Option<FnId>,
    /// 删改冲突策略。
    pub on_delete_conflict: Option<String>,
    /// 文档。
    pub doc: String,
}

/// `(Trait, Schema)` 的显式实现。
#[derive(Debug)]
pub struct ImplDef {
    /// 能力。
    pub trait_id: TraitId,
    /// 结构。
    pub schema: VersionedName,
    /// 读取形状的纯函数。
    pub extract: FnId,
    /// 写方法名到纯函数。
    pub methods: BTreeMap<String, FnId>,
    /// 文档。
    pub doc: String,
}

/// 一条投影声明。源只能是 Trait。
#[derive(Debug)]
pub struct ProjectionDef {
    /// 投影名，形如 `namespace/name`。
    pub name: String,
    /// 数据源能力。
    pub trait_id: TraitId,
    /// 先过滤，可选。
    pub filter: Option<FnId>,
    /// 产出一行的 key 与 value。
    pub map: FnId,
}

/// `view` 在实体卡框里的槽位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewSlot {
    /// 整张卡片。
    Root,
    /// 头像或主视觉。
    Lead,
    /// 标题行。
    Title,
    /// 副标题与元信息。
    Meta,
    /// 正文。
    Body,
    /// 媒体。
    Media,
    /// 图表与图片。
    Figures,
    /// 尾部操作区。
    Trail,
    /// 子项容器。
    Children,
}

impl ViewSlot {
    /// 全部合法槽位。
    pub const ALL: [Self; 9] = [
        Self::Root,
        Self::Lead,
        Self::Title,
        Self::Meta,
        Self::Body,
        Self::Media,
        Self::Figures,
        Self::Trail,
        Self::Children,
    ];

    /// 解析声明里的槽位名。
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        Self::ALL
            .into_iter()
            .find(|slot| slot.as_str() == text)
            .ok_or_else(|| {
                PluginError::manifest(format!(
                    "unknown slot `{text}`; use root/lead/title/meta/body/media/figures/trail/children"
                ))
            })
    }

    /// 声明里的名字。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Lead => "lead",
            Self::Title => "title",
            Self::Meta => "meta",
            Self::Body => "body",
            Self::Media => "media",
            Self::Figures => "figures",
            Self::Trail => "trail",
            Self::Children => "children",
        }
    }
}

/// 卡片密度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewDensity {
    /// 一行徽标。
    Chip,
    /// 紧凑列表行。
    Row,
    /// 卡片。
    Card,
    /// 整页。
    Page,
}

impl ViewDensity {
    /// 全部合法密度。
    pub const ALL: [Self; 4] = [Self::Chip, Self::Row, Self::Card, Self::Page];

    /// 解析声明里的密度名。
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        Self::ALL
            .into_iter()
            .find(|density| density.as_str() == text)
            .ok_or_else(|| {
                PluginError::manifest(format!(
                    "unknown density `{text}`; use chip/row/card/page"
                ))
            })
    }

    /// 声明里的名字。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chip => "chip",
            Self::Row => "row",
            Self::Card => "card",
            Self::Page => "page",
        }
    }
}

/// `view` 的匹配条件。至少指定 `schema`、`projection`、`traits` 之一。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewMatch {
    /// 精确匹配的 Schema。
    pub schema: Option<VersionedName>,
    /// 消费的投影名。
    pub projection: Option<String>,
    /// 必须同时实现的 Trait。
    pub traits: Vec<TraitId>,
}

/// 一条声明式视图。
#[derive(Debug, Clone, PartialEq)]
pub struct ViewDef {
    /// 身份，必须带 `@major`。
    pub id: VersionedName,
    /// 匹配条件。
    pub match_spec: ViewMatch,
    /// 槽位。
    pub slot: ViewSlot,
    /// 支持的密度，非空且去重。
    pub densities: Vec<ViewDensity>,
    /// 显示名。
    pub label: Option<String>,
    /// 由 `ui.*` 构造出的纯数据树。
    pub render: CanonicalValue,
    /// 文档。
    pub doc: Option<String>,
    /// 原始声明片段，供修订与 `synthesize` 使用。
    pub source: String,
}

/// 一个插件源码里的全部声明。不含 Lua 句柄。
#[derive(Debug)]
pub struct Declarations {
    /// 插件 id 与宿主 API。
    pub plugin: Option<(String, u32)>,
    /// Trait。
    pub traits: Vec<TraitDef>,
    /// 组件。
    pub components: Vec<ComponentDef>,
    /// Schema。
    pub schemas: Vec<SchemaDef>,
    /// 显式 Impl。
    pub impls: Vec<ImplDef>,
    /// 投影。
    pub projections: Vec<ProjectionDef>,
    /// 声明式视图。
    pub views: Vec<ViewDef>,
}

/// 声明解析的产物：元数据 + 本 Lua 状态里的函数句柄。
pub(crate) struct Parsed {
    pub(crate) declarations: Declarations,
    pub(crate) functions: BTreeMap<FnId, RegistryKey>,
    /// 每个函数在源码里的原文。修订哈希用它，不哈希整份文件。
    pub(crate) bodies: BTreeMap<FnId, String>,
}

struct Collected {
    declarations: Declarations,
    functions: BTreeMap<FnId, RegistryKey>,
    lines: Vec<String>,
    bodies: BTreeMap<FnId, String>,
}

type Sink = Rc<RefCell<Collected>>;

/// 在 `env` 里执行源码。函数体此时不执行，只收集声明。
pub(crate) fn collect(lua: &Lua, env: Table, source: &str) -> Result<Parsed, PluginError> {
    let sink = Rc::new(RefCell::new(Collected {
        declarations: Declarations {
            plugin: None,
            traits: Vec::new(),
            components: Vec::new(),
            schemas: Vec::new(),
            impls: Vec::new(),
            projections: Vec::new(),
            views: Vec::new(),
        },
        functions: BTreeMap::new(),
        lines: source.lines().map(str::to_owned).collect(),
        bodies: BTreeMap::new(),
    }));
    install(lua, &sink)?;
    lua.load(source)
        .set_name("plugin")
        .set_environment(env)
        .exec()
        .map_err(PluginError::from)?;

    for name in [
        "plugin",
        "trait",
        "component",
        "schema",
        "impl",
        "extend",
        "projection",
        "view",
    ] {
        lua.globals().raw_set(name, Value::Nil)?;
    }
    lua.gc_collect()?;

    let collected = Rc::try_unwrap(sink)
        .map_err(|_| PluginError::manifest("declaration sink is still borrowed"))?
        .into_inner();
    Ok(Parsed {
        declarations: collected.declarations,
        functions: collected.functions,
        bodies: collected.bodies,
    })
}

fn install(lua: &Lua, sink: &Sink) -> mlua::Result<()> {
    let globals = lua.globals();

    {
        let sink = sink.clone();
        globals.set(
            "plugin",
            lua.create_function(move |lua, name: String| {
                let sink = sink.clone();
                lua.create_function(move |_, spec: Table| {
                    let sink = sink.clone();
                    declare_plugin(&sink, &name, &spec)
                })
            })?,
        )?;
    }
    install_curried(lua, &globals, sink, "trait", declare_trait)?;
    install_curried(lua, &globals, sink, "component", declare_component)?;
    install_curried(lua, &globals, sink, "schema", declare_schema)?;
    install_curried(lua, &globals, sink, "projection", declare_projection)?;
    install_curried(lua, &globals, sink, "view", declare_view)?;

    {
        let sink = sink.clone();
        globals.set(
            "impl",
            lua.create_function(move |lua, trait_id: String| {
                let sink = sink.clone();
                lua.create_function(move |lua, spec: Table| {
                    let schema: String = spec
                        .raw_get::<Option<String>>("schema")?
                        .ok_or_else(|| {
                            mlua::Error::RuntimeError(
                                "impl block needs `schema = \"<ns/name@major>\"`".to_owned(),
                            )
                        })?;
                    declare_impl(lua, &sink, &trait_id, &schema, &spec)
                })
            })?,
        )?;
    }

    globals.set(
        "extend",
        lua.create_function(|_, (): ()| -> mlua::Result<()> {
            Err(mlua::Error::RuntimeError(
                "`extend` is not implemented by this runtime layer yet".to_owned(),
            ))
        })?,
    )?;

    let synap = lua.create_table()?;
    synap.set(
        "ref",
        lua.create_function(|lua, id: String| {
            let table = lua.create_table()?;
            table.raw_set("__synap", "ref")?;
            table.raw_set("id", id)?;
            Ok(table)
        })?,
    )?;
    synap.set(
        "blob",
        lua.create_function(|lua, hash: String| {
            let table = lua.create_table()?;
            table.raw_set("__synap", "blob")?;
            table.raw_set("hash", hash)?;
            Ok(table)
        })?,
    )?;
    synap.set("api", crate::HOST_API)?;
    globals.set("synap", synap)?;

    install_ui(lua, &globals)?;

    Ok(())
}

/// 注入沙箱的 `ui.*` 纯数据构造器。
///
/// 每个函数只返回普通表，根键是 `"$node"`；不捕获运行期数据，也不生成闭包。
/// 未知节点或枚举在构造时就报错，避免拼写错误悄悄变成没人读的字段。
const UI_CONSTRUCTORS: &str = r#"
local NODE = "$node"
local api = {}

local function fail(message)
  error("ui: " .. message, 0)
end

local function is_node(value)
  return type(value) == "table" and type(value[NODE]) == "string"
end

local function kind_of(value)
  if type(value) == "table" then
    if is_node(value) then return "ui node" end
    return "plain table"
  end
  return type(value)
end

local function want_node(value, what)
  if not is_node(value) then
    fail(what .. " must be a ui.* node, got " .. kind_of(value))
  end
  return value
end

local function want_table(value, what)
  if type(value) ~= "table" then
    fail(what .. " must be a table, got " .. kind_of(value))
  end
  return value
end

local function want_string(value, what)
  if type(value) ~= "string" then
    fail(what .. " must be a string, got " .. kind_of(value))
  end
  return value
end

local function want_bool(value, what)
  if type(value) ~= "boolean" then
    fail(what .. " must be a boolean, got " .. kind_of(value))
  end
  return value
end

local function want_int(value, what)
  if type(value) ~= "number" or value % 1 ~= 0 then
    fail(what .. " must be an integer, got " .. kind_of(value))
  end
  return value
end

local GAP = { xs = true, sm = true, md = true, lg = true }
local ALIGN = { start = true, center = true, ["end"] = true, stretch = true }
local ROLE = { title = true, subtitle = true, body = true, caption = true, code = true }
local TONE = { neutral = true, accent = true, ok = true, warn = true, danger = true }
local KIND = { primary = true, secondary = true, ghost = true, danger = true }
local DENSITY = { chip = true, row = true, card = true, page = true }

local function want_token(value, allowed, what)
  if type(value) ~= "string" or not allowed[value] then
    local names = {}
    for name in pairs(allowed) do names[#names + 1] = name end
    table.sort(names)
    fail(what .. " must be one of " .. table.concat(names, "/") .. ", got " .. kind_of(value))
  end
  return value
end

local function options(what, value, allowed)
  if value == nil then return {} end
  want_table(value, what)
  local out = {}
  for key, item in pairs(value) do
    if type(key) ~= "string" or not allowed[key] then
      fail(what .. ": unknown option " .. kind_of(key) .. " `" .. tostring(key) .. "`")
    end
    out[key] = item
  end
  return out
end

local function node(kind, fields)
  local out = { [NODE] = kind }
  if fields then
    for key, value in pairs(fields) do
      if value ~= nil then out[key] = value end
    end
  end
  return out
end

-- 稀疏数组或带字符串键的“列表”都要拒绝，否则 Front 端会读到意外形状。
local function list_value(value, what, check)
  want_table(value, what)
  local count = 0
  for key in pairs(value) do
    if type(key) ~= "number" or key < 1 or key % 1 ~= 0 then
      fail(what .. " must be a list")
    end
    if key > count then count = key end
  end
  local out = {}
  for index = 1, count do
    local item = value[index]
    if item == nil then fail(what .. " has a hole at index " .. index) end
    out[index] = check and check(item, what .. "[" .. index .. "]") or item
  end
  return out
end

local function node_list(value, what)
  return list_value(value, what, want_node)
end

local function arguments(value, what)
  if value == nil then return {} end
  want_table(value, what)
  for key in pairs(value) do
    if type(key) ~= "string" then
      fail(what .. " keys must be strings")
    end
  end
  return value
end

api.get = function(path)
  return node("get", { path = want_string(path, "ui.get: path") })
end

api.arg = function(name)
  return node("arg", { name = want_string(name, "ui.arg: name") })
end

api.density = function()
  return node("density")
end

api.param = function(name)
  return node("param", { name = want_string(name, "ui.param: name") })
end

api.coalesce = function(...)
  local items = { ... }
  if #items == 0 then fail("ui.coalesce needs at least one value") end
  return node("coalesce", { items = list_value(items, "ui.coalesce: items") })
end

api.fmt = function(template, ...)
  return node("fmt", {
    tpl = want_string(template, "ui.fmt: template"),
    args = list_value({ ... }, "ui.fmt: args"),
  })
end

local function comparison(kind)
  return function(left, right)
    return node(kind, { left = left, right = right })
  end
end

local function conjunction(kind)
  return function(left, right)
    return node(kind, { items = { left, right } })
  end
end

for _, kind in ipairs({ "eq", "ne", "gt", "gte", "lt", "lte" }) do
  api[kind] = comparison(kind)
end

api.and_ = conjunction("and")
api.or_ = conjunction("or")

api.not_ = function(value)
  return node("not", { expr = value })
end

api.when = function(cond, then_ui, else_ui)
  local out = node("when", {
    cond = want_node(cond, "ui.when: cond"),
    ["then"] = want_node(then_ui, "ui.when: then"),
  })
  if else_ui ~= nil then
    out["else"] = want_node(else_ui, "ui.when: else")
  end
  return out
end

api.switch = function(expr, cases, default)
  want_table(cases, "ui.switch: cases")
  local out_cases = {}
  for key, value in pairs(cases) do
    if type(key) == "number" then
      key = tostring(key)
    elseif type(key) ~= "string" then
      fail("ui.switch: cases keys must be strings or numbers")
    end
    out_cases[key] = want_node(value, "ui.switch: case `" .. key .. "`")
  end
  local fields = {
    expr = want_node(expr, "ui.switch: expr"),
    cases = out_cases,
  }
  if default ~= nil then
    fields["default"] = want_node(default, "ui.switch: default")
  end
  return node("switch", fields)
end

api.each = function(list, variable, item)
  return node("each", {
    list = want_node(list, "ui.each: list"),
    var = want_string(variable, "ui.each: variable"),
    item = want_node(item, "ui.each: item"),
  })
end

local function layout(kind, opts, children)
  local allowed = { gap = true, align = true }
  if kind == "row" then allowed["wrap"] = true end
  local picked = options("ui." .. kind, opts, allowed)
  local fields = { children = node_list(children, "ui." .. kind .. ": children") }
  if picked.gap ~= nil then
    fields.gap = want_token(picked.gap, GAP, "ui." .. kind .. ": gap")
  end
  if picked.align ~= nil then
    fields.align = want_token(picked.align, ALIGN, "ui." .. kind .. ": align")
  end
  if picked["wrap"] ~= nil then
    fields["wrap"] = want_bool(picked["wrap"], "ui.row: wrap")
  end
  return node(kind, fields)
end

api.col = function(opts, children)
  return layout("col", opts, children)
end

api.row = function(opts, children)
  return layout("row", opts, children)
end

api.section = function(opts, child)
  local picked = options("ui.section", opts, { title = true, collapsible = true })
  local collapsible = picked.collapsible
  if collapsible == nil then collapsible = false end
  return node("section", {
    title = want_string(picked.title, "ui.section: title"),
    collapsible = want_bool(collapsible, "ui.section: collapsible"),
    child = want_node(child, "ui.section: child"),
  })
end

api.text = function(value, opts)
  local picked = options("ui.text", opts, { role = true, max_lines = true })
  local fields = {
    value = want_node(value, "ui.text: value"),
    role = want_token(picked.role, ROLE, "ui.text: role"),
  }
  if picked.max_lines ~= nil then
    fields.max_lines = want_int(picked.max_lines, "ui.text: max_lines")
  end
  return node("text", fields)
end

api.markdown = function(value)
  return node("markdown", { value = want_node(value, "ui.markdown: value") })
end

api.badge = function(value, opts)
  local picked = options("ui.badge", opts, { tone = true })
  local tone = picked.tone
  if tone == nil then tone = "neutral" end
  return node("badge", {
    value = want_node(value, "ui.badge: value"),
    tone = want_token(tone, TONE, "ui.badge: tone"),
  })
end

api.tag_list = function(value)
  return node("tag_list", { value = want_node(value, "ui.tag_list: value") })
end

api.metric = function(opts)
  local picked = options("ui.metric", opts, { label = true, value = true, unit = true })
  local fields = {
    label = want_string(picked.label, "ui.metric: label"),
    value = want_node(picked.value, "ui.metric: value"),
  }
  if picked.unit ~= nil then
    fields.unit = want_string(picked.unit, "ui.metric: unit")
  end
  return node("metric", fields)
end

api.progress = function(opts)
  local picked = options("ui.progress", opts, { value = true, max = true })
  return node("progress", {
    value = want_node(picked.value, "ui.progress: value"),
    max = want_node(picked.max, "ui.progress: max"),
  })
end

api.bar_chart = function(opts)
  local picked = options("ui.bar_chart", opts, { items = true, label = true, value = true })
  return node("bar_chart", {
    items = want_node(picked.items, "ui.bar_chart: items"),
    label = want_string(picked.label, "ui.bar_chart: label"),
    value = want_string(picked.value, "ui.bar_chart: value"),
  })
end

api.sparkline = function(opts)
  local picked = options("ui.sparkline", opts, { points = true })
  return node("sparkline", { points = want_node(picked.points, "ui.sparkline: points") })
end

api.media = function(opts)
  local picked = options("ui.media", opts, { blob = true })
  return node("media", { blob = want_node(picked.blob, "ui.media: blob") })
end

api.button = function(opts)
  local picked = options("ui.button", opts, {
    label = true, icon = true, kind = true, on_tap = true,
  })
  local fields = {
    label = want_string(picked.label, "ui.button: label"),
    on_tap = want_node(picked.on_tap, "ui.button: on_tap"),
  }
  if picked.icon ~= nil then
    fields.icon = want_string(picked.icon, "ui.button: icon")
  end
  if picked.kind ~= nil then
    fields.kind = want_token(picked.kind, KIND, "ui.button: kind")
  end
  return node("button", fields)
end

api.toggle = function(opts)
  local picked = options("ui.toggle", opts, { value = true, label = true, on_change = true })
  local fields = {
    value = want_node(picked.value, "ui.toggle: value"),
    on_change = want_node(picked.on_change, "ui.toggle: on_change"),
  }
  if picked.label ~= nil then
    fields.label = want_string(picked.label, "ui.toggle: label")
  end
  return node("toggle", fields)
end

api.stars = function(opts)
  local picked = options("ui.stars", opts, { value = true, max = true, on_change = true })
  local maximum = picked.max
  if maximum == nil then maximum = 5 end
  return node("stars", {
    value = want_node(picked.value, "ui.stars: value"),
    max = want_int(maximum, "ui.stars: max"),
    on_change = want_node(picked.on_change, "ui.stars: on_change"),
  })
end

api.select = function(opts)
  local picked = options("ui.select", opts, { value = true, options = true, on_change = true })
  return node("select", {
    value = want_node(picked.value, "ui.select: value"),
    options = list_value(picked.options, "ui.select: options"),
    on_change = want_node(picked.on_change, "ui.select: on_change"),
  })
end

api.call = function(trait, method, args)
  return node("call", {
    trait = want_string(trait, "ui.call: trait"),
    method = want_string(method, "ui.call: method"),
    args = arguments(args, "ui.call: args"),
  })
end

api.construct = function(schema, prefill)
  return node("construct", {
    schema = want_string(schema, "ui.construct: schema"),
    args = arguments(prefill, "ui.construct: args"),
  })
end

api.open = function(ref, opts)
  local picked = options("ui.open", opts, { density = true })
  local fields = { ref = want_node(ref, "ui.open: ref") }
  if picked.density ~= nil then
    fields.density = want_token(picked.density, DENSITY, "ui.open: density")
  end
  return node("open", fields)
end

api.embed = function(opts)
  local picked = options("ui.embed", opts, { ref = true, density = true })
  local fields = { ref = want_node(picked.ref, "ui.embed: ref") }
  if picked.density ~= nil then
    fields.density = want_token(picked.density, DENSITY, "ui.embed: density")
  end
  return node("embed", fields)
end

api.container = function(opts)
  local picked = options("ui.container", opts, {
    projection = true, key_prefix = true, lens = true, item_density = true,
  })
  local fields = {
    projection = want_string(picked.projection, "ui.container: projection"),
  }
  if picked.key_prefix ~= nil then
    fields.key_prefix = want_node(picked.key_prefix, "ui.container: key_prefix")
  end
  if picked.lens ~= nil then
    fields.lens = want_string(picked.lens, "ui.container: lens")
  end
  if picked.item_density ~= nil then
    fields.item_density = want_token(picked.item_density, DENSITY, "ui.container: item_density")
  end
  return node("container", fields)
end

return api
"#;

fn install_ui(lua: &Lua, globals: &Table) -> mlua::Result<()> {
    let api = lua.load(UI_CONSTRUCTORS).set_name("ui").eval::<Table>()?;
    let deny = lua.create_function(|_, _: (Table, Value, Value)| -> mlua::Result<()> {
        Err(mlua::Error::RuntimeError(
            "`ui` is read-only during declaration".to_owned(),
        ))
    })?;
    let proxy = lua.create_table()?;
    let metatable = lua.create_table()?;
    metatable.raw_set("__index", api)?;
    metatable.raw_set("__newindex", deny)?;
    metatable.raw_set("__metatable", false)?;
    proxy.set_metatable(Some(metatable))?;
    globals.set("ui", proxy)?;
    Ok(())
}

type Curried = fn(&Lua, &Sink, &str, &Table) -> Result<(), PluginError>;

fn install_curried(
    lua: &Lua,
    globals: &Table,
    sink: &Sink,
    name: &'static str,
    declare: Curried,
) -> mlua::Result<()> {
    let sink = sink.clone();
    globals.set(
        name,
        lua.create_function(move |lua, id: String| {
            let sink = sink.clone();
            lua.create_function(move |lua, spec: Table| {
                declare(lua, &sink, &id, &spec).map_err(PluginError::into_lua)
            })
        })?,
    )?;
    Ok(())
}

impl PluginError {
    fn into_lua(self) -> mlua::Error {
        mlua::Error::RuntimeError(self.to_string())
    }
}

fn declare_plugin(sink: &Sink, name: &str, spec: &Table) -> mlua::Result<()> {
    if name.is_empty()
        || name.contains('@')
        || name.contains('/')
        || name.chars().any(char::is_whitespace)
    {
        return Err(mlua::Error::RuntimeError(format!(
            "plugin id `{name}` must be a bare namespace (no `/`, `@` or whitespace)"
        )));
    }
    let api: u32 = spec.raw_get::<Option<u32>>("api")?.ok_or_else(|| {
        mlua::Error::RuntimeError("plugin spec needs `api = <number>`".to_owned())
    })?;
    let mut collected = sink.borrow_mut();
    if collected.declarations.plugin.is_some() {
        return Err(mlua::Error::RuntimeError(
            "more than one `plugin` block".to_owned(),
        ));
    }
    collected.declarations.plugin = Some((name.to_owned(), api));
    Ok(())
}

fn declare_trait(_lua: &Lua, sink: &Sink, id: &str, spec: &Table) -> Result<(), PluginError> {
    let id = parse_trait(id)?;
    let read = string_map(spec, "read")?
        .into_iter()
        .map(|(key, value)| {
            value
                .parse()
                .map(|spec| (key.clone(), spec))
                .map_err(|err| PluginError::manifest(format!("trait {id} field `{key}`: {err}")))
        })
        .collect::<Result<_, _>>()?;
    let mut write = BTreeMap::new();
    for (name, table) in table_map(spec, "write")? {
        let args = match opt_value(&table, "args")? {
            Some(Value::Table(args)) => strings_to_types(&args)?,
            Some(other) => {
                return Err(PluginError::manifest(format!(
                    "trait `{id}` method `{name}`: `args` must be a table, got `{}`",
                    other.type_name()
                )));
            }
            None => BTreeMap::new(),
        };
        write.insert(
            name,
            MethodDef {
                args,
                doc: doc_of(&table)?,
            },
        );
    }
    sink.borrow_mut().declarations.traits.push(TraitDef {
        id,
        read,
        write,
        doc: doc_of(spec)?,
    });
    Ok(())
}

fn declare_component(lua: &Lua, sink: &Sink, id: &str, spec: &Table) -> Result<(), PluginError> {
    let id = VersionedName::parse(id)?;
    let index = sink.borrow().declarations.components.len();
    let fields = strings_to_types(&required_table(spec, "fields")?)?;
    let merge = opt_string(spec, "merge")?;
    let traits = string_list(spec, "impl")?
        .iter()
        .map(|text| parse_trait(text))
        .collect::<Result<Vec<_>, _>>()?;
    let construct = required_function(
        lua,
        sink,
        spec,
        "construct",
        FnId::ComponentConstruct { component: index },
    )?;
    let upgrade = optional_function(
        lua,
        sink,
        spec,
        "upgrade",
        FnId::ComponentUpgrade { component: index },
    )?;
    sink.borrow_mut()
        .declarations
        .components
        .push(ComponentDef {
            id,
            fields,
            merge,
            traits,
            construct,
            upgrade,
            doc: doc_of(spec)?,
        });
    Ok(())
}

fn declare_schema(lua: &Lua, sink: &Sink, id: &str, spec: &Table) -> Result<(), PluginError> {
    let id = VersionedName::parse_decl(id)?;
    let index = sink.borrow().declarations.schemas.len();
    let mut compose = BTreeMap::new();
    for (alias, reference) in string_map(spec, "compose")? {
        if alias.is_empty() || alias.starts_with('$') {
            return Err(PluginError::manifest(format!(
                "schema `{id}`: alias `{alias}` is reserved"
            )));
        }
        let (reference, optional) = match reference.strip_suffix('?') {
            Some(reference) => (reference, true),
            None => (reference.as_str(), false),
        };
        compose.insert(
            alias,
            ComponentRef {
                name: VersionedName::parse(reference)?,
                optional,
            },
        );
    }
    let fields = match opt_value(spec, "fields")? {
        Some(Value::Table(table)) => strings_to_types(&table)?,
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "schema `{id}`: `fields` must be a table, got `{}`",
                other.type_name()
            )));
        }
        None => BTreeMap::new(),
    };
    let merge = string_map(spec, "merge")?;
    let mut delegates = BTreeMap::new();
    for (trait_id, alias) in string_map(spec, "delegate")? {
        delegates.insert(parse_trait(&trait_id)?, alias);
    }
    let construct = optional_function(
        lua,
        sink,
        spec,
        "construct",
        FnId::SchemaConstruct { schema: index },
    )?;
    let construct_args = match opt_value(spec, "args")? {
        Some(Value::Table(table)) => Some(strings_to_types(&table)?),
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "schema `{id}`: `args` must be a table, got `{}`",
                other.type_name()
            )));
        }
        None => None,
    };
    // 旧的插件块可能只有 `construct` 没有 `args`。它们必须还能加载，
    // 否则历史数据会读不出来；真正的校验发生在用它们构造的时候。
    if construct.is_none() && construct_args.is_some() {
        return Err(PluginError::manifest(format!(
            "schema `{id}`: `args` only means something with `construct`"
        )));
    }
    let mut actions = BTreeMap::new();
    if let Some(value) = opt_value(spec, "actions")? {
        let Value::Table(table) = value else {
            return Err(PluginError::manifest(format!(
                "schema `{id}`: `actions` must be a table"
            )));
        };
        for pair in table.pairs::<String, Value>() {
            let (name, value) = pair?;
            let Value::Function(function) = value else {
                return Err(PluginError::manifest(format!(
                    "schema `{id}` action `{name}` must be a function"
                )));
            };
            let id = FnId::SchemaAction {
                schema: index,
                action: name.clone(),
            };
            register(lua, sink, id.clone(), Value::Function(function))?;
            actions.insert(name, id);
        }
    }
    let upgrade = optional_function(
        lua,
        sink,
        spec,
        "upgrade",
        FnId::SchemaUpgrade { schema: index },
    )?;
    let on_delete_conflict = opt_string(spec, "on_delete_conflict")?;
    if let Some(policy) = &on_delete_conflict {
        if policy != "keep" && policy != "delete" {
            return Err(PluginError::manifest(format!(
                "schema `{id}`: on_delete_conflict must be `keep` or `delete`"
            )));
        }
    }
    sink.borrow_mut().declarations.schemas.push(SchemaDef {
        id,
        compose,
        fields,
        merge,
        delegates,
        construct,
        construct_args,
        actions,
        upgrade,
        on_delete_conflict,
        doc: doc_of(spec)?,
    });
    Ok(())
}

fn declare_impl(
    lua: &Lua,
    sink: &Sink,
    trait_id: &str,
    schema: &str,
    spec: &Table,
) -> mlua::Result<()> {
    let trait_id = parse_trait(trait_id).map_err(PluginError::into_lua)?;
    let schema = VersionedName::parse(schema).map_err(PluginError::into_lua)?;
    let index = sink.borrow().declarations.impls.len();
    let extract = required_function(lua, sink, spec, "extract", FnId::ImplExtract { imp: index })
        .map_err(PluginError::into_lua)?;
    let mut methods = BTreeMap::new();
    for pair in spec.clone().pairs::<String, Value>() {
        let (name, value) = pair?;
        if name == "schema" || name == "extract" || name == "doc" {
            continue;
        }
        let Value::Function(function) = value else {
            return Err(mlua::Error::RuntimeError(format!(
                "impl `{trait_id}` for `{schema}`: `{name}` must be a function"
            )));
        };
        let id = FnId::ImplMethod {
            imp: index,
            method: name.clone(),
        };
        register(lua, sink, id.clone(), Value::Function(function))
            .map_err(PluginError::into_lua)?;
        methods.insert(name, id);
    }
    sink.borrow_mut().declarations.impls.push(ImplDef {
        trait_id,
        schema,
        extract,
        methods,
        doc: doc_of(spec).map_err(PluginError::into_lua)?,
    });
    Ok(())
}

fn declare_projection(lua: &Lua, sink: &Sink, name: &str, spec: &Table) -> Result<(), PluginError> {
    if name.is_empty() {
        return Err(PluginError::manifest("projection name is empty"));
    }
    if SchemaId::parse(name).is_err() {
        return Err(PluginError::manifest(format!(
            "projection `{name}` must be namespace/name"
        )));
    }
    let trait_id = match spec.raw_get::<Option<String>>("from")? {
        Some(text) => parse_trait(&text)?,
        None => {
            return Err(PluginError::manifest(format!(
                "projection `{name}` needs `from = \"<trait@major>\"`"
            )));
        }
    };
    if spec.raw_get::<Option<bool>>("index")? != Some(true) {
        return Err(PluginError::manifest(format!(
            "projection `{name}` needs `index = true`"
        )));
    }
    // 只认这几个键：拼错的 `fitler` 必须当场报错，不能悄悄变成没人读的字段。
    for pair in spec.clone().pairs::<String, Value>() {
        let (key, _) = pair?;
        if !matches!(key.as_str(), "from" | "filter" | "map" | "index") {
            return Err(PluginError::manifest(format!(
                "projection `{name}`: unknown field `{key}`"
            )));
        }
    }
    let index = sink.borrow().declarations.projections.len();
    let filter = match spec.raw_get::<Option<Function>>("filter")? {
        Some(function) => Some(required_registered(
            lua,
            sink,
            Value::Function(function),
            FnId::ProjectionFilter { projection: index },
        )?),
        None => None,
    };
    let map = match spec.raw_get::<Option<Function>>("map")? {
        Some(function) => required_registered(
            lua,
            sink,
            Value::Function(function),
            FnId::ProjectionMap { projection: index },
        )?,
        None => {
            return Err(PluginError::manifest(format!(
                "projection `{name}` needs `map = function ... end`"
            )));
        }
    };
    sink.borrow_mut()
        .declarations
        .projections
        .push(ProjectionDef {
            name: name.to_owned(),
            trait_id,
            filter,
            map,
        });
    Ok(())
}

fn declare_view(lua: &Lua, sink: &Sink, id: &str, spec: &Table) -> Result<(), PluginError> {
    let id = VersionedName::parse(id)?;
    let prefix = format!("view '{id}'");

    // 拼错的字段必须当场报错，不能悄悄变成没人读的键。
    for pair in spec.clone().pairs::<String, Value>() {
        let (key, _) = pair?;
        if !matches!(
            key.as_str(),
            "match" | "slot" | "density" | "label" | "render" | "doc"
        ) {
            return Err(PluginError::manifest(format!(
                "{prefix}: unknown field `{key}`"
            )));
        }
    }

    let match_spec = match opt_value(spec, "match")? {
        Some(Value::Table(table)) => parse_view_match(&id, &table)?,
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `match` must be a table, got `{}`",
                other.type_name()
            )));
        }
        None => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `match` must specify schema, projection or traits"
            )));
        }
    };

    let slot_text = opt_string(spec, "slot")?
        .ok_or_else(|| PluginError::manifest(format!("{prefix}: missing `slot`")))?;
    let slot = ViewSlot::parse(&slot_text).map_err(|error| with_view(&prefix, error))?;

    let density_values = match opt_value(spec, "density")? {
        Some(Value::Table(table)) => {
            table.sequence_values::<String>().collect::<mlua::Result<Vec<_>>>()?
        }
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `density` must be a list of chip/row/card/page, got `{}`",
                other.type_name()
            )));
        }
        None => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `density` must be a non-empty list of chip/row/card/page"
            )));
        }
    };
    if density_values.is_empty() {
        return Err(PluginError::manifest(format!(
            "{prefix}: `density` must be a non-empty list of chip/row/card/page"
        )));
    }
    let mut densities: Vec<ViewDensity> = Vec::new();
    for text in density_values {
        let density = ViewDensity::parse(&text).map_err(|error| with_view(&prefix, error))?;
        if !densities.contains(&density) {
            densities.push(density);
        }
    }

    let render = match opt_value(spec, "render")? {
        Some(Value::Function(_)) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: 'render' must be a declarative ui.* tree, not a function (use ui.when / ui.switch / ui.each)"
            )));
        }
        Some(Value::Table(table)) => {
            let value = crate::lua_value::take_any(Value::Table(table), "render")
                .map_err(|error| with_view(&prefix, error))?;
            check_render(&id.to_string(), &value)?;
            value
        }
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: 'render' must be a declarative ui.* tree, got `{}`",
                other.type_name()
            )));
        }
        None => {
            return Err(PluginError::manifest(format!("{prefix}: missing `render`")));
        }
    };

    let label = opt_string(spec, "label")?;
    let doc = opt_string(spec, "doc")?;
    let source = declaration_source(lua, sink, "view", &id.to_string())?;

    let mut collected = sink.borrow_mut();
    if collected.declarations.views.iter().any(|view| view.id == id) {
        return Err(PluginError::manifest(format!(
            "{prefix}: declared more than once"
        )));
    }
    collected.declarations.views.push(ViewDef {
        id,
        match_spec,
        slot,
        densities,
        label,
        render,
        doc,
        source,
    });
    Ok(())
}

fn with_view(prefix: &str, error: PluginError) -> PluginError {
    match error {
        PluginError::Manifest(message) => PluginError::manifest(format!("{prefix}: {message}")),
        other => other,
    }
}

fn parse_view_match(id: &VersionedName, table: &Table) -> Result<ViewMatch, PluginError> {
    let prefix = format!("view '{id}'");
    for pair in table.clone().pairs::<String, Value>() {
        let (key, _) = pair?;
        if !matches!(key.as_str(), "schema" | "projection" | "traits") {
            return Err(PluginError::manifest(format!(
                "{prefix}: `match` has unknown field `{key}`"
            )));
        }
    }
    let schema = opt_string(table, "schema")?
        .map(|text| VersionedName::parse(&text))
        .transpose()
        .map_err(|error| with_view(&prefix, error))?;
    let projection = opt_string(table, "projection")?;
    if let Some(name) = &projection {
        if SchemaId::parse(name).is_err() {
            return Err(PluginError::manifest(format!(
                "{prefix}: projection `{name}` must be namespace/name"
            )));
        }
    }
    let traits = string_list(table, "traits")?
        .iter()
        .map(|text| parse_trait(text))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| with_view(&prefix, error))?;
    if schema.is_none() && projection.is_none() && traits.is_empty() {
        return Err(PluginError::manifest(format!(
            "{prefix}: `match` must specify schema, projection or traits"
        )));
    }
    Ok(ViewMatch {
        schema,
        projection,
        traits,
    })
}

/// 切出 `keyword "id" { ... }` 的原文，供修订与 `synthesize` 使用。
fn declaration_source(
    lua: &Lua,
    sink: &Sink,
    keyword: &str,
    id: &str,
) -> Result<String, PluginError> {
    let collected = sink.borrow();
    let lines = &collected.lines;
    let needle = format!("{keyword} \"{id}\"");
    let anchor = lua
        .inspect_stack(1, |debug| debug.current_line())
        .flatten()
        .map(|line| line.saturating_sub(1))
        .unwrap_or_else(|| lines.len().saturating_sub(1));
    let start = (0..=anchor.min(lines.len().saturating_sub(1)))
        .rev()
        .find(|index| lines[*index].contains(&needle))
        .or_else(|| (0..lines.len()).find(|index| lines[*index].contains(&needle)))
        .ok_or_else(|| {
            PluginError::manifest(format!("{keyword} `{id}`: source span not found"))
        })?;
    let end = declaration_end(lines, start).ok_or_else(|| {
        PluginError::manifest(format!("{keyword} `{id}`: unbalanced braces in declaration"))
    })?;
    Ok(lines[start..=end].join("\n"))
}

/// 从声明起始行找到配对的 `}`，跳过字符串与注释。
fn declaration_end(lines: &[String], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut opened = false;
    let mut long_bracket: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut line_comment = false;
    for (offset, line) in lines[start..].iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut index = 0;
        while index < chars.len() {
            let current = chars[index];
            if let Some(level) = long_bracket {
                if current == ']' {
                    let mut cursor = index + 1;
                    let mut equals = 0;
                    while chars.get(cursor) == Some(&'=') {
                        equals += 1;
                        cursor += 1;
                    }
                    if equals == level && chars.get(cursor) == Some(&']') {
                        long_bracket = None;
                        index = cursor + 1;
                        continue;
                    }
                }
                index += 1;
                continue;
            }
            if line_comment {
                break;
            }
            if let Some(delimiter) = quote {
                if current == '\\' {
                    index += 2;
                    continue;
                }
                if current == delimiter {
                    quote = None;
                }
                index += 1;
                continue;
            }
            if current == '-' && chars.get(index + 1) == Some(&'-') {
                match long_bracket_open(&chars, index + 2) {
                    Some((level, next)) => {
                        long_bracket = Some(level);
                        index = next;
                    }
                    None => line_comment = true,
                }
                continue;
            }
            if current == '[' {
                if let Some((level, next)) = long_bracket_open(&chars, index) {
                    long_bracket = Some(level);
                    index = next;
                    continue;
                }
            }
            match current {
                '\'' | '"' => quote = Some(current),
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                    if opened && depth == 0 {
                        return Some(start + offset);
                    }
                }
                _ => {}
            }
            index += 1;
        }
        line_comment = false;
    }
    None
}

fn long_bracket_open(chars: &[char], from: usize) -> Option<(usize, usize)> {
    if chars.get(from) != Some(&'[') {
        return None;
    }
    let mut cursor = from + 1;
    let mut level = 0;
    while chars.get(cursor) == Some(&'=') {
        level += 1;
        cursor += 1;
    }
    (chars.get(cursor) == Some(&'[')).then_some((level, cursor + 1))
}

const GAP_TOKENS: &[&str] = &["xs", "sm", "md", "lg"];
const ALIGN_TOKENS: &[&str] = &["start", "center", "end", "stretch"];
const ROLE_TOKENS: &[&str] = &["title", "subtitle", "body", "caption", "code"];
const TONE_TOKENS: &[&str] = &["neutral", "accent", "ok", "warn", "danger"];
const KIND_TOKENS: &[&str] = &["primary", "secondary", "ghost", "danger"];
const DENSITY_TOKENS: &[&str] = &["chip", "row", "card", "page"];

fn check_render(id: &str, render: &CanonicalValue) -> Result<(), PluginError> {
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
        Some(other) => Err(render_error(
            id,
            path,
            format!("`{key}` must be a positive int, got {}", canonical_kind(other)),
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
            format!(
                "`{key}` must be one of {}, got `{text}`",
                allowed.join("/")
            ),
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
            check_fields(
                id,
                path,
                map,
                &["$node", "label", "icon", "kind", "on_tap"],
            )?;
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
                        format!("`max` must be a positive int, got {}", canonical_kind(other)),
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
            check_fields(id, path, map, &["$node", "ref", "density"])?;
            require_node(id, path, map, "ref")?;
            opt_token(id, path, map, "density", DENSITY_TOKENS)?;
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
                &[
                    "$node",
                    "projection",
                    "key_prefix",
                    "lens",
                    "item_density",
                ],
            )?;
            require_string(id, path, map, "projection")?;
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

fn register(lua: &Lua, sink: &Sink, id: FnId, value: Value) -> Result<(), PluginError> {
    let key = match value {
        Value::Function(function) => {
            let source = function_source(&function, &sink.borrow().lines)?;
            sink.borrow_mut().bodies.insert(id.clone(), source);
            lua.create_registry_value(function)?
        }
        Value::Table(table) => lua.create_registry_value(table)?,
        other => {
            return Err(PluginError::manifest(format!(
                "expected a function, got `{}`",
                other.type_name()
            )));
        }
    };
    if sink.borrow_mut().functions.insert(id, key).is_some() {
        return Err(PluginError::manifest("duplicate function id"));
    }
    Ok(())
}

/// 函数在文件里的原文。捕获了外层局部变量的函数拒绝：定义要能单独加载。
fn function_source(function: &mlua::Function, lines: &[String]) -> Result<String, PluginError> {
    let info = function.info();
    if info.num_upvalues > 0 {
        return Err(PluginError::manifest(
            "function captures a local from outside its definition; move the helper inside the function",
        ));
    }
    let start = info
        .line_defined
        .filter(|line| *line > 0)
        .ok_or_else(|| PluginError::manifest("function has no source location"))?;
    let end = info.last_line_defined.unwrap_or(start);
    if end < start || end > lines.len() {
        return Err(PluginError::manifest(
            "function source span is outside the file",
        ));
    }
    Ok(lines[start - 1..end].join("\n"))
}

fn required_registered(
    lua: &Lua,
    sink: &Sink,
    value: Value,
    id: FnId,
) -> Result<FnId, PluginError> {
    register(lua, sink, id.clone(), value)?;
    Ok(id)
}

fn required_function(
    lua: &Lua,
    sink: &Sink,
    table: &Table,
    key: &str,
    id: FnId,
) -> Result<FnId, PluginError> {
    match opt_value(table, key)? {
        Some(Value::Function(function)) => {
            required_registered(lua, sink, Value::Function(function), id)
        }
        Some(other) => Err(PluginError::manifest(format!(
            "`{key}` must be a function, got `{}`",
            other.type_name()
        ))),
        None => Err(PluginError::manifest(format!("missing `{key}` function"))),
    }
}

fn optional_function(
    lua: &Lua,
    sink: &Sink,
    table: &Table,
    key: &str,
    id: FnId,
) -> Result<Option<FnId>, PluginError> {
    match opt_value(table, key)? {
        Some(Value::Function(function)) => Ok(Some(required_registered(
            lua,
            sink,
            Value::Function(function),
            id,
        )?)),
        Some(Value::Table(value)) => Ok(Some(required_registered(
            lua,
            sink,
            Value::Table(value),
            id,
        )?)),
        Some(other) => Err(PluginError::manifest(format!(
            "`{key}` must be a function or a table, got `{}`",
            other.type_name()
        ))),
        None => Ok(None),
    }
}

fn opt_value(table: &Table, key: &str) -> Result<Option<Value>, PluginError> {
    Ok(table.raw_get::<Option<Value>>(key)?)
}

fn required_table(table: &Table, key: &str) -> Result<Table, PluginError> {
    match opt_value(table, key)? {
        Some(Value::Table(inner)) => Ok(inner),
        Some(other) => Err(PluginError::manifest(format!(
            "`{key}` must be a table, got `{}`",
            other.type_name()
        ))),
        None => Err(PluginError::manifest(format!("missing `{key}` table"))),
    }
}

fn table_map(table: &Table, key: &str) -> Result<BTreeMap<String, Table>, PluginError> {
    let mut out = BTreeMap::new();
    if let Some(value) = opt_value(table, key)? {
        let Value::Table(inner) = value else {
            return Err(PluginError::manifest(format!(
                "`{key}` must be a table, got `{}`",
                value.type_name()
            )));
        };
        for pair in inner.pairs::<String, Table>() {
            let (name, value) = pair?;
            out.insert(name, value);
        }
    }
    Ok(out)
}

fn string_map(table: &Table, key: &str) -> Result<BTreeMap<String, String>, PluginError> {
    let mut out = BTreeMap::new();
    if let Some(value) = opt_value(table, key)? {
        let Value::Table(inner) = value else {
            return Err(PluginError::manifest(format!(
                "`{key}` must be a table of strings, got `{}`",
                value.type_name()
            )));
        };
        for pair in inner.pairs::<String, String>() {
            let (name, value) = pair?;
            out.insert(name, value);
        }
    }
    Ok(out)
}

fn string_list(table: &Table, key: &str) -> Result<Vec<String>, PluginError> {
    let mut out = Vec::new();
    if let Some(value) = opt_value(table, key)? {
        let Value::Table(inner) = value else {
            return Err(PluginError::manifest(format!(
                "`{key}` must be a list of strings, got `{}`",
                value.type_name()
            )));
        };
        for item in inner.sequence_values::<String>() {
            out.push(item?);
        }
    }
    Ok(out)
}

fn strings_to_types(table: &Table) -> Result<BTreeMap<String, TypeSpec>, PluginError> {
    let mut out = BTreeMap::new();
    for pair in table.pairs::<String, String>() {
        let (name, value) = pair?;
        let spec = value
            .parse()
            .map_err(|err| PluginError::manifest(format!("field `{name}`: {err}")))?;
        out.insert(name, spec);
    }
    Ok(out)
}

fn opt_string(table: &Table, key: &str) -> Result<Option<String>, PluginError> {
    Ok(table.raw_get::<Option<String>>(key)?)
}

fn doc_of(table: &Table) -> Result<String, PluginError> {
    Ok(opt_string(table, "doc")?.unwrap_or_default())
}
