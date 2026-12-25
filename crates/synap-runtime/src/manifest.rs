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
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use mlua::{Function, Lua, RegistryKey, Table, Value};
use synap_core::{CanonicalValue, SchemaId, TraitId};

use crate::error::PluginError;
use crate::fnid::FnId;
use crate::types::{parse_trait, TypeSpec, VersionedName};
use crate::view_validate::check_render;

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
    /// 组件自带的 Trait 实现：`Trait -> (extract/方法名 -> 函数)`。
    pub behaviors: BTreeMap<TraitId, BTreeMap<String, FnId>>,
    /// 构造纯函数。
    pub construct: FnId,
    /// 小版本迁移。
    pub upgrade: Option<FnId>,
    /// 文档。
    pub doc: String,
}

/// 构造入口的发现元数据：声明“基于此新建”的菜单与来源参数绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructEntry {
    /// 入口显示名，非空。
    pub label: String,
    /// 接收来源引用的构造参数名，类型必须是 `ref` 或 `ref?`。
    pub subject: String,
    /// 可预填来源文本的构造参数名，类型必须是 `text` 或 `text?`。
    pub prefill: Option<String>,
    /// 来源实体必须具备的 Trait。
    pub requires: Option<TraitId>,
    /// 新实体显式提供的 Trait（例如托管能力）。
    pub provides: Option<TraitId>,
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
    /// 可选的构造入口声明。
    pub entry: Option<ConstructEntry>,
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

/// 投影聚合。目前只有按完整逻辑键求和。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aggregate {
    /// 每份贡献是一个有符号整数。组内仍有贡献时覆盖值为 `{ count, sum }`。
    Sum,
}

