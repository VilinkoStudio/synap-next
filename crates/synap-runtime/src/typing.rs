//! 静态检查的 Synap 一侧：从一份定义元数据和待检查的源码得出 Luau 类型环境，
//! 把源码改写成分析器能按上下文推断的样子，再把诊断映射回原文。
//!
//! Luau 判断表达式和数据形状；身份、版本、引用是否存在在这里判断。两边都不执行插件。
//!
//! 作者不用写注解：每条声明的关键字在虚拟源码里换成一个只属于它的函数，签名由
//! `from`、`schema`、`args` 等推出，回调参数因此从上下文得到类型。字段说不准就给
//! `unknown` 并报告边界，不猜。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde_json::Value as Json;

use crate::engine::{SYS_BACKLINKS, SYS_TIMELINE};
use crate::error::PluginError;
use crate::manifest::{capture_message, ViewDensity, ViewSlot};
use crate::syntax::{Declaration, Edit, Expr, HostCall, Kind, Mode, OffsetMap, Span, Syntax};
use crate::types::{parse_trait, TypeSpec, VersionedName};

/// 运行时内置的 Luau 版本。静态分析器必须是同一版，否则两边认识的语法不同。
pub const LUAU_VERSION: &str = "0.748";

const MAX_MESSAGE_CHARS: usize = 600;

/// 宿主类型和宿主函数。随运行时版本固定，与库无关。
const HOST: &str = include_str!("typing/host.d.luau");

/// 诊断的轻重。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// 要改了才能通过。
    Error,
    /// 检查到此为止的边界：这部分没有被检查，不代表写错。
    Warning,
}

/// 一条诊断。行列从 1 开始，列按 Unicode 字符计，都指向原文。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    /// 起始行。
    pub line: usize,
    /// 起始列。
    pub column: usize,
    /// 结束行。
    pub end_line: usize,
    /// 结束列（不含）。
    pub end_column: usize,
    /// 轻重。
    pub severity: Severity,
    /// 原因。
    pub message: String,
}

impl Finding {
    /// 与更靠里的 `inner` 是同一句话。
    fn repeats(&self, inner: &Self) -> bool {
        let start = |item: &Self| (item.line, item.column);
        let end = |item: &Self| (item.end_line, item.end_column);
        self.message == inner.message
            && start(self) <= start(inner)
            && end(inner) <= end(self)
            && (start(self), end(self)) != (start(inner), end(inner))
    }
}

/// 一次静态检查：元数据、源码和要交给分析器的内容。
#[derive(Debug)]
pub struct SourceCheck {
    syntax: Syntax,
    environment: String,
    passes: Vec<Pass>,
    findings: Vec<Finding>,
    /// 虚拟源码里的名字 -> 作者写的名字。
    aliases: Vec<(String, String)>,
}

/// 交给分析器的一份虚拟源码。同一个文件里可以同时有严格和非严格的声明，所以最多两份。
#[derive(Debug)]
struct Pass {
    strict: bool,
    source: String,
    map: OffsetMap,
}

impl SourceCheck {
    /// 准备一次检查。`metadata` 是 `describe` 对某一份根（main 或一份草稿）的结果。
    pub fn new(source: &str, metadata: &Json) -> Result<Self, PluginError> {
        let mut library = Library::parse(metadata)?;
        let syntax = match Syntax::parse(source) {
            Ok(syntax) => syntax,
            Err(error) => {
                let finding = Finding {
                    line: error.line,
                    column: error.column,
                    end_line: error.line,
                    end_column: error.column + 1,
                    severity: Severity::Error,
                    message: format!("syntax error: {}", error.message),
                };
                return Ok(Self {
                    syntax: Syntax::default(),
                    environment: library.environment(&Names::new(&library)),
                    passes: Vec::new(),
                    findings: vec![finding],
                    aliases: Vec::new(),
                });
            }
        };

        let mut findings = Findings {
            syntax: &syntax,
            items: Vec::new(),
        };
        let owner = plugin_id(&syntax, &mut findings);
        library.replace(owner.as_deref());
        // 先收齐本地声明，再生成类型：声明的先后不影响能不能认出来。
        for item in &syntax.declarations {
            library.declare(item, &mut findings);
        }
        let names = Names::new(&library);
        let mut environment = library.environment(&names);
        let mut writer = Signatures {
            library: &library,
            names: &names,
            findings: &mut findings,
            out: &mut environment,
        };
        let mut edits = Vec::new();
        let mut aliases = Vec::new();
        for (index, item) in syntax.declarations.iter().enumerate() {
            if let Some(signature) = writer.declaration(item) {
                let name = format!("__synap_d{index}");
                let _ = writeln!(
                    writer.out,
                    "declare function {name}(id: string): (spec: {signature}) -> ()"
                );
                edits.push(Edit::replace(item.keyword_span.clone(), name.clone()));
                aliases.push((name, item.keyword.clone()));
            }
            writer.captures(item);
        }
        for (index, call) in syntax.host_calls.iter().enumerate() {
            if let Some(signature) = writer.host_call(call) {
                let name = format!("__synap_c{index}");
                let _ = writeln!(writer.out, "declare function {name}{signature}");
                edits.push(Edit::replace(call.callee.clone(), name.clone()));
                aliases.push((name, format!("ui.{}", call.name)));
            }
        }
        // `__synap_d1` 不能先吃掉 `__synap_d12` 的前半截。
        aliases.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));

        let nonstrict = |index| !syntax.is_strict(Some(index));
        let modes: &[bool] = match syntax.mode {
            Some(Mode::Nocheck) => {
                findings.warn(
                    &(0..0),
                    "`--!nocheck` turns type checking off; only names and references were checked",
                );
                &[]
            }
            Some(Mode::Strict) if (0..syntax.declarations.len()).any(nonstrict) => &[true, false],
            Some(Mode::Strict) => &[true],
            _ => &[false],
        };
        let passes = modes
            .iter()
            .map(|strict| {
                let (source, map) = syntax.analyzable(edits.clone());
                Pass {
                    strict: *strict,
                    source,
                    map,
                }
            })
            .collect();
        let findings = findings.items;
        Ok(Self {
            syntax,
            environment,
            passes,
            findings,
            aliases,
        })
    }

    /// 完整的类型环境（Luau 声明文件），连同待检查源码里的本地声明。
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// 交给 `synap-luau-check` 标准输入的内容。`None` 表示没有需要分析器判断的部分。
    pub fn request(&self) -> Option<Vec<u8>> {
        if self.passes.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        let mut frame = |kind: &str, argument: &str, body: &str| {
            out.extend(format!("{kind} {argument} {}\n", body.len()).into_bytes());
            out.extend_from_slice(body.as_bytes());
            out.push(b'\n');
        };
        let (allowed, withheld) = crate::plugin::visible_builtins();
        frame("allow", "-", &allowed);
        frame("withhold", "-", &withheld);
        frame("definitions", "-", &self.environment);
        for pass in &self.passes {
            frame(
                "check",
                if pass.strict { "strict" } else { "nonstrict" },
                &pass.source,
            );
        }
        Some(out)
    }

    /// 合并分析器的输出，得到按位置排好的全部诊断。
    pub fn finish(mut self, output: &str) -> Result<Vec<Finding>, PluginError> {
        let broken = || PluginError::manifest("the analyzer returned incomplete output");
        let mut done = self.passes.is_empty();
        for line in output.lines().filter(|line| !line.trim().is_empty()) {
            let item: Json = serde_json::from_str(line).map_err(|_| broken())?;
            if item["done"] == true {
                done = true;
                continue;
            }
            let number = |key: &str| item[key].as_u64().map(|value| value as usize);
            let (Some(check), Some(message)) = (number("check"), item["message"].as_str()) else {
                return Err(broken());
            };
            let pass = self.passes.get(check).ok_or_else(broken)?;
            let at = |line: &str, column: &str| {
                let line = number(line)?;
                let start = match line.checked_sub(1) {
                    None => 0,
                    Some(before) => pass.source.match_indices('\n').nth(before)?.0 + 1,
                };
                Some(pass.map.source(start + number(column)?))
            };
            let start = at("line", "column").ok_or_else(broken)?;
            let end = at("end_line", "end_column").ok_or_else(broken)?.max(start);
            if self.checked_strictly(start) != pass.strict {
                continue;
            }
            let mut message = one_line(message);
            for (name, written) in &self.aliases {
                message = message.replace(name.as_str(), written);
            }
            self.findings.push(locate(
                &self.syntax,
                &(start..end),
                Severity::Error,
                message,
            ));
        }
        if !done {
            return Err(broken());
        }
        self.findings.sort();
        self.findings.dedup();
        // 分析器会对同一个原因先报里层、再报包住它的表达式。只留最里层。
        let all = self.findings.clone();
        self.findings
            .retain(|outer| !all.iter().any(|inner| outer.repeats(inner)));
        Ok(self.findings)
    }

    /// 这个位置归哪一遍检查。
    fn checked_strictly(&self, at: usize) -> bool {
        let inside = self
            .syntax
            .declarations
            .iter()
            .position(|item| item.top_level && item.span.contains(&at));
        self.syntax.is_strict(inside)
    }
}

