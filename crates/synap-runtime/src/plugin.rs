//! 插件元数据与解释器。
//!
//! `Plugin` 只保存源码和声明，是 `Send + Sync` 的；Lua 状态在 [`Interpreter`] 里，
//! 只属于一个线程。任务跨线程只携带 `CanonicalValue`，不携带 Lua 指针。

use std::cell::Cell;
use std::rc::Rc;

use mlua::{
    chunk::Compiler, IntoLuaMulti, Lua, LuaOptions, MultiValue, RegistryKey, StdLib, Table, Value,
    VmState,
};
use synap_core::{Block, CanonicalValue};

use crate::error::PluginError;
use crate::manifest::{self, Declarations, Parsed, ViewDef};
use crate::revision::{self, DefinitionRecord};
use crate::task::Budget;

mod bit;
mod date;
mod text;

/// 只接受 Lua 的数字和字符串本身，避免默认参数转换把数字串当整数或反过来。
fn integer(value: &Value, name: &str) -> mlua::Result<i64> {
    crate::lua_value::integral(value)
        .filter(|i| i.unsigned_abs() < crate::lua_value::MAX_SAFE_INT as u64)
        .ok_or_else(|| mlua::Error::runtime(format!("{name}: expected a safe integer")))
}

fn string<'a>(value: &'a Value, name: &str) -> mlua::Result<&'a mlua::LuaString> {
    match value {
        Value::String(s) => Ok(s),
        _ => Err(mlua::Error::runtime(format!("{name}: expected a string"))),
    }
}

pub(super) fn libraries(lua: &Lua) -> mlua::Result<[(&'static str, Table); 2]> {
    Ok([("date", date::library(lua)?), ("text", text::library(lua)?)])
}

/// 本运行时实现的宿主 API 版本。
pub const HOST_API: u32 = 1;

/// 标准库插件的 id，唯一可以声明 `std/` 名字的插件。
pub const STD_PLUGIN: &str = "std";

/// 沙箱限制。工作量由每次调用的 [`Budget`] 覆盖。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 装载声明时的工作量上限，单位见 [`Budget`]。
    pub instructions: u64,
    /// Lua 堆的上限。Luau 的值占 16 字节，旧 VM 占 8 字节，同样的数据最多约占两倍，
    /// 所以是原来 64 MiB 的两倍。
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            instructions: Budget::default().instructions,
            memory_bytes: 128 * 1024 * 1024,
        }
    }
}

/// 一次调用的工作量。
///
/// Luau 只在安全点（调用、返回、循环回边、模式匹配的每一步）交还控制权，不能按指令数。
/// 每个安全点记 1；不经过安全点的部分另记：原生函数按处理的数据每 KiB 记 1，
/// 长的直线代码在语法上分段计入。计数只取决于源码和输入，和墙钟、线程数无关。
/// 预算的数值和旧 VM 的指令数上限相同；多数写法的安全点比旧指令少，宿主用脚本补齐旧行为的
/// 地方（`#`、`..`、`^` 和部分标准库函数）每次记两到四个。
#[derive(Debug, Default)]
pub(crate) struct Meter {
    used: Cell<u64>,
    limit: Cell<u64>,
    exhausted: Cell<bool>,
    /// 堆长到这么多字节就整堆回收一次。
    collect_at: Cell<usize>,
    /// 取长度时还能检查多少个元素。
    inspections: Cell<u64>,
}

impl Meter {
    fn begin(&self, budget: Budget) {
        self.used.set(0);
        self.exhausted.set(false);
        self.limit.set(budget.instructions);
        self.inspections.set(FREE_INSPECTIONS);
    }

    fn spend(&self, units: u64) -> mlua::Result<()> {
        let used = self.used.get().saturating_add(units);
        self.used.set(used);
        if used > self.limit.get() {
            self.exhausted.set(true);
            return Err(mlua::Error::runtime("instruction limit exceeded"));
        }
        Ok(())
    }