/// 一条投影声明。实体源的 `from` 是一个或一组 Trait，组合源读取上游投影。
#[derive(Debug)]
pub struct ProjectionDef {
    /// 投影名，形如 `namespace/name`。
    pub name: String,
    /// 数据源能力。命中其中任意一个 Trait 的实体都进这条投影；派生源为空。
    pub traits: Vec<TraitId>,
    /// 上游投影名（`from = { projection = "..." }`）。
    pub upstream: Option<String>,
    /// 等值连接右侧投影与两侧匹配的前导键分量数（`on`）。
    pub join: Option<(String, usize)>,
    /// 映射后按完整（逻辑键元组，覆盖值）去重。
    pub distinct: bool,
    /// 按完整逻辑键把映射出的有符号整数累加。
    /// 每个非空组只留一行 `{ count, sum }`，和 `distinct` 互斥。
    pub aggregate: Option<Aggregate>,
    /// 是否作为可读索引暴露给查询与目录；`false` 是插件内部流。
    pub index: bool,
    /// 先过滤，可选。
    pub filter: Option<FnId>,
    /// 产出一行（0～1）的 key 与 value。和 `flat_map` 二选一。
    pub map: Option<FnId>,
    /// 产出多行（0～N）的 key 与 value。和 `map` 二选一。
    pub flat_map: Option<FnId>,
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
                PluginError::manifest(format!("unknown density `{text}`; use chip/row/card/page"))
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
                    let schema: String =
                        spec.raw_get::<Option<String>>("schema")?.ok_or_else(|| {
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
    // nil 删除表项；开放映射内的显式空值必须能通过 Lua 往返。
    synap.set("null", Value::NULL)?;
    synap.set("patch", lua.create_function(crate::lua_value::patch_map)?)?;
    synap.set("segments", lua.create_function(crate::search::segments)?)?;
    synap.set(
        "frequencies",
        lua.create_function(crate::search::frequencies)?,
    )?;
    for (name, library) in crate::plugin::libraries(lua)? {
        synap.set(name, read_only(lua, library, "synap library is read-only")?)?;
    }
    synap.set("api", crate::HOST_API)?;
    globals.set("synap", read_only(lua, synap, "`synap` is read-only")?)?;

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
  local view = rawget(_G, "__synap_view")
  if view then
    error("view '" .. view .. "': " .. message, 0)
  end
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

-- 报错要带上具体值：gap = 16 与 tone = #ff0000 这样作者/模型才能原地改正。
local function value_of(value)
  local kind = type(value)
  if kind == "string" or kind == "number" or kind == "boolean" then
    return "`" .. tostring(value) .. "`"
  end
  return kind_of(value)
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
    fail(what .. " must be one of " .. table.concat(names, "/") .. ", got " .. value_of(value))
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
    local max_lines = want_int(picked.max_lines, "ui.text: max_lines")
    if max_lines < 1 then
      fail("ui.text: max_lines must be >= 1, got " .. tostring(max_lines))
    end
    fields.max_lines = max_lines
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

-- 打开动作只交引用；页面密度由实体页决定，别收下一个宿主无处接收的字段。
api.open = function(ref, opts)
  options("ui.open", opts, {})
  return node("open", { ref = want_node(ref, "ui.open: ref") })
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
  local projection = want_string(picked.projection, "ui.container: projection")
  if projection == "" then
    fail("ui.container: projection must not be empty")
  end
  local fields = { projection = projection }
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

-- 拼错的组件名（如 ui.raw_box）当场报错，而不是返回 nil 后在调用处炸掉。
setmetatable(api, {
  __index = function(_, name)
    fail("unknown ui component `" .. tostring(name) .. "`")
  end,
})

return api
"#;

fn install_ui(lua: &Lua, globals: &Table) -> mlua::Result<()> {
    // UI_CONSTRUCTORS 是多语句块，直接加载为函数调用，避免 Chunk::eval 先走
    // to_expression() 触发一次无谓的 Lua 语法错误。
    let api: Table = lua
        .load(UI_CONSTRUCTORS)
        .set_name("ui")
        .into_function()?
        .call(())?;
    globals.set(
        "ui",
        read_only(lua, api, "`ui` is read-only during declaration")?,
    )
}

// 代理本身不存键：即使覆盖已有函数也必须经过 __newindex。
fn read_only(lua: &Lua, api: Table, message: &'static str) -> mlua::Result<Table> {
    let deny = lua.create_function(move |_, _: (Table, Value, Value)| -> mlua::Result<()> {
        Err(mlua::Error::runtime(message))
    })?;
    let proxy = lua.create_table()?;
    let metatable = lua.create_table()?;
    metatable.raw_set("__index", api)?;
    metatable.raw_set("__newindex", deny)?;
    metatable.raw_set("__metatable", false)?;
    proxy.set_metatable(Some(metatable))?;
    Ok(proxy)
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
    let is_view = name == "view";
    globals.set(
        name,
        lua.create_function(move |lua, id: String| {
            if is_view {
                // 第二个闭包拿到 spec 前，Lua 会先求值 `render = ui.*(...)`。
                // 让 `ui.*` 的构造期报错也能带上视图身份。
                lua.globals().raw_set("__synap_view", id.as_str())?;
            }
            let sink = sink.clone();
            lua.create_function(move |lua, spec: Table| {
                let result = declare(lua, &sink, &id, &spec);
                if is_view {
                    lua.globals().raw_set("__synap_view", Value::Nil)?;
                }
                result.map_err(PluginError::into_lua)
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
    let (traits, behaviors) = parse_component_impl(lua, sink, &id, index, spec)?;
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
            behaviors,
            construct,
            upgrade,
            doc: doc_of(spec)?,
        });
    Ok(())
}

type ComponentImpl = (Vec<TraitId>, BTreeMap<TraitId, BTreeMap<String, FnId>>);

fn parse_component_impl(
    lua: &Lua,
    sink: &Sink,
    component: &VersionedName,
    index: usize,
    spec: &Table,
) -> Result<ComponentImpl, PluginError> {
    let Some(value) = opt_value(spec, "impl")? else {
        return Ok((Vec::new(), BTreeMap::new()));
    };
    let Value::Table(table) = value else {
        return Err(PluginError::manifest(format!(
            "component `{component}`: `impl` must be a table, got `{}`",
            value.type_name()
        )));
    };
    let mut ordinary: BTreeMap<i64, TraitId> = BTreeMap::new();
    let mut keyed: BTreeMap<TraitId, Table> = BTreeMap::new();
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, value) = pair?;
        match key {
            Value::Integer(position) => {
                let Value::String(text) = value else {
                    return Err(PluginError::manifest(format!(
                        "component `{component}`: `impl` entry `{position}` must be a trait string, got `{}`",
                        value.type_name()
                    )));
                };
                let trait_id = parse_trait(&text.to_str()?)?;
                ordinary.insert(crate::lua_value::lua_to_i64(position), trait_id);
            }
            Value::String(text) => {
                let trait_id = parse_trait(&text.to_str()?)?;
                let Value::Table(behavior) = value else {
                    return Err(PluginError::manifest(format!(
                        "component `{component}`: `impl` `{trait_id}` must be a table of functions, got `{}`",
                        value.type_name()
                    )));
                };
                if keyed.insert(trait_id.clone(), behavior).is_some() {
                    return Err(PluginError::manifest(format!(
                        "component `{component}`: trait `{trait_id}` declared more than once in `impl`"
                    )));
                }
            }
            other => {
                return Err(PluginError::manifest(format!(
                    "component `{component}`: `impl` has malformed key `{}`",
                    other.type_name()
                )));
            }
        }
    }
    for (offset, position) in ordinary.keys().enumerate() {
        if *position != offset as i64 + 1 {
            return Err(PluginError::manifest(format!(
                "component `{component}`: `impl` array entries must be a contiguous list"
            )));
        }
    }
    let mut traits = Vec::new();
    let mut seen = BTreeSet::new();
    for trait_id in ordinary.values().chain(keyed.keys()) {
        if !seen.insert(trait_id.clone()) {
            return Err(PluginError::manifest(format!(
                "component `{component}`: trait `{trait_id}` declared more than once in `impl`"
            )));
        }
        traits.push(trait_id.clone());
    }
    let mut behaviors = BTreeMap::new();
    for (trait_id, behavior) in keyed {
        let mut functions = BTreeMap::new();
        for pair in behavior.clone().pairs::<Value, Value>() {
            let (key, value) = pair?;
            let Value::String(name) = key else {
                return Err(PluginError::manifest(format!(
                    "component `{component}`: `impl` `{trait_id}` has a non-string method key"
                )));
            };
            let name = name.to_str()?.to_owned();
            if name.is_empty() {
                return Err(PluginError::manifest(format!(
                    "component `{component}`: `impl` `{trait_id}` has an empty method name"
                )));
            }
            let Value::Function(function) = value else {
                return Err(PluginError::manifest(format!(
                    "component `{component}`: `impl` `{trait_id}` `{name}` must be a function, got `{}`",
                    value.type_name()
                )));
            };
            let id = if name == "extract" {
                FnId::ComponentBehaviorExtract {
                    component: index,
                    trait_id: trait_id.clone(),
                }
            } else {
                FnId::ComponentBehaviorMethod {
                    component: index,
                    trait_id: trait_id.clone(),
                    method: name.clone(),
                }
            };
            register(lua, sink, id.clone(), Value::Function(function))?;
            functions.insert(name, id);
        }
        if !functions.contains_key("extract") {
            return Err(PluginError::manifest(format!(
                "component `{component}`: `impl` `{trait_id}` needs `extract`"
            )));
        }
        behaviors.insert(trait_id, functions);
    }
    Ok((traits, behaviors))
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
    let entry = parse_construct_entry(&id, spec, construct_args.as_ref())?;
    sink.borrow_mut().declarations.schemas.push(SchemaDef {
        id,
        compose,
        fields,
        merge,
        delegates,
        construct,
        construct_args,
        entry,
        actions,
        upgrade,
        on_delete_conflict,
        doc: doc_of(spec)?,
    });
    Ok(())
}

fn parse_construct_entry(
    schema: &VersionedName,
    spec: &Table,
    args: Option<&BTreeMap<String, TypeSpec>>,
) -> Result<Option<ConstructEntry>, PluginError> {
    let Some(value) = opt_value(spec, "entry")? else {
        return Ok(None);
    };
    let Value::Table(table) = value else {
        return Err(PluginError::manifest(format!(
            "schema `{schema}`: `entry` must be a table, got `{}`",
            value.type_name()
        )));
    };
    for pair in table.clone().pairs::<String, Value>() {
        let (key, _) = pair?;
        if !matches!(
            key.as_str(),
            "label" | "subject" | "prefill" | "requires" | "provides"
        ) {
            return Err(PluginError::manifest(format!(
                "schema `{schema}`: entry has unknown field `{key}`"
            )));
        }
    }
    let label = entry_string(schema, &table, "label")?
        .ok_or_else(|| PluginError::manifest(format!("schema `{schema}`: entry needs `label`")))?;
    if label.trim().is_empty() {
        return Err(PluginError::manifest(format!(
            "schema `{schema}`: entry `label` must not be blank"
        )));
    }
    let args = args.ok_or_else(|| {
        PluginError::manifest(format!(
            "schema `{schema}`: `entry` needs explicit constructor `args`"
        ))
    })?;
    let subject = entry_string(schema, &table, "subject")?.ok_or_else(|| {
        PluginError::manifest(format!("schema `{schema}`: entry needs `subject`"))
    })?;
    match args.get(&subject) {
        Some(TypeSpec::Ref) => {}
        Some(TypeSpec::Optional(inner)) if matches!(inner.as_ref(), TypeSpec::Ref) => {}
        Some(_) => {
            return Err(PluginError::manifest(format!(
                "schema `{schema}`: entry `subject` `{subject}` must be a `ref` or `ref?` argument"
            )));
        }
        None => {
            return Err(PluginError::manifest(format!(
                "schema `{schema}`: entry `subject` `{subject}` must name an argument in `args`"
            )));
        }
    }
    let prefill = entry_string(schema, &table, "prefill")?;
    if let Some(name) = &prefill {
        match args.get(name) {
            Some(TypeSpec::Text) => {}
            Some(TypeSpec::Optional(inner)) if matches!(inner.as_ref(), TypeSpec::Text) => {}
            Some(_) => {
                return Err(PluginError::manifest(format!(
                    "schema `{schema}`: entry `prefill` `{name}` must be a `text` or `text?` argument"
                )));
            }
            None => {
                return Err(PluginError::manifest(format!(
                    "schema `{schema}`: entry `prefill` `{name}` must name an argument in `args`"
                )));
            }
        }
    }
    let requires = match entry_string(schema, &table, "requires")? {
        None => None,
        Some(text) => Some(parse_trait(&text).map_err(|error| match error {
            PluginError::Manifest(message) => {
                PluginError::manifest(format!("schema `{schema}`: entry `requires`: {message}"))
            }
            other => other,
        })?),
    };
    let provides = match entry_string(schema, &table, "provides")? {
        None => None,
        Some(text) => Some(parse_trait(&text).map_err(|error| match error {
            PluginError::Manifest(message) => {
                PluginError::manifest(format!("schema `{schema}`: entry `provides`: {message}"))
            }
            other => other,
        })?),
    };
    Ok(Some(ConstructEntry {
        label,
        subject,
        prefill,
        requires,
        provides,
    }))
}

fn entry_string(
    schema: &VersionedName,
    table: &Table,
    key: &str,
) -> Result<Option<String>, PluginError> {
    match opt_value(table, key)? {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.to_str()?.to_owned())),
        Some(other) => Err(PluginError::manifest(format!(
            "schema `{schema}`: entry `{key}` must be a string, got `{}`",
            other.type_name()
        ))),
    }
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
    let prefix = format!("projection `{name}`");
    // 只认这几个键：拼错的 `fitler` 必须当场报错，不能悄悄变成没人读的字段。
    for pair in spec.clone().pairs::<String, Value>() {
        let (key, _) = pair?;
        if !matches!(
            key.as_str(),
            "from" | "filter" | "map" | "flat_map" | "index" | "join" | "distinct" | "aggregate"
        ) {
            return Err(PluginError::manifest(format!(
                "{prefix}: unknown field `{key}`"
            )));
        }
    }
    let (traits, upstream) = match opt_value(spec, "from")? {
        Some(Value::String(text)) => (vec![parse_trait(&text.to_str()?)?], None),
        Some(Value::Table(list)) => parse_projection_from(&prefix, &list)?,
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `from` must be a trait id or an array of them, or `from = {{ projection = \"<namespace/name>\" }}`, got `{}`",
                other.type_name()
            )));
        }
        None => {
            return Err(PluginError::manifest(format!(
                "{prefix} needs `from = \"<trait@major>\"` or `from = {{ ... }}` (or `from = {{ projection = \"<namespace/name>\" }}`)"
            )));
        }
    };
    let join = match opt_value(spec, "join")? {
        None => None,
        Some(_) if upstream.is_none() => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `join` is only allowed with an upstream projection source"
            )));
        }
        Some(Value::Table(table)) => Some(parse_projection_join(&prefix, &table)?),
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `join` must be a table, got `{}`",
                other.type_name()
            )));
        }
    };
    let distinct = match opt_value(spec, "distinct")? {
        None => false,
        Some(Value::Boolean(value)) => value,
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `distinct` must be a boolean, got `{}`",
                other.type_name()
            )));
        }
    };
    let aggregate = parse_aggregate(&prefix, spec)?;
    if distinct && aggregate.is_some() {
        return Err(PluginError::manifest(format!(
            "{prefix}: `aggregate` cannot be combined with `distinct`"
        )));
    }
    let index = match opt_value(spec, "index")? {
        Some(Value::Boolean(value)) => value,
        Some(other) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `index` must be a boolean, got `{}`",
                other.type_name()
            )));
        }
        None => {
            return Err(PluginError::manifest(format!(
                "{prefix} needs `index = true` or `index = false`"
            )));
        }
    };
    let projection_index = sink.borrow().declarations.projections.len();
    let filter = match spec.raw_get::<Option<Function>>("filter")? {
        Some(function) => Some(required_registered(
            lua,
            sink,
            Value::Function(function),
            FnId::ProjectionFilter {
                projection: projection_index,
            },
        )?),
        None => None,
    };
    // `map` 产出 0～1 行，`flat_map` 产出 0～N 行；一条投影必须且只能选一个。
    let (map, flat_map) = match (opt_value(spec, "map")?, opt_value(spec, "flat_map")?) {
        (Some(_), Some(_)) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `map` and `flat_map` are mutually exclusive"
            )));
        }
        (Some(Value::Function(function)), None) => (
            Some(required_registered(
                lua,
                sink,
                Value::Function(function),
                FnId::ProjectionMap {
                    projection: projection_index,
                },
            )?),
            None,
        ),
        (None, Some(Value::Function(function))) => (
            None,
            Some(required_registered(
                lua,
                sink,
                Value::Function(function),
                FnId::ProjectionFlatMap {
                    projection: projection_index,
                },
            )?),
        ),
        (None, None) => {
            return Err(PluginError::manifest(format!(
                "{prefix} needs exactly one of `map = function ... end` / `flat_map = function ... end`"
            )));
        }
        (Some(other), _) | (_, Some(other)) => {
            return Err(PluginError::manifest(format!(
                "{prefix}: `map` / `flat_map` must be a function, got `{}`",
                other.type_name()
            )));
        }
    };
    sink.borrow_mut()
        .declarations
        .projections
        .push(ProjectionDef {
            name: name.to_owned(),
            traits,
            upstream,
            join,
            distinct,
            aggregate,
            index,
            filter,
            map,
            flat_map,
        });
    Ok(())
}