/// 一条诊断占一行，太长的类型说明截断。
fn one_line(message: &str) -> String {
    let words = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = words.trim_end_matches(';');
    match text.char_indices().nth(MAX_MESSAGE_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn locate(syntax: &Syntax, span: &Span, severity: Severity, message: String) -> Finding {
    let (line, column) = syntax.position(span.start);
    let (end_line, end_column) = syntax.position(span.end);
    Finding {
        line,
        column,
        end_line,
        end_column,
        severity,
        message,
    }
}

struct Findings<'s> {
    syntax: &'s Syntax,
    items: Vec<Finding>,
}

impl Findings<'_> {
    fn error(&mut self, span: &Span, message: impl Into<String>) {
        self.items
            .push(locate(self.syntax, span, Severity::Error, message.into()));
    }

    fn warn(&mut self, span: &Span, message: impl Into<String>) {
        self.items
            .push(locate(self.syntax, span, Severity::Warning, message.into()));
    }
}

/// `plugin "id"` 里的 id。
fn plugin_id(syntax: &Syntax, findings: &mut Findings<'_>) -> Option<String> {
    let mut found = syntax
        .declarations
        .iter()
        .filter(|item| item.keyword == "plugin");
    let Some(item) = found.next() else {
        findings.error(&(0..0), "the file needs `plugin \"<id>\" { api = 1 }`");
        return None;
    };
    if let Some(extra) = found.next() {
        findings.error(&extra.span, "a file declares exactly one `plugin`");
    }
    match text(&item.id) {
        Some(id) if item.top_level => Some(id.to_owned()),
        _ => {
            findings.warn(
                &item.id.span,
                "the plugin id cannot be read without running the file; definitions it already has in the library are kept",
            );
            None
        }
    }
}

fn text(expr: &Expr) -> Option<&str> {
    match &expr.inner().kind {
        Kind::Str(text) => Some(text),
        _ => None,
    }
}

/// 表字面量里全部字段都能静态读出时，按名字列出。
fn entries(expr: &Expr) -> Option<Vec<(&str, &Expr)>> {
    let Kind::Table(fields) = &expr.inner().kind else {
        return None;
    };
    fields
        .iter()
        .map(|field| Some((field.name.as_deref()?, &field.value)))
        .collect()
}

/// 某个字段：没写、写了、或说不准（表不是字面量、有计算键）。
enum Lookup<'e> {
    Absent,
    Present(&'e Expr),
    Dynamic,
}

fn lookup<'e>(spec: &'e Expr, name: &str) -> Lookup<'e> {
    let Kind::Table(fields) = &spec.inner().kind else {
        return Lookup::Dynamic;
    };
    match spec.field(|key| key == name) {
        Some(value) => Lookup::Present(value),
        None if fields.iter().any(|field| field.computed)
            || fields
                .iter()
                .any(|field| field.name.as_deref() == Some(name)) =>
        {
            Lookup::Dynamic
        }
        None => Lookup::Absent,
    }
}

// ---- 定义目录 ----------------------------------------------------------------

type Fields = BTreeMap<String, TypeSpec>;