    /// 回收整堆并定下次的水位。
    ///
    /// Luau 自带的回收步调参考墙钟，同样的输入有时撞上堆上限、有时不撞。所以关掉它，
    /// 只在安全点按已分配的字节数回收，内存是否超限就只取决于输入。
    fn collect(&self, lua: &Lua) -> mlua::Result<()> {
        lua.gc_collect()?;
        lua.gc_stop();
        let live = lua.used_memory();
        let room = Limits::default().memory_bytes.saturating_sub(live) / 2;
        self.collect_at.set(live + (live + GARBAGE_BYTES).min(room));
        Ok(())
    }

    fn safepoint(&self, lua: &Lua) -> mlua::Result<()> {
        self.spend(1)?;
        if lua.used_memory() >= self.collect_at.get() {
            self.collect(lua)?;
        }
        Ok(())
    }

    /// 表的正整数键不是恰好 1..n 时，返回第一个空位和它后面最近的键。
    ///
    /// 这样的表有不止一个合法长度，取到哪个由 VM 的数组布局决定。远在后面的键（拿年份当键）
    /// 进不了数组部分，长度仍是唯一的。
    ///
    /// 检查要走一遍整张表。对很大的表反复取长度时额度用完，就隔一段查一次，
    /// 总工作量因此和调用次数成正比，不随表长翻倍。
    fn gap(&self, table: &Table, length: u64) -> mlua::Result<Option<(u64, u64)>> {
        let credit = self.inspections.get() + INSPECTIONS_PER_LENGTH;
        if length > credit {
            self.inspections.set(credit);
            return Ok(None);
        }
        let (mut visited, mut count, mut last) = (0, 0, 0);
        table.for_each(|key: Value, _: bool| {
            visited += 1;
            if let Some(index) = list_index(&key) {
                count += 1;
                last = index.max(last);
            }
            Ok(())
        })?;
        self.inspections.set(credit.saturating_sub(visited));
        self.spend(visited >> 6)?;
        if last == count {
            return Ok(None);
        }
        let mut hole = 1;
        while table.raw_get::<Option<bool>>(hole)?.is_some() {
            hole += 1;
        }
        let mut next = u64::MAX;
        table.for_each(|key: Value, _: bool| {
            if let Some(index) = list_index(&key).filter(|index| *index > hole) {
                next = index.min(next);
            }
            Ok(())
        })?;
        Ok((next <= (4 * count).max(256)).then_some((hole, next)))
    }
}

fn list_index(key: &Value) -> Option<u64> {
    match key {
        Value::Integer(index) => u64::try_from(*index).ok().filter(|index| *index > 0),
        Value::Number(index) if *index >= 1.0 && index.fract() == 0.0 => Some(*index as u64),
        _ => None,
    }
}

const FREE_INSPECTIONS: u64 = 1 << 20;
const INSPECTIONS_PER_LENGTH: u64 = 64;

/// 小堆也至少攒这么多垃圾再回收。
const GARBAGE_BYTES: usize = 1 << 20;

/// 装载结束：丢掉只在声明期用的对象。
pub(crate) fn settle(lua: &Lua) -> mlua::Result<()> {
    match lua.app_data_ref::<Rc<Meter>>() {
        Some(meter) => meter.collect(lua),
        None => Ok(()),
    }
}

/// 宿主函数处理了 `bytes` 字节。它们不经过安全点，只能自己申报。
pub(crate) fn charge(lua: &Lua, bytes: usize) -> mlua::Result<()> {
    match lua.app_data_ref::<Rc<Meter>>() {
        Some(meter) => meter.spend(bytes as u64 >> 10),
        None => Ok(()),
    }
}