fn parse_aggregate(prefix: &str, spec: &Table) -> Result<Option<Aggregate>, PluginError> {
    match opt_value(spec, "aggregate")? {
        None => Ok(None),
        Some(Value::String(text)) => match text.to_str()?.as_ref() {
            "sum" => Ok(Some(Aggregate::Sum)),
            other => Err(PluginError::manifest(format!(
                "{prefix}: `aggregate` must be \"sum\", got `{other}`"
            ))),
        },
        Some(other) => Err(PluginError::manifest(format!(
            "{prefix}: `aggregate` must be \"sum\", got `{}`",
            other.type_name()
        ))),
    }
}

/// 解析投影的 `from`：Trait 数组或 `{ projection = "ns/name" }`。
///
/// 表键必须严格：数组键是 1..=n 连续整数，描述表只认 `projection`，
/// 两者混用、空洞、额外键或非字符串条目都当场报错。
fn parse_projection_from(
    prefix: &str,
    table: &Table,
) -> Result<(Vec<TraitId>, Option<String>), PluginError> {
    let mut array = BTreeMap::new();
    let mut projection = None;
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        match key {
            Value::String(field) if field.as_bytes().as_ref() == b"projection" => {
                projection = Some(value);
            }
            Value::String(field) => {
                return Err(PluginError::manifest(format!(
                    "{prefix}: `from` has unknown field `{}`",
                    field.to_str()?
                )));
            }
            other => {
                let index = projection_position(&other).ok_or_else(|| PluginError::manifest(format!(
                    "{prefix}: `from` has malformed key `{}`; expected a contiguous array or `projection`",
                    other.type_name()
                )))?;
                array.insert(index, value);
            }
        }
    }
    if let Some(value) = projection {
        if !array.is_empty() {
            return Err(PluginError::manifest(format!(
                "{prefix}: `from` cannot mix array entries with `projection`"
            )));
        }
        return Ok((
            Vec::new(),
            Some(projection_name(prefix, "from.projection", &value)?),
        ));
    }
    if array.is_empty() {
        return Err(PluginError::manifest(format!(
            "{prefix}: `from` must list at least one trait"
        )));
    }
    if array.last_key_value().map(|(i, _)| *i) != Some(array.len()) {
        return Err(PluginError::manifest(format!(
            "{prefix}: `from` array entries must be a contiguous list starting at 1"
        )));
    }
    let mut traits = Vec::with_capacity(array.len());
    for value in array.into_values() {
        let text = match value {
            Value::String(text) => text,
            other => {
                return Err(PluginError::manifest(format!(
                    "{prefix}: `from` trait entries must be strings, got `{}`",
                    other.type_name()
                )));
            }
        };
        let trait_id = parse_trait(&text.to_str()?)?;
        // 去重但保留作者写的顺序：`from` 的顺序决定短名冲突时的优先级。
        if !traits.contains(&trait_id) {
            traits.push(trait_id);
        }
    }
    Ok((traits, None))
}