/// `None` 的形状说不准：声明是动态拼出来的。
#[derive(Debug)]
struct Owned<T> {
    plugin: String,
    shape: Option<T>,
}

#[derive(Debug, Default)]
struct TraitShape {
    read: Fields,
    write: BTreeMap<String, Fields>,
}

#[derive(Debug, Default)]
struct SchemaShape {
    /// 组件名与是否可选。
    compose: Vec<(String, bool)>,
    fields: Fields,
    /// 有显式构造器时的参数。
    args: Option<Fields>,
}

/// 一份根上的全部定义，加上待检查源码里的声明。只在一次检查内存在，不跨草稿复用。
#[derive(Debug, Default)]
struct Library {
    root: String,
    traits: BTreeMap<String, Owned<TraitShape>>,
    components: BTreeMap<String, Owned<Fields>>,
    schemas: BTreeMap<String, Owned<SchemaShape>>,
    /// 投影的覆盖值是否是 `aggregate = "sum"` 的合计。
    projections: BTreeMap<String, Owned<bool>>,
    /// 源码里还有哪几种声明的 id 读不出来。它们可能正是别处引用的那一条。
    unreadable: BTreeSet<String>,
}

impl Library {
    fn parse(metadata: &Json) -> Result<Self, PluginError> {
        let broken = |what: &str| {
            PluginError::manifest(format!(
                "the node's `describe` result has an unexpected shape ({what}); is it the same version?"
            ))
        };
        let rows = |key: &str| metadata[key].as_array().ok_or_else(|| broken(key));
        let word = |row: &Json, key: &str| {
            row[key]
                .as_str()
                .map(ToOwned::to_owned)
                .ok_or_else(|| broken(key))
        };
        let fields = |value: &Json| -> Result<Fields, PluginError> {
            value
                .as_object()
                .ok_or_else(|| broken("field types"))?
                .iter()
                .map(|(name, spec)| {
                    let spec = spec.as_str().ok_or_else(|| broken("field types"))?;
                    Ok((name.clone(), spec.parse()?))
                })
                .collect()
        };
        let mut out = Self {
            root: match metadata["root"].as_str() {
                Some(root) => format!("draft `{}`", root.trim_start_matches("draft/")),
                None => "main".to_owned(),
            },
            ..Self::default()
        };
        for row in rows("traits")? {
            let mut shape = TraitShape {
                read: fields(&row["read"])?,
                write: BTreeMap::new(),
            };
            for (name, method) in row["write"].as_object().ok_or_else(|| broken("write"))? {
                shape.write.insert(name.clone(), fields(&method["args"])?);
            }
            out.traits.insert(
                word(row, "id")?,
                Owned {
                    plugin: word(row, "plugin")?,
                    shape: Some(shape),
                },
            );
        }
        for row in rows("components")? {
            out.components.insert(
                word(row, "id")?,
                Owned {
                    plugin: word(row, "plugin")?,
                    shape: Some(fields(&row["fields"])?),
                },
            );
        }
        for row in rows("schemas")? {
            let mut shape = SchemaShape {
                fields: fields(&row["fields"])?,
                ..SchemaShape::default()
            };
            let parts = row["components"]
                .as_object()
                .ok_or_else(|| broken("components"))?;
            for part in parts.values() {
                let optional = part["optional"]
                    .as_bool()
                    .ok_or_else(|| broken("optional"))?;
                shape.compose.push((word(part, "component")?, optional));
            }
            if !row["construct"].is_null() {
                shape.args = Some(fields(&row["construct"]["args"])?);
            }
            out.schemas.insert(
                word(row, "id")?,
                Owned {
                    plugin: word(row, "plugin")?,
                    shape: Some(shape),
                },
            );
        }
        for row in rows("projections")? {
            let name = word(row, "name")?;
            // 系统投影只能由视图读，不能当另一个投影的上游。
            if matches!(name.as_str(), SYS_TIMELINE | SYS_BACKLINKS) {
                continue;
            }
            out.projections.insert(
                name,
                Owned {
                    plugin: word(row, "plugin")?,
                    shape: Some(row["aggregate"] == "sum"),
                },
            );
        }
        Ok(out)
    }

    /// 重装一个插件会整体替换它的定义，所以库里属于它的旧定义不参与检查。
    fn replace(&mut self, owner: Option<&str>) {
        let Some(owner) = owner else { return };
        self.traits.retain(|_, item| item.plugin != owner);
        self.components.retain(|_, item| item.plugin != owner);
        self.schemas.retain(|_, item| item.plugin != owner);
        self.projections.retain(|_, item| item.plugin != owner);
    }

    fn declare(&mut self, item: &Declaration, findings: &mut Findings<'_>) {
        if matches!(item.keyword.as_str(), "plugin" | "impl" | "view") {
            return;
        }
        let Some(id) = text(&item.id).filter(|_| item.top_level) else {
            self.unreadable.insert(item.keyword.clone());
            findings.warn(
                &item.id.span,
                format!(
                    "this `{}` is not a plain top-level declaration, so its id and fields cannot be read without running the file; nothing about it was checked",
                    item.keyword
                ),
            );
            return;
        };
        let spec = &item.spec;
        let mut reader = Reader { findings };
        let id = match item.keyword.as_str() {
            "trait" => parse_trait(id).map(|id| id.to_string()),
            "component" => VersionedName::parse(id).map(|id| id.to_string()),
            "schema" => VersionedName::parse_decl(id).map(|id| id.to_string()),
            _ => synap_core::SchemaId::parse(id)
                .map(|id| id.to_string())
                .map_err(|_| PluginError::manifest(format!("`{id}` must be namespace/name"))),
        };
        let id = match id {
            Ok(id) => id,
            Err(error) => return reader.findings.error(&item.id.span, plain(&error)),
        };
        let literal = matches!(spec.inner().kind, Kind::Table(_));
        if !literal {
            reader.findings.warn(
                &spec.span,
                format!(
                    "the table of this `{}` is not written in place, so only its id was checked",
                    item.keyword
                ),
            );
        }
        let taken = match item.keyword.as_str() {
            "trait" => {
                let shape = literal.then(|| reader.trait_shape(spec)).flatten();
                own(&mut self.traits, &id, shape)
            }
            "component" => {
                let shape = literal
                    .then(|| reader.fields(lookup(spec, "fields"), spec, "fields"))
                    .flatten();
                own(&mut self.components, &id, shape)
            }
            "schema" => {
                let shape = literal.then(|| reader.schema_shape(spec)).flatten();
                own(&mut self.schemas, &id, shape)
            }
            _ => {
                let sum = match lookup(spec, "aggregate") {
                    Lookup::Absent => Some(false),
                    Lookup::Present(value) => text(value).map(|text| text == "sum"),
                    Lookup::Dynamic => None,
                };
                own(&mut self.projections, &id, sum)
            }
        };
        if let Some(plugin) = taken {
            let message = if plugin == LOCAL {
                format!("{} `{id}` is declared twice in this file", item.keyword)
            } else {
                format!(
                    "{} `{id}` already belongs to plugin `{plugin}`",
                    item.keyword
                )
            };
            findings.error(&item.id.span, message);
        }
    }