/// 插件能看到的全局名。没列出的一律移除：新版本多出来的库不会自己出现在沙箱里。
const GLOBALS: [&str; 22] = [
    "assert",
    "error",
    "getmetatable",
    "ipairs",
    "pairs",
    "pcall",
    "rawequal",
    "rawget",
    "rawlen",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "unpack",
    "xpcall",
    "bit32",
    "math",
    "string",
    "table",
    "utf8",
];

/// 库里不提供的函数：时钟播种的随机数、按哈希顺序的遍历、
/// 与平台布局有关的打包、字节码。
const WITHHELD: [(&str, &[&str]); 3] = [
    ("math", &["random", "randomseed", "noise"]),
    ("table", &["foreach", "foreachi"]),
    ("string", &["pack", "packsize", "unpack", "dump"]),
];

/// 静态分析器要看到的同一份能力：内建全局名，和其中被拿掉的 `库.函数`。
pub(crate) fn visible_builtins() -> (String, String) {
    let withheld = WITHHELD
        .iter()
        .flat_map(|(library, names)| names.iter().map(move |name| format!("{library}.{name}")))
        .collect::<Vec<_>>();
    (GLOBALS.join(" "), withheld.join(" "))
}

struct Sandbox {
    lua: Lua,
    env: Table,
    meter: Rc<Meter>,
    #[cfg(feature = "measure")]
    _counted: crate::measure::Counted,
}

impl Sandbox {
    fn new(limits: Limits) -> Result<Self, PluginError> {
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::BIT | StdLib::UTF8;
        let lua = Lua::new_with(libs, LuaOptions::new())?;
        lua.set_memory_limit(limits.memory_bytes)?;

        let meter = Rc::new(Meter::default());
        meter.begin(Budget {
            instructions: limits.instructions,
        });
        lua.set_app_data(meter.clone());
        {
            let meter = meter.clone();
            lua.set_interrupt(move |lua| meter.safepoint(lua).map(|()| VmState::Continue));
        }

        meter.collect(&lua)?;
        install_std(&lua, &meter)?;

        // 插件 chunk 的环境：读真实全局，写未知全局报错。
        let env = lua.create_table()?;
        let metatable = lua.create_table()?;
        metatable.raw_set("__index", lua.globals())?;
        // 锁住元表，不让 getmetatable(_G) 拿到真实全局表。
        metatable.raw_set("__metatable", false)?;
        metatable.raw_set(
            "__newindex",
            lua.create_function(
                |_, (_, key, _): (Table, Value, Value)| -> mlua::Result<()> {
                    let name = match key {
                        Value::String(text) => text
                            .to_str()
                            .map(|value| value.to_owned())
                            .unwrap_or_default(),
                        other => other.type_name().to_owned(),
                    };
                    Err(mlua::Error::RuntimeError(format!(
                        "plugin cannot assign global `{name}`"
                    )))
                },
            )?,
        )?;
        env.set_metatable(Some(metatable))?;
        env.raw_set("_G", env.clone())?;
        env.set_readonly(true);

        Ok(Self {
            lua,
            env,
            meter,
            #[cfg(feature = "measure")]
            _counted: crate::measure::Counted::new(),
        })
    }

    fn begin(&self, budget: Budget) {
        self.meter.begin(budget);
    }

    fn lua(&self) -> &Lua {
        &self.lua
    }

    fn environment(&self) -> Table {
        self.env.clone()
    }

    fn preempted(&self) -> bool {
        self.meter.exhausted.get()
    }
}