/// 解析连接声明：只认 `projection` 与必填的正整数 `on`。
fn parse_projection_join(prefix: &str, table: &Table) -> Result<(String, usize), PluginError> {
    let mut projection = None;
    let mut on = None;
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let text = match key {
            Value::String(text) => text,
            other => {
                return Err(PluginError::manifest(format!(
                    "{prefix}: `join` has malformed key `{}`; expected `projection` and `on`",
                    other.type_name()
                )));
            }
        };
        match text.to_str()?.as_ref() {
            "projection" => projection = Some(value),
            "on" => on = Some(value),
            other => {
                return Err(PluginError::manifest(format!(
                    "{prefix}: `join` has unknown field `{other}`"
                )));
            }
        }
    }
    let projection = projection.ok_or_else(|| {
        PluginError::manifest(format!(
            "{prefix}: `join` needs `projection = \"<namespace/name>\"`"
        ))
    })?;
    let projection = projection_name(prefix, "join.projection", &projection)?;
    let on = on.ok_or_else(|| {
        PluginError::manifest(format!("{prefix}: `join` needs `on = <positive integer>`"))
    })?;
    let on = projection_position(&on).ok_or_else(|| {
        PluginError::manifest(format!(
            "{prefix}: `join.on` must be a positive integer fitting u32"
        ))
    })?;
    Ok((projection, on))
}