    // ---- 类型环境 ----

    /// 宿主类型，加上每条定义的具名类型。
    fn environment(&self, names: &Names) -> String {
        let mut out = format!(
            "-- Synap type environment (Luau {LUAU_VERSION}), derived from {} and the checked file.\n\
             -- Generated on demand; never stored in a vault.\n{HOST}",
            self.root
        );
        let union = |words: Vec<&str>| {
            words
                .iter()
                .map(|word| format!("\"{word}\""))
                .collect::<Vec<_>>()
                .join(" | ")
        };
        let _ = writeln!(
            out,
            "export type ViewSlot = {}\nexport type Density = {}",
            union(ViewSlot::ALL.iter().map(|slot| slot.as_str()).collect()),
            union(ViewDensity::ALL.iter().map(|item| item.as_str()).collect()),
        );
        for (id, item) in &self.traits {
            let _ = writeln!(
                out,
                "\n-- trait {id}\nexport type {} = {}",
                names.get(Read, id),
                item.shape
                    .as_ref()
                    .map_or_else(unknown_shape, |shape| given(&shape.read)),
            );
            for (method, args) in item.shape.iter().flat_map(|shape| &shape.write) {
                let _ = writeln!(
                    out,
                    "export type {} = {}",
                    names.get(Args, &method_id(id, method)),
                    given(args)
                );
            }
        }
        for (id, item) in &self.components {
            let _ = writeln!(
                out,
                "\n-- component {id}\nexport type {} = {}",
                names.get(Part, id),
                item.shape.as_ref().map_or_else(unknown_shape, given),
            );
        }
        for (id, item) in &self.schemas {
            let _ = writeln!(
                out,
                "\n-- schema {id}\nexport type {} = {}",
                names.get(Record, id),
                self.record(item)
                    .map_or_else(unknown_shape, |fields| given(&fields)),
            );
            if let Some(args) = item.shape.as_ref().and_then(|shape| shape.args.as_ref()) {
                let _ = writeln!(out, "export type {} = {}", names.get(Args, id), given(args));
            }
        }
        for (name, ids) in &names.clashes {
            let _ = writeln!(
                out,
                "\n-- `{name}` is not defined: {} share that spelling. Use the numbered names above.",
                ids.join(", ")
            );
        }
        out.push('\n');
        out
    }

    /// 一条实体的平坦记录：必需组件与自有字段照原样，可选组件的字段都可能缺席。
    fn record(&self, item: &Owned<SchemaShape>) -> Option<Fields> {
        let shape = item.shape.as_ref()?;
        let mut out = shape.fields.clone();
        for (component, optional) in &shape.compose {
            // 引用了不存在的组件时已有单独的诊断。
            for (name, spec) in self.components.get(component)?.shape.as_ref()? {
                let spec = match spec {
                    TypeSpec::Optional(_) | TypeSpec::Any => spec.clone(),
                    _ if *optional => TypeSpec::Optional(Box::new(spec.clone())),
                    _ => spec.clone(),
                };
                out.insert(name.clone(), spec);
            }
        }
        Some(out)
    }
}

const LOCAL: &str = "this file";

/// 登记本地声明。已经有主时返回原主，保留原来的形状。
fn own<T>(map: &mut BTreeMap<String, Owned<T>>, id: &str, shape: Option<T>) -> Option<String> {
    if let Some(existing) = map.get(id) {
        return Some(existing.plugin.clone());
    }
    map.insert(
        id.to_owned(),
        Owned {
            plugin: LOCAL.to_owned(),
            shape,
        },
    );
    None
}

fn plain(error: &PluginError) -> String {
    match error {
        PluginError::Manifest(message) => message.clone(),
        other => other.to_string(),
    }
}

/// 从声明的字面量里读形状。读不出来就报告边界。
struct Reader<'f, 's> {
    findings: &'f mut Findings<'s>,
}

impl Reader<'_, '_> {
    fn dynamic(&mut self, at: &Expr, what: &str) {
        self.findings.warn(
            &at.span,
            format!("`{what}` is computed while loading, so its fields are unknown to the checker"),
        );
    }

    /// `{ name = "type", ... }`。没写算空表。
    fn fields(&mut self, value: Lookup<'_>, spec: &Expr, what: &str) -> Option<Fields> {
        let value = match value {
            Lookup::Absent => return Some(Fields::new()),
            Lookup::Present(value) => value,
            Lookup::Dynamic => {
                self.dynamic(spec, what);
                return None;
            }
        };
        let Some(items) = entries(value) else {
            self.dynamic(value, what);
            return None;
        };
        let mut out = Fields::new();
        for (name, value) in items {
            let Some(spec) = text(value) else {
                self.dynamic(value, what);
                return None;
            };
            match spec.parse() {
                Ok(spec) => {
                    out.insert(name.to_owned(), spec);
                }
                Err(error) => {
                    self.findings.error(&value.span, plain(&error));
                    out.insert(name.to_owned(), TypeSpec::Any);
                }
            }
        }
        Some(out)
    }