/// 装好标准库再冻结。插件执行任何代码之前，它能碰到的宿主表都已经只读。
fn install_std(lua: &Lua, meter: &Rc<Meter>) -> mlua::Result<()> {
    let globals = lua.globals();
    let host = lua.create_table()?;
    {
        let meter = meter.clone();
        host.raw_set(
            "exhausted",
            lua.create_function(move |_, ()| Ok(meter.exhausted.get()))?,
        )?;
    }
    host.raw_set(
        "charge",
        lua.create_function(|lua, bytes: f64| charge(lua, bytes as usize))?,
    )?;
    host.raw_set(
        "number_text",
        lua.create_function(|_, value: f64| Ok(crate::number::text(value)))?,
    )?;
    host.raw_set("number_parse", lua.create_function(number_parse)?)?;
    host.raw_set(
        "number_format",
        lua.create_function(|lua, (template, args): (mlua::LuaString, MultiValue)| {
            Ok(match crate::number::format(&template.as_bytes(), &args)? {
                Ok(text) => (Some(lua.create_string(text)?), None),
                Err(message) => (None, Some(message)),
            })
        })?,
    )?;
    host.raw_set(
        "plain_table",
        lua.create_function(|_, table: Table| {
            Ok(match table.metatable() {
                None => true,
                Some(meta) => {
                    meta.raw_get::<Value>("__iter")?.is_nil()
                        && meta.raw_get::<Value>("__call")?.is_nil()
                }
            })
        })?,
    )?;
    {
        let meter = meter.clone();
        host.raw_set(
            "measure",
            lua.create_function(move |_, table: Table| {
                let length = table.raw_len() as u64;
                Ok(match meter.gap(&table, length)? {
                    None => (Some(length), None, None),
                    Some((hole, next)) => (None, Some(hole), Some(next)),
                })
            })?,
        )?;
    }
    host.raw_set("find", lua.create_function(find_plain)?)?;
    // 脚本不带行号：原生函数报错时不会错指到沙箱内部的行。
    lua.load(include_str!("plugin/sandbox.lua"))
        .set_name("=sandbox")
        .set_compiler(Compiler::new().set_debug_level(0))
        .call::<()>(host)?;

    let kept = lua.create_table()?;
    for name in GLOBALS.into_iter().chain(crate::syntax::HELPERS) {
        kept.raw_set(name, globals.raw_get::<Value>(name)?)?;
    }
    kept.raw_set("_VERSION", "Luau")?;
    kept.raw_set("bit", bit::library(lua)?)?;
    // 全文分词是宿主提供的纯函数：没有 IO，结果确定，插件拿它建倒排投影。
    kept.raw_set(
        "tokenize",
        lua.create_function(|lua, text: String| {
            charge(lua, text.len())?;
            Ok(crate::search::tokenize(&text))
        })?,
    )?;

    globals.clear()?;
    for (library, names) in WITHHELD {
        let table: Table = kept.raw_get(library)?;
        for name in names {
            table.raw_set(*name, Value::Nil)?;
        }
    }
    for pair in kept.pairs::<String, Value>() {
        let (name, value) = pair?;
        if let Value::Table(table) = &value {
            table.set_readonly(true);
        }
        globals.raw_set(name, value)?;
    }
    Ok(())
}

/// `tonumber` 的文本部分。返回 `(值, 错误)`。
fn number_parse(
    _: &Lua,
    (value, base): (Value, Option<f64>),
) -> mlua::Result<(Option<f64>, Option<String>)> {
    let base = base.map_or(10, |base| base as i64);
    if !(2..=36).contains(&base) {
        return Ok((
            None,
            Some("bad argument #2 to 'tonumber' (base out of range)".to_owned()),
        ));
    }
    let text = match &value {
        Value::String(text) => text.as_bytes().to_vec(),
        Value::Integer(_) | Value::Number(_) => {
            let number = crate::lua_value::number(&value).unwrap_or_default();
            if base == 10 {
                return Ok((Some(number), None));
            }
            crate::number::text(number).into_bytes()
        }
        _ if base == 10 => return Ok((None, None)),
        other => {
            return Ok((
                None,
                Some(format!(
                    "bad argument #1 to 'tonumber' (string expected, got {})",
                    crate::number::kind(other)
                )),
            ));
        }
    };
    Ok((
        if base == 10 {
            crate::number::parse(&text)
        } else {
            crate::number::parse_radix(&text, base as u32)
        },
        None,
    ))
}