fn projection_name(prefix: &str, field: &str, value: &Value) -> Result<String, PluginError> {
    let Value::String(text) = value else {
        return Err(PluginError::manifest(format!(
            "{prefix}: `{field}` must be a string, got `{}`",
            value.type_name()
        )));
    };
    let name = text.to_str()?.to_owned();
    if SchemaId::parse(&name).is_err() {
        return Err(PluginError::manifest(format!(
            "{prefix}: `{field}` `{name}` must be namespace/name"
        )));
    }
    Ok(name)
}

/// Lua 数组从 1 起；定义块中连接宽度按 u32 编码。拒绝字符串和布尔的隐式转换。
fn projection_position(value: &Value) -> Option<usize> {
    let index = match value {
        Value::Integer(n) => u32::try_from(*n).ok()?,
        Value::Number(n) if n.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(n) => {
            *n as u32
        }
        _ => return None,
    };
    (index > 0).then_some(index as usize)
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
        Some(Value::Table(table)) => table
            .sequence_values::<String>()
            .collect::<mlua::Result<Vec<_>>>()?,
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
    if collected
        .declarations
        .views
        .iter()
        .any(|view| view.id == id)
    {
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
        .ok_or_else(|| PluginError::manifest(format!("{keyword} `{id}`: source span not found")))?;
    let end = declaration_end(lines, start).ok_or_else(|| {
        PluginError::manifest(format!(
            "{keyword} `{id}`: unbalanced braces in declaration"
        ))
    })?;
    Ok(lines[start..=end].join("\n"))
}

/// 从声明起始行找到配对的 `}`，跳过字符串与注释。
fn declaration_end(lines: &[String], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (line, _, token) in lua_tokens(&lines[start..]) {
        match token {
            "{" => depth += 1,
            "}" => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(start + line);
                }
            }
            _ => {}
        }
    }
    None
}