    fn trait_shape(&mut self, spec: &Expr) -> Option<TraitShape> {
        let read = self.fields(lookup(spec, "read"), spec, "read")?;
        let mut write = BTreeMap::new();
        match lookup(spec, "write") {
            Lookup::Absent => {}
            Lookup::Present(value) => {
                let Some(methods) = entries(value) else {
                    self.dynamic(value, "write");
                    return None;
                };
                for (name, method) in methods {
                    let args = self.fields(lookup(method, "args"), method, "args")?;
                    write.insert(name.to_owned(), args);
                }
            }
            Lookup::Dynamic => {
                self.dynamic(spec, "write");
                return None;
            }
        }
        Some(TraitShape { read, write })
    }

    fn schema_shape(&mut self, spec: &Expr) -> Option<SchemaShape> {
        let fields = self.fields(lookup(spec, "fields"), spec, "fields")?;
        let args = match lookup(spec, "args") {
            Lookup::Absent => None,
            found => Some(self.fields(found, spec, "args")?),
        };
        let mut compose = Vec::new();
        match lookup(spec, "compose") {
            Lookup::Absent => {}
            Lookup::Present(value) => {
                let Some(parts) = entries(value) else {
                    self.dynamic(value, "compose");
                    return None;
                };
                for (_, part) in parts {
                    let Some(name) = text(part) else {
                        self.dynamic(part, "compose");
                        return None;
                    };
                    let optional = name.ends_with('?');
                    match VersionedName::parse(name.trim_end_matches('?')) {
                        Ok(name) => compose.push((name.to_string(), optional)),
                        Err(error) => self.findings.error(&part.span, plain(&error)),
                    }
                }
            }
            Lookup::Dynamic => {
                self.dynamic(spec, "compose");
                return None;
            }
        }
        Some(SchemaShape {
            compose,
            fields,
            args,
        })
    }
}

// ---- 具名类型 ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Named {
    Read,
    Part,
    Record,
    Args,
    Input,
}
use Named::{Args, Input, Part, Read, Record};

impl Named {
    fn prefix(self) -> &'static str {
        match self {
            Read => "Read",
            Part => "Component",
            Record => "Record",
            Args => "Args",
            Input => "Input",
        }
    }
}

fn method_id(trait_id: &str, method: &str) -> String {
    format!("{trait_id}.{method}")
}

/// 库里每条定义的类型名：`std/Titled@1` 的读值是 `Read_std_Titled_1`，大版本总在名字里。
///
/// 标点都写成 `_`，不同的 id 可能得到同一个拼法。那时谁也不占用那个名字，
/// 按 id 顺序各加编号，免得注解悄悄指向另一条定义。
#[derive(Debug, Default)]
struct Names {
    by_id: BTreeMap<(Named, String), String>,
    clashes: BTreeMap<String, Vec<String>>,
}

impl Names {
    fn new(library: &Library) -> Self {
        let mut spelled: BTreeMap<String, Vec<(Named, String)>> = BTreeMap::new();
        let mut add = |kind: Named, id: &str| {
            let plain: String = id
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            spelled
                .entry(format!("{}_{plain}", kind.prefix()))
                .or_default()
                .push((kind, id.to_owned()));
        };
        for (id, item) in &library.traits {
            add(Read, id);
            for method in item.shape.iter().flat_map(|shape| shape.write.keys()) {
                add(Args, &method_id(id, method));
            }
        }
        for id in library.components.keys() {
            add(Part, id);
        }
        for id in library.schemas.keys() {
            add(Record, id);
            add(Args, id);
        }
        // 投影的输入类型只有写它的文件用得上。
        for (id, item) in &library.projections {
            if item.plugin == LOCAL {
                add(Input, id);
            }
        }
        let mut out = Self::default();
        for (name, mut ids) in spelled {
            if let [only] = ids.as_slice() {
                out.by_id.insert(only.clone(), name);
                continue;
            }
            ids.sort();
            for (index, key) in ids.iter().enumerate() {
                out.by_id
                    .insert(key.clone(), format!("{name}__{}", index + 1));
            }
            out.clashes
                .insert(name, ids.into_iter().map(|(_, id)| id).collect());
        }
        out
    }

    fn get(&self, kind: Named, id: &str) -> &str {
        self.by_id
            .get(&(kind, id.to_owned()))
            .map_or("unknown", String::as_str)
    }
}

/// 字段类型在 Luau 里的写法。
fn luau(spec: &TypeSpec) -> String {
    match spec {
        TypeSpec::Any => "unknown".to_owned(),
        TypeSpec::Map => "{ [string]: unknown }".to_owned(),
        TypeSpec::Bool => "boolean".to_owned(),
        TypeSpec::Int(_) | TypeSpec::Float => "number".to_owned(),
        TypeSpec::Text | TypeSpec::Bytes => "string".to_owned(),
        TypeSpec::Ref => "Ref".to_owned(),
        TypeSpec::Blob => "Blob".to_owned(),
        TypeSpec::Hlc => "Hlc".to_owned(),
        TypeSpec::List(inner) => format!("{{ {} }}", luau(inner)),
        TypeSpec::Optional(inner) => match luau(inner).as_str() {
            "unknown" => "unknown".to_owned(),
            inner => format!("{inner}?"),
        },
    }
}

/// 形状说不准的地方不检查；为什么说不准已经报告过。
fn unknown_shape() -> String {
    "any".to_owned()
}

fn open_record() -> String {
    "{ [string]: unknown }".to_owned()
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !crate::syntax::is_reserved(text)
        && !matches!(text, "read" | "write")
}