/// `string.find(s, needle, init, true)`。原生实现在最坏情况下是平方时间，
/// 而且中途不经过安全点。
fn find_plain(
    lua: &Lua,
    (text, needle, init): (mlua::LuaString, mlua::LuaString, f64),
) -> mlua::Result<(Option<usize>, Option<usize>)> {
    let text = text.as_bytes();
    let needle = needle.as_bytes();
    let start = if init < 0.0 {
        text.len().saturating_sub(-init as usize)
    } else {
        (init as usize).saturating_sub(1).min(text.len())
    };
    let found = memchr::memmem::find(&text[start..], &needle);
    charge(lua, found.unwrap_or(text.len() - start) + needle.len())?;
    Ok(match found {
        Some(at) => (Some(start + at + 1), Some(start + at + needle.len())),
        None => (None, None),
    })
}

/// 解释器调用的结果。
pub(crate) enum Invoked {
    Value(Value),
    Preempted,
}

/// 一个插件源码的元数据。没有 Lua 状态。
pub struct Plugin {
    id: String,
    api: u32,
    source: Vec<u8>,
    declarations: Declarations,
    records: Vec<DefinitionRecord>,
}

impl std::fmt::Debug for Plugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugin")
            .field("id", &self.id)
            .field("api", &self.api)
            .field("traits", &self.declarations.traits.len())
            .field("components", &self.declarations.components.len())
            .field("schemas", &self.declarations.schemas.len())
            .field("impls", &self.declarations.impls.len())
            .field("projections", &self.declarations.projections.len())
            .field("views", &self.declarations.views.len())
            .finish_non_exhaustive()
    }
}

impl Plugin {
    /// 解析插件源码，得到可跨线程的元数据。函数体不执行。
    pub fn load(source: &[u8]) -> Result<Self, PluginError> {
        let text = std::str::from_utf8(source).map_err(|_| PluginError::SourceNotUtf8)?;
        let sandbox = Sandbox::new(Limits::default())?;
        let parsed: Parsed = manifest::collect(sandbox.lua(), sandbox.environment(), text)?;
        let Some((id, api)) = parsed.declarations.plugin.clone() else {
            return Err(PluginError::MissingPlugin);
        };
        if api != HOST_API {
            return Err(PluginError::HostApi {
                plugin: id,
                found: api,
                host: HOST_API,
            });
        }
        let records =
            revision::from_declarations(&id, &parsed.declarations, &parsed.bodies, &parsed.strict)?;
        let plugin = Self {
            id,
            api,
            source: source.to_vec(),
            declarations: parsed.declarations,
            records,
        };
        plugin.validate_local()?;
        Ok(plugin)
    }

    /// 从创世约定的插件块解析。
    pub fn from_block(block: &Block) -> Result<Self, PluginError> {
        if block.header.schema_id.as_str() != "sys/plugin" || !block.header.schema_version.is_zero()
        {
            return Err(PluginError::manifest(
                "plugin block must use schema `sys/plugin` and schema_version = 0",
            ));
        }
        Self::load(&block.payload)
    }

    /// 插件 id。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 插件声明的宿主 API。
    pub const fn api(&self) -> u32 {
        self.api
    }

    /// 原始源码。
    pub fn source(&self) -> &[u8] {
        &self.source
    }

    pub(crate) fn declarations(&self) -> &Declarations {
        &self.declarations
    }

    /// 声明式视图。
    pub fn views(&self) -> &[ViewDef] {
        &self.declarations.views
    }

    /// 这个文件拆开后的定义，每条有自己的修订。
    pub(crate) fn records(&self) -> &[DefinitionRecord] {
        &self.records
    }