/// Lua 已经解析过语法。这里只定位源码里的标识符和分隔符，保留行号与字节位置。
fn lua_tokens(lines: &[String]) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut line = 0;
    let mut column = 0;
    let mut long = None;
    let mut quote = None;
    std::iter::from_fn(move || loop {
        let text = lines.get(line)?;
        let bytes = text.as_bytes();
        let Some(&ch) = bytes.get(column) else {
            line += 1;
            column = 0;
            continue;
        };
        let start = column;
        column += 1;
        if let Some(level) = long {
            if ch == b']' && bracket_level(bytes, start, b']') == Some(level) {
                column += level + 1;
                long = None;
            }
            continue;
        }
        if let Some(delimiter) = quote {
            if ch == b'\\' {
                column += 1;
            } else if ch == delimiter {
                quote = None;
            }
            continue;
        }
        if ch == b'-' && bytes.get(column) == Some(&b'-') {
            column += 1;
            long = bracket_level(bytes, column, b'[');
            column = long.map_or(bytes.len(), |level| column + level + 2);
            continue;
        }
        if ch == b'[' {
            if let Some(level) = bracket_level(bytes, start, b'[') {
                long = Some(level);
                column += level + 1;
                continue;
            }
        }
        if matches!(ch, b'\'' | b'"') {
            quote = Some(ch);
            continue;
        }
        if ch.is_ascii_whitespace() {
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == b'_' || !ch.is_ascii() {
            while bytes
                .get(column)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || !b.is_ascii())
            {
                column += 1;
            }
        }
        return Some((line, start, &text[start..column]));
    })
}