/// 表类型里的键。
fn key(name: &str) -> String {
    if is_name(name) {
        name.to_owned()
    } else {
        format!("[{}]", quoted(name))
    }
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\{:03}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn table(items: Vec<String>) -> String {
    if items.is_empty() {
        "{}".to_owned()
    } else {
        format!("{{ {} }}", items.join(", "))
    }
}

/// 宿主给插件的表。
fn given(fields: &Fields) -> String {
    table(
        fields
            .iter()
            .map(|(name, spec)| format!("{}: {}", key(name), luau(spec)))
            .collect(),
    )
}

/// 插件交回的表：宿主只读取它，`any` 字段可以不写。
fn taken(fields: &Fields) -> String {
    table(
        fields
            .iter()
            .map(|(name, spec)| {
                let spec = match spec {
                    TypeSpec::Any => "any".to_owned(),
                    spec => luau(spec),
                };
                format!("read {}: {spec}", key(name))
            })
            .collect(),
    )
}

// ---- 每条声明的签名 -----------------------------------------------------------

struct Signatures<'a, 's> {
    library: &'a Library,
    names: &'a Names,
    findings: &'a mut Findings<'s>,
    out: &'a mut String,
}

impl Signatures<'_, '_> {
    /// `spec` 的类型。`None` 时保留通用关键字，不检查回调。
    fn declaration(&mut self, item: &Declaration) -> Option<String> {
        let id = text(&item.id).filter(|_| item.top_level)?;
        let spec = &item.spec;
        if !matches!(spec.inner().kind, Kind::Table(_)) {
            return None;
        }
        match item.keyword.as_str() {
            "component" => {
                let id = VersionedName::parse(id).ok()?.to_string();
                let shape = self.library.components.get(&id)?.shape.as_ref();
                let back = shape.map_or_else(unknown_shape, taken);
                let part = self.names.get(Part, &id).to_owned();
                let traits = self.component_impl(spec, &part, &back);
                Some(format!(
                    "{{ read fields: {{ [string]: string }}, read merge: string?, read impl: {traits}, \
                     read construct: (args: {{ [string]: unknown }}) -> {back}, \
                     read upgrade: ((old: any) -> {back})?, read doc: string? }}"
                ))
            }
            "schema" => {
                let id = VersionedName::parse_decl(id).ok()?.to_string();
                self.references(spec, "compose");
                let item = self.library.schemas.get(&id)?;
                let fields = self.library.record(item);
                let back = fields.as_ref().map_or_else(unknown_shape, taken);
                let record = self.names.get(Record, &id).to_owned();
                let args = match item.shape.as_ref().map(|shape| shape.args.is_some()) {
                    Some(true) => self.names.get(Args, &id).to_owned(),
                    Some(false) => {
                        if let Lookup::Present(construct) = lookup(spec, "construct") {
                            self.findings.warn(
                                &construct.span,
                                "`construct` has no `args`, so its input is unknown and the schema cannot be constructed",
                            );
                        }
                        open_record()
                    }
                    None => unknown_shape(),
                };
                Some(format!(
                    "{{ read compose: {{ [string]: string }}?, read fields: {{ [string]: string }}?, \
                     read merge: {{ [string]: string }}?, read delegate: {{ [string]: string }}?, \
                     read args: {{ [string]: string }}?, \
                     read construct: ((args: {args}, ctx: Context) -> {back})?, \
                     read upgrade: ((old: any) -> {back})?, \
                     read actions: {{ [string]: (r: {record}, ...any) -> any }}?, \
                     read on_delete_conflict: (\"keep\" | \"delete\")?, \
                     read entry: {{ read label: string, read subject: string, read prefill: string?, \
                     read requires: string?, read provides: string? }}?, \
                     read doc: string? }}"
                ))
            }
            "impl" => {
                let trait_id = self.known_trait(id, &item.id.span)?;
                let (record, back) = match lookup(spec, "schema") {
                    Lookup::Present(schema) => {
                        let id = self.known_schema(schema)?;
                        let item = self.library.schemas.get(&id)?;
                        (
                            self.names.get(Record, &id).to_owned(),
                            self.library
                                .record(item)
                                .map_or_else(unknown_shape, |fields| taken(&fields)),
                        )
                    }
                    // 没写 `schema` 由类型检查报告。
                    Lookup::Absent => (unknown_shape(), unknown_shape()),
                    Lookup::Dynamic => {
                        self.findings.warn(
                            &spec.span,
                            "`schema` cannot be read without running the file, so the record is unknown to the checker",
                        );
                        (unknown_shape(), unknown_shape())
                    }
                };
                let mut items = vec![
                    "read schema: string".to_owned(),
                    "read doc: string?".to_owned(),
                ];
                items.extend(self.behavior(&trait_id, spec, &record, &back, &["schema", "doc"]));
                Some(table(items))
            }
            "projection" => {
                let input = self.projection_input(spec);
                let name = self.names.get(Input, id).to_owned();
                let _ = writeln!(
                    self.out,
                    "\n-- the input of projection {id}\nexport type {name} = {input}"
                );
                let sum = matches!(lookup(spec, "aggregate"), Lookup::Present(value) if text(value) == Some("sum"));
                let (row, rows) = if sum {
                    ("(Key?, number?)", "{ { read key: Key, read value: number } }?")
                } else {
                    ("(Key?, ...unknown)", "Rows?")
                };
                Some(format!(
                    "{{ read from: any, read filter: ((t: {name}) -> unknown)?, \
                     read map: ((t: {name}) -> {row})?, read flat_map: ((t: {name}) -> {rows})?, \
                     read index: boolean, read join: {{ read projection: string, read on: number }}?, \
                     read distinct: boolean?, read aggregate: \"sum\"? }}"
                ))
            }
            "view" => {
                self.view_match(spec);
                Some(
                    "{ read match: { read schema: string?, read projection: string?, read traits: { string }? }, \
                     read slot: ViewSlot, read density: { Density }, read label: string?, \
                     read render: UiNode, read doc: string? }"
                        .to_owned(),
                )
            }
            "trait" => Some(
                "{ read read: { [string]: string }?, \
                 read write: { [string]: { read args: { [string]: string }?, read doc: string? } }?, \
                 read doc: string? }"
                    .to_owned(),
            ),
            _ => None,
        }
    }

    /// 组件的 `impl`：Trait 名字列表，加上按 Trait 写的实现。
    fn component_impl(&mut self, spec: &Expr, part: &str, back: &str) -> String {
        let Lookup::Present(value) = lookup(spec, "impl") else {
            return "any?".to_owned();
        };
        let Kind::Table(fields) = &value.inner().kind else {
            return unknown_shape();
        };
        let mut items = vec!["[number]: string".to_owned()];
        for field in fields {
            match &field.name {
                Some(name) => {
                    let shape = match self.known_trait(name, &field.value.span) {
                        Some(id) => table(self.behavior(&id, &field.value, part, back, &[])),
                        None => unknown_shape(),
                    };
                    items.push(format!("read {}: {shape}", key(name)));
                }
                None if field.computed => return "any".to_owned(),
                None => {
                    if let Some(name) = text(&field.value) {
                        self.known_trait(name, &field.value.span);
                    }
                }
            }
        }
        table(items)
    }

    /// 一份实现里的 `extract` 与写方法。
    fn behavior(
        &mut self,
        trait_id: &str,
        spec: &Expr,
        record: &str,
        back: &str,
        skip: &[&str],
    ) -> Vec<String> {
        let shape = self.library.traits[trait_id].shape.as_ref();
        let read = shape.map_or_else(unknown_shape, |shape| taken(&shape.read));
        let mut items = vec![format!("read extract: (r: {record}) -> {read}?")];
        for method in shape.iter().flat_map(|shape| shape.write.keys()) {
            let args = self.names.get(Args, &method_id(trait_id, method));
            items.push(format!(
                "read {}: ((r: {record}, a: {args}, ctx: Context) -> {back})?",
                key(method)
            ));
        }
        let Kind::Table(fields) = &spec.inner().kind else {
            return items;
        };
        for field in fields {
            let Some(name) = field.name.as_deref() else {
                continue;
            };
            let known = name == "extract"
                || skip.contains(&name)
                || shape.is_none_or(|shape| shape.write.contains_key(name));
            if !known {
                self.findings.error(
                    &field.value.span,
                    format!("trait `{trait_id}` has no write method `{name}`"),
                );
                items.push(format!(
                    "read {}: (r: {record}, a: any, ctx: Context) -> {back}",
                    key(name)
                ));
            }
        }
        items
    }

    fn known_trait(&mut self, id: &str, at: &Span) -> Option<String> {
        let id = match parse_trait(id) {
            Ok(id) => id.to_string(),
            Err(error) => {
                self.findings.error(at, plain(&error));
                return None;
            }
        };
        if !self.library.traits.contains_key(&id) {
            self.unknown("trait", &id, at);
            return None;
        }
        Some(id)
    }

    fn known_schema(&mut self, value: &Expr) -> Option<String> {
        let id = match VersionedName::parse(self.name_of("schema", value)?) {
            Ok(id) => id.to_string(),
            Err(error) => {
                self.findings.error(&value.span, plain(&error));
                return None;
            }
        };
        if !self.library.schemas.contains_key(&id) {
            self.unknown("schema", &id, &value.span);
            return None;
        }
        Some(id)
    }

    fn name_of<'e>(&mut self, kind: &str, value: &'e Expr) -> Option<&'e str> {
        let name = text(value);
        if name.is_none() {
            self.findings.warn(
                &value.span,
                format!("this {kind} name is computed while loading, so what depends on it was not checked"),
            );
        }
        name
    }

    /// 投影名。`None` 表示说不准或不存在；不存在时已经报错。视图还能读系统投影。
    fn known_projection(&mut self, value: &Expr, view: bool) -> Option<String> {
        let name = self.name_of("projection", value)?;
        if view && matches!(name, SYS_TIMELINE | SYS_BACKLINKS) {
            return None;
        }
        if !self.library.projections.contains_key(name) {
            self.unknown("projection", name, &value.span);
            return None;
        }
        Some(name.to_owned())
    }

    fn unknown(&mut self, kind: &str, id: &str, at: &Span) {
        let root = &self.library.root;
        let message = format!("{kind} `{id}` is not defined in {root} or in this file");
        if self.library.unreadable.contains(kind) {
            self.findings.warn(
                at,
                format!("{message}; some `{kind}` declarations here could not be read"),
            );
        } else {
            self.findings.error(at, message);
        }
    }

    /// `compose` 引用的组件都要存在。
    fn references(&mut self, spec: &Expr, field: &str) {
        let Lookup::Present(value) = lookup(spec, field) else {
            return;
        };
        for (_, part) in entries(value).unwrap_or_default() {
            let Some(id) =
                text(part).and_then(|name| VersionedName::parse(name.trim_end_matches('?')).ok())
            else {
                continue;
            };
            if !self.library.components.contains_key(&id.to_string()) {
                self.unknown("component", &id.to_string(), &part.span);
            }
        }
    }

    fn view_match(&mut self, spec: &Expr) {
        let Lookup::Present(value) = lookup(spec, "match") else {
            return;
        };
        if let Lookup::Present(schema) = lookup(value, "schema") {
            self.known_schema(schema);
        }
        if let Lookup::Present(projection) = lookup(value, "projection") {
            self.known_projection(projection, true);
        }
        if let Lookup::Present(traits) = lookup(value, "traits") {
            if let Kind::Table(items) = &traits.inner().kind {
                for item in items {
                    if let Some(id) = text(&item.value) {
                        self.known_trait(id, &item.value.span);
                    }
                }
            }
        }
    }

    /// 回调里的 `t`。实体来源看得见的能力由库决定；上游投影只有键和覆盖值。
    fn projection_input(&mut self, spec: &Expr) -> String {
        let from = match lookup(spec, "from") {
            Lookup::Present(value) => value,
            Lookup::Absent => {
                self.findings.error(&spec.span, "a projection needs `from`");
                return unknown_shape();
            }
            Lookup::Dynamic => {
                self.findings.warn(
                    &spec.span,
                    "`from` cannot be read without running the file, so the callback input is unknown to the checker",
                );
                return unknown_shape();
            }
        };
        let mut sources = Vec::new();
        match &from.inner().kind {
            Kind::Str(id) => sources.push((id.as_str(), &from.span)),
            Kind::Table(_) if matches!(lookup(from, "projection"), Lookup::Present(_)) => {
                let Lookup::Present(upstream) = lookup(from, "projection") else {
                    unreachable!("matched above")
                };
                let left = self.upstream(upstream);
                return match lookup(spec, "join") {
                    Lookup::Present(join) => match lookup(join, "projection") {
                        Lookup::Present(right) => {
                            let right = self.upstream(right);
                            format!("{{ left: {left}, right: {right} }}")
                        }
                        _ => format!("{{ left: {left}, right: {} }}", row("unknown")),
                    },
                    _ => left,
                };
            }
            Kind::Table(items)
                if items.iter().all(|item| {
                    item.name.is_none() && !item.computed && text(&item.value).is_some()
                }) =>
            {
                sources.extend(
                    items
                        .iter()
                        .filter_map(|item| Some((text(&item.value)?, &item.value.span))),
                );
            }
            _ => {
                self.findings.warn(
                    &from.span,
                    "`from` is computed while loading, so the callback input is unknown to the checker",
                );
                return unknown_shape();
            }
        }
        let wanted = sources.len();
        let sources: BTreeSet<String> = sources
            .into_iter()
            .filter_map(|(id, span)| self.known_trait(id, span))
            .collect();
        if sources.is_empty() || sources.len() < wanted.min(1) {
            return unknown_shape();
        }
        self.entity_input(&sources)
    }

    fn upstream(&mut self, value: &Expr) -> String {
        let sum = self
            .known_projection(value, false)
            .and_then(|name| self.library.projections[&name].shape);
        row(if sum == Some(true) {
            "{ count: number, sum: number }"
        } else {
            "unknown"
        })
    }

    /// 实体来源：短名可能有几个命名空间或大版本，来源以外的能力可能缺席。
    fn entity_input(&self, sources: &BTreeSet<String>) -> String {
        let short = |id: &str| {
            let name = id.rsplit_once('@').map_or(id, |(name, _)| name);
            name.rsplit('/').next().unwrap_or(name).to_owned()
        };
        let mut shorts: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for id in self.library.traits.keys() {
            shorts
                .entry(short(id))
                .or_default()
                .push(self.names.get(Read, id));
        }
        let sole = match sources.iter().collect::<Vec<_>>().as_slice() {
            [only] => Some(short(only)),
            _ => None,
        };
        let mut items = vec!["id: Ref".to_owned(), "schema: string".to_owned()];
        for (name, reads) in &shorts {
            if matches!(name.as_str(), "id" | "schema") {
                continue;
            }
            items.push(if sole.as_ref() == Some(name) {
                // 只有一个来源时，进到回调的实体一定具备它，短名也归它。
                let id = sources.iter().next().expect("one source");
                format!("{}: {}", key(name), self.names.get(Read, id))
            } else {
                format!("{}: ({})?", key(name), reads.join(" | "))
            });
        }
        for id in sources {
            let read = self.names.get(Read, id);
            items.push(if sole.is_some() {
                format!("{}: {read}", key(id))
            } else {
                // 没有声明是 nil，声明了但这条实体此刻不提供是 false。
                format!("{}: ({read} | false)?", key(id))
            });
        }
        table(items)
    }

    /// `ui.call` 与 `ui.construct` 的参数按目标的签名检查。
    fn host_call(&mut self, call: &HostCall) -> Option<String> {
        let target = |index: usize| {
            let arg = call.args.get(index)?;
            Some((text(arg)?, &arg.span))
        };
        let fields = match call.name {
            "call" => {
                let (id, at) = target(0)?;
                let id = self.known_trait(id, at)?;
                let (method, at) = target(1)?;
                let shape = self.library.traits[&id].shape.as_ref()?;
                let Some(args) = shape.write.get(method) else {
                    self.findings
                        .error(at, format!("trait `{id}` has no write method `{method}`"));
                    return None;
                };
                args.clone()
            }
            "construct" => {
                let (id, at) = target(0)?;
                let id = match VersionedName::parse(id) {
                    Ok(id) => id.to_string(),
                    Err(error) => {
                        self.findings.error(at, plain(&error));
                        return None;
                    }
                };
                let Some(item) = self.library.schemas.get(&id) else {
                    self.unknown("schema", &id, at);
                    return None;
                };
                let args = item.shape.as_ref()?.args.clone().unwrap_or_default();
                // 预填可以只给一部分，其余由使用者补。
                args.into_iter()
                    .map(|(name, spec)| (name, TypeSpec::Optional(Box::new(spec))))
                    .collect()
            }
            _ => {
                if let Lookup::Present(projection) = lookup(call.args.first()?, "projection") {
                    self.known_projection(projection, true);
                }
                return None;
            }
        };
        let mut required = false;
        let items = fields
            .iter()
            .map(|(name, spec)| {
                let (spec, optional) = match spec {
                    TypeSpec::Optional(inner) => (inner.as_ref(), "?"),
                    spec => (spec, ""),
                };
                required |= optional.is_empty();
                format!("{}: ({} | UiNode){optional}", key(name), luau(spec))
            })
            .collect();
        let args = table(items);
        let optional = if required { "" } else { "?" };
        Some(if call.name == "call" {
            format!("(trait: string, method: string, args: {args}{optional}): UiNode")
        } else {
            format!("(schema: string, prefill: {args}{optional}): UiNode")
        })
    }

    /// 定义要能离开原文件单独加载，所以不能引用自己以外的局部变量和类型。
    fn captures(&mut self, item: &Declaration) {
        if !item.top_level {
            return;
        }
        let mut spans = Vec::new();
        if item.keyword == "view" {
            spans.push((&item.span, "view", "write the value inside the view"));
        } else {
            functions(&item.spec, &mut spans);
        }
        for (span, what, fix) in spans {
            let syntax = self.findings.syntax;
            if let Some(capture) = syntax.captures(span).next() {
                self.findings.error(
                    &(capture.at..capture.at + capture.name.len()),
                    capture_message(capture, what, fix),
                );
            }
        }
    }
}

/// 声明表里直接写出来的函数，包括 `impl` 与 `actions` 里的。
fn functions<'e>(expr: &'e Expr, out: &mut Vec<(&'e Span, &'static str, &'static str)>) {
    match &expr.inner().kind {
        Kind::Function => out.push((&expr.span, "function", "move it inside the function")),
        Kind::Table(fields) => fields.iter().for_each(|field| functions(&field.value, out)),
        _ => {}
    }
}

fn row(value: &str) -> String {
    format!("{{ key: Key, value: {value} }}")
}