    fn validate_local(&self) -> Result<(), PluginError> {
        // `std/` 只属于标准库插件，`sys/` 只属于内核。其余命名空间先到先得，
        // 重名由加载时的隔离处理（后来的插件被停用，不会让库打不开）。
        let names = self
            .declarations
            .traits
            .iter()
            .map(|item| item.id.name().to_owned())
            .chain(
                self.declarations
                    .components
                    .iter()
                    .map(|item| item.id.name.to_string()),
            )
            .chain(
                self.declarations
                    .schemas
                    .iter()
                    .map(|item| item.id.name.to_string()),
            )
            .chain(
                self.declarations
                    .projections
                    .iter()
                    .map(|item| item.name.clone()),
            )
            .chain(
                self.declarations
                    .views
                    .iter()
                    .map(|item| item.id.name.to_string()),
            );
        for name in names {
            let namespace = name.split('/').next().unwrap_or_default();
            let reserved = match namespace {
                "sys" => true,
                "std" => self.id != STD_PLUGIN,
                _ => false,
            };
            if reserved {
                return Err(PluginError::manifest(format!(
                    "plugin `{}` cannot declare `{name}`: the `{namespace}/` namespace is reserved",
                    self.id
                )));
            }
        }
        let mut traits = std::collections::BTreeSet::new();
        for item in &self.declarations.traits {
            if !traits.insert(item.id.clone()) {
                return Err(duplicate(&self.id, "trait", item.id.to_string()));
            }
        }
        let mut components = std::collections::BTreeSet::new();
        for item in &self.declarations.components {
            if !components.insert(item.id.clone()) {
                return Err(duplicate(&self.id, "component", item.id.to_string()));
            }
        }
        let mut schemas = std::collections::BTreeSet::new();
        for item in &self.declarations.schemas {
            if !schemas.insert(item.id.clone()) {
                return Err(duplicate(&self.id, "schema", item.id.to_string()));
            }
        }
        let mut impls = std::collections::BTreeSet::new();
        for item in &self.declarations.impls {
            if !impls.insert((item.trait_id.clone(), item.schema.clone())) {
                return Err(duplicate(
                    &self.id,
                    "impl",
                    format!("{} for {}", item.trait_id, item.schema),
                ));
            }
        }
        let mut projections = std::collections::BTreeSet::new();
        for item in &self.declarations.projections {
            if !projections.insert(item.name.clone()) {
                return Err(duplicate(&self.id, "projection", item.name.clone()));
            }
        }
        let mut views = std::collections::BTreeSet::new();
        for item in &self.declarations.views {
            if !views.insert(item.id.clone()) {
                return Err(duplicate(&self.id, "view", item.id.to_string()));
            }
        }
        Ok(())
    }
}

fn duplicate(plugin: &str, kind: &'static str, name: String) -> PluginError {
    PluginError::Duplicate {
        plugin: plugin.to_owned(),
        kind,
        name,
    }
}

/// 一个插件源码在某一个线程里的 Lua 状态。
pub struct Interpreter {
    plugin_id: String,
    sandbox: Sandbox,
    functions: std::collections::BTreeMap<crate::fnid::FnId, RegistryKey>,
}

impl std::fmt::Debug for Interpreter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Interpreter")
            .field("plugin_id", &self.plugin_id)
            .field("functions", &self.functions.len())
            .finish_non_exhaustive()
    }
}

impl Interpreter {
    /// 在一个线程里加载插件。必须在该线程创建，不允许把 Lua 搬过来。
    pub fn load(plugin: &Plugin) -> Result<Self, PluginError> {
        let text = std::str::from_utf8(&plugin.source).map_err(|_| PluginError::SourceNotUtf8)?;
        let sandbox = Sandbox::new(Limits::default())?;
        let parsed = manifest::collect(sandbox.lua(), sandbox.environment(), text)?;
        if parsed
            .declarations
            .plugin
            .as_ref()
            .map(|(id, _)| id.as_str())
            != Some(plugin.id())
        {
            return Err(PluginError::manifest(
                "plugin source changed between parses",
            ));
        }
        Ok(Self {
            plugin_id: plugin.id().to_owned(),
            sandbox,
            functions: parsed.functions,
        })
    }