fn bracket_level(bytes: &[u8], start: usize, bracket: u8) -> Option<usize> {
    if bytes.get(start) != Some(&bracket) {
        return None;
    }
    let mut cursor = start + 1;
    while bytes.get(cursor) == Some(&b'=') {
        cursor += 1;
    }
    (bytes.get(cursor) == Some(&bracket)).then_some(cursor - start - 1)
}

fn register(lua: &Lua, sink: &Sink, id: FnId, value: Value) -> Result<(), PluginError> {
    let key = match value {
        Value::Function(function) => {
            let source = function_source(&function, &id, &sink.borrow().lines)?;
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
fn function_source(
    function: &mlua::Function,
    id: &FnId,
    lines: &[String],
) -> Result<String, PluginError> {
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
    let span = &lines[start - 1..end];
    // LuaJIT 只给行号。一个声明可以把 from、filter、map、index 全写在同一行。
    // 只保存这个槽位的函数；已独占行的函数保留原字节，避免已有定义平白换修订。
    let (field, indent) = match id {
        FnId::ComponentConstruct { .. } | FnId::SchemaConstruct { .. } => ("construct", 2),
        FnId::ComponentUpgrade { .. } | FnId::SchemaUpgrade { .. } => ("upgrade", 2),
        FnId::ComponentBehaviorExtract { .. } => ("extract", 6),
        FnId::ComponentBehaviorMethod { method, .. } => (method.as_str(), 6),
        FnId::SchemaAction { action, .. } => (action.as_str(), 4),
        FnId::ImplExtract { .. } => ("extract", 2),
        FnId::ImplMethod { method, .. } => (method.as_str(), 2),
        FnId::ProjectionFilter { .. } => ("filter", 2),
        FnId::ProjectionMap { .. } => ("map", 2),
        FnId::ProjectionFlatMap { .. } => ("flat_map", 2),
    };
    let mut prev = ["", ""];
    let mut depth = 0usize;
    let mut open = None;
    let mut found = None;
    for (line, column, token) in lua_tokens(span) {
        match token {
            "function" => {
                if depth == 0 && line == 0 && prev == [field, "="] {
                    open = Some(column);
                }
                depth += 1;
            }
            "if" | "do" => depth += 1,
            "end" if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(first) = open.take().filter(|_| line + 1 == span.len()) {
                        if found.replace((first, column + token.len())).is_some() {
                            return Err(PluginError::manifest(format!(
                                "separate `{field}` functions on line {start} onto different lines"
                            )));
                        }
                    }
                }
            }
            _ => {}
        }
        prev = [prev[1], token];
    }
    let Some((first, last)) = found else {
        return Ok(span.join("\n"));
    };
    let prefix = span[0][..first].trim();
    let suffix = span[span.len() - 1][last..].trim();
    if prefix.strip_prefix(field) == Some(" =") && matches!(suffix, "" | ",") {
        return Ok(span.join("\n"));
    }
    let mut isolated = format!("{:indent$}{field} = ", "");
    for (i, part) in span.iter().enumerate() {
        if i != 0 {
            isolated.push('\n');
        }
        let begin = if i == 0 { first } else { 0 };
        let end = if i + 1 == span.len() {
            last
        } else {
            part.len()
        };
        isolated.push_str(&part[begin..end]);
    }
    isolated.push(',');
    Ok(isolated)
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

#[cfg(test)]
mod projection_syntax_tests {
    use super::{Aggregate, ProjectionDef};
    use crate::error::PluginError;
    use crate::plugin::Plugin;

    fn load(body: &str) -> Result<Plugin, PluginError> {
        let source = format!(
            "plugin \"test.proj\" {{ api = 1 }}\nprojection \"test.proj/p\" {{\n{body}\n}}\n"
        );
        Plugin::load(source.as_bytes())
    }

    fn declaration(plugin: &Plugin) -> &ProjectionDef {
        plugin
            .declarations()
            .projections
            .first()
            .expect("projection declaration")
    }

    #[test]
    fn original_entity_projection_keeps_defaults() {
        let plugin = load(
            r#"from = { "std/Checkable@1", "std/Titled@1" },
map = function(t) return { t.id }, { id = t.id } end,
index = true,"#,
        )
        .expect("old syntax loads");
        let def = declaration(&plugin);
        assert_eq!(def.name, "test.proj/p");
        assert_eq!(def.traits.len(), 2);
        assert_eq!(def.traits[0].to_string(), "std/Checkable@1");
        assert_eq!(def.traits[1].to_string(), "std/Titled@1");
        assert!(def.upstream.is_none());
        assert!(def.join.is_none());
        assert!(!def.distinct);
        assert!(def.aggregate.is_none());
        assert!(def.index);
    }

    #[test]
    fn composed_projection_reads_upstream_join_and_distinct() {
        let plugin = load(
            r#"from = { projection = "test.proj/up" },
join = { projection = "test.proj/right", on = 2 },
distinct = true,
map = function(t) return t.left.key, t.left.value end,
index = false,"#,
        )
        .expect("composition syntax loads");
        let def = declaration(&plugin);
        assert!(def.traits.is_empty());
        assert_eq!(def.upstream.as_deref(), Some("test.proj/up"));
        assert_eq!(
            def.join
                .as_ref()
                .map(|(projection, on)| (projection.as_str(), *on)),
            Some(("test.proj/right", 2))
        );
        assert!(def.distinct);
        assert!(def.aggregate.is_none());
        assert!(!def.index);
    }

    #[test]
    fn malformed_projection_declarations_are_rejected() {
        const TRAIT: &str = r#""std/Checkable@1""#;
        const ROWS: &str = r#"{ projection = "test.proj/up" }"#;
        for (from, extra, expected) in [
            (
                TRAIT,
                r#"join = { projection = "test.proj/right", on = 1 }"#,
                "only allowed with an upstream",
            ),
            (r#"{ "std/Checkable@1", extra = "x" }"#, "", "unknown field"),
            (
                r#"{ [1] = "std/Checkable@1", [3] = "std/Titled@1" }"#,
                "",
                "contiguous",
            ),
            (r#"{ [0] = "std/Checkable@1" }"#, "", "malformed key"),
            (r#"{ [1.5] = "std/Checkable@1" }"#, "", "malformed key"),
            (r#"{ "std/Checkable@1", 2 }"#, "", "must be strings"),
            ("{}", "", "at least one trait"),
            (
                r#"{ projection = "test.proj/up", extra = true }"#,
                "",
                "unknown field",
            ),
            (
                r#"{ projection = "test.proj/up", "std/Checkable@1" }"#,
                "",
                "cannot mix",
            ),
            ("{ projection = 42 }", "", "must be a string"),
            (r#"{ projection = "nope" }"#, "", "namespace/name"),
            (ROWS, "join = { on = 1 }", "needs `projection"),
            (
                ROWS,
                r#"join = { projection = "test.proj/right" }"#,
                "needs `on",
            ),
            (
                ROWS,
                r#"join = { "test.proj/right", on = 1 }"#,
                "malformed key",
            ),
            (
                ROWS,
                r#"join = { projection = "test.proj/right", on = 1, extra = true }"#,
                "unknown field",
            ),
            (TRAIT, r#"distinct = "true""#, "must be a boolean"),
            (TRAIT, "distinct = 1", "must be a boolean"),
            (TRAIT, r#"aggregate = "mean""#, "must be \"sum\""),
            (TRAIT, "aggregate = true", "must be \"sum\""),
            (
                TRAIT,
                r#"aggregate = "sum", distinct = true"#,
                "cannot be combined with `distinct`",
            ),
        ] {
            let body = format!(
                "from = {from}, map = function(t) return t.key, t.value end, index = true, {extra}"
            );
            let error = load(&body).expect_err("invalid projection").to_string();
            assert!(error.contains(expected), "{body}: {error}");
        }
        for on in ["0", "-1", "1.5", "4294967296", "\"1\"", "true"] {
            let body = format!(
                r#"from = {ROWS}, join = {{ projection = "test.proj/right", on = {on} }}, map = function(t) return t.left.key, t.left.value end, index = true"#
            );
            let error = load(&body).expect_err("bad width").to_string();
            assert!(error.contains("positive integer"), "{on}: {error}");
        }
        for index in ["", "index = 1", "index = \"true\""] {
            let body =
                format!("from = {TRAIT}, map = function(t) return t.key, t.value end, {index}");
            let error = load(&body).expect_err("bad visibility").to_string();
            assert!(error.contains("index"), "{index}: {error}");
        }
    }

    #[test]
    fn sum_aggregate_names_the_only_supported_fold() {
        let plugin = load(
            r#"from = "std/Checkable@1",
aggregate = "sum",
map = function(t) return { t.id }, 1 end,
index = true,"#,
        )
        .expect("sum syntax loads");
        let def = declaration(&plugin);
        assert_eq!(def.aggregate, Some(Aggregate::Sum));
        assert!(!def.distinct);
        assert!(def.index);
    }
}