    /// 插件 id。
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub(crate) fn lua(&self) -> &Lua {
        self.sandbox.lua()
    }

    pub(crate) fn invoke(
        &self,
        function: &crate::fnid::FnId,
        args: impl IntoLuaMulti,
        budget: Budget,
    ) -> Result<Invoked, PluginError> {
        let key = self.functions.get(function).ok_or_else(|| {
            PluginError::manifest(format!(
                "plugin `{}` has no function {function:?}",
                self.plugin_id
            ))
        })?;
        self.sandbox.begin(budget);
        let lua = self.sandbox.lua();
        let function = lua.registry_value::<mlua::Function>(key)?;
        match function.call::<Value>(args) {
            Ok(value) => Ok(Invoked::Value(value)),
            Err(error) => {
                if self.sandbox.preempted() {
                    Ok(Invoked::Preempted)
                } else {
                    Err(PluginError::Lua(error))
                }
            }
        }
    }

    pub(crate) fn invoke_multi(
        &self,
        function: &crate::fnid::FnId,
        args: impl IntoLuaMulti,
        budget: Budget,
    ) -> Result<MultiValue, PluginError> {
        let key = self.functions.get(function).ok_or_else(|| {
            PluginError::manifest(format!(
                "plugin `{}` has no function {function:?}",
                self.plugin_id
            ))
        })?;
        self.sandbox.begin(budget);
        let lua = self.sandbox.lua();
        let function = lua.registry_value::<mlua::Function>(key)?;
        match function.call::<MultiValue>(args) {
            Ok(values) => Ok(values),
            Err(error) => {
                if self.sandbox.preempted() {
                    Err(PluginError::Preempted)
                } else {
                    Err(PluginError::Lua(error))
                }
            }
        }
    }
}

/// 把 `CanonicalValue` 的映射推成 Lua 表，供调用方构造参数。
pub(crate) fn push_args(lua: &Lua, args: &CanonicalValue) -> Result<Table, PluginError> {
    match crate::lua_value::push(lua, args)? {
        Value::Table(table) => Ok(table),
        Value::Nil => Ok(lua.create_table()?),
        _ => Err(PluginError::manifest("arguments must be a map")),
    }
}

#[cfg(test)]
mod tests {
    use synap_core::CanonicalValue;

    use super::Plugin;
    use crate::{Registry, VersionedName};

    fn plugin(id: &str) -> Plugin {
        let source = format!(
            r#"
plugin "{id}" {{ api = 1 }}
schema "{id}/item" {{
  fields = {{ n = "i64" }},
  args = {{ n = "i64" }},
  construct = function(a) return {{ n = a.n }} end,
}}
"#
        );
        Plugin::load(source.as_bytes()).unwrap()
    }

    fn construct(registry: &Registry, id: &str) -> Result<CanonicalValue, crate::PluginError> {
        let schema = VersionedName::parse(&format!("{id}/item@1")).unwrap();
        let args = CanonicalValue::Map([("n".to_owned(), CanonicalValue::Int(1))].into());
        registry.construct(&schema, &args)
    }

    #[test]
    fn a_failed_interpreter_fails_only_the_calls_that_need_it() {
        // 定义已经校验过，只有解释状态建不起来。
        let mut broken = plugin("test.broken");
        broken.source = b"error('no interpreter')".to_vec();
        let registry = Registry::from_plugins(vec![broken, plugin("test.fine")]).unwrap();

        assert_eq!(registry.schemas().count(), 2, "查定义不受影响");
        for _ in 0..2 {
            // 第二次仍是同一个错误：失败没有留下半成品。
            let error = construct(&registry, "test.broken").unwrap_err();
            assert!(error.to_string().contains("no interpreter"), "{error}");
        }
        construct(&registry, "test.fine").unwrap();
    }
}
