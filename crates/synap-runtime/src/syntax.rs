//! Luau 源码的结构：声明、函数槽和名字作用域的精确字节范围。
//!
//! VM 只给得出函数起始行，常量折叠后的局部变量也不再显露为 upvalue，所以"这段源码
//! 属于哪条定义""它引用了哪些外层名字"都从语法得出，不从执行结果猜。语法以锁定的
//! Luau 0.748 为准；`tools/luau-check` 用官方解析器对照这里的范围。
//!
//! 另有一组编辑只作用于送进 VM 的文本：不改行号，不进修订，也不写回库。它们保持
//! 旧库在换 VM 后的结果（数字文本、遍历和赋值的次序、`goto continue`、非 ASCII 标识符）。

use std::collections::HashSet;
use std::ops::Range;

pub(crate) type Span = Range<usize>;

/// 单个插件源码的上限。解析与编译不受 VM 的预算约束，所以先卡住输入规模。
pub(crate) const MAX_SOURCE_BYTES: usize = 1 << 20;
/// 语法嵌套上限，与旧 VM 一致。
const MAX_NESTING: usize = 200;
/// 宿主注入名的前缀，源码里不能当变量用。
const RESERVED: &str = "__synap";
/// 只在送进 VM 的文本里出现的宿主函数，由沙箱脚本定义。
pub(crate) const HELPERS: [&str; 9] = [
    "__synap_len",
    "__synap_key",
    "__synap_field",
    "__synap_step",
    "__synap_iter",
    "__synap_text",
    "__synap_exponent",
    "__synap_receiver",
    "__synap_charge",
];
/// 写在声明上一行，表示同一个严格文件里的这条定义不按严格模式检查。
pub(crate) const NONSTRICT: &str = "--!nonstrict";
/// 参数指向库里定义的 `ui.*` 函数。
const HOST_CALLS: [&str; 3] = ["call", "construct", "container"];
/// 一段直线代码超过这么多记号就另记工作量：中间没有安全点。
const LONG_BLOCK: usize = 512;
/// 一条赋值最多几个目标。改写时每个目标要两三个临时变量，一个函数总共只能有 200 个。
const MAX_TARGETS: usize = 60;
/// 一张表里要在运行时核对的键数上限，免得改写后的文本成倍变长。
const MAX_KEY_CHECKS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyntaxError {
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) message: String,
}

impl std::fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Expr {
    pub(crate) span: Span,
    pub(crate) kind: Kind,
}

/// 只区分后续要用到的形状，其余表达式归 `Other`。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    Bool(bool),
    Str(String),
    /// 运算结果一定是字符串（插值、拼接）。
    Text,
    Table(Vec<Field>),
    Function,
    /// 未被局部变量遮蔽的全局名。
    Global(String),
    Call(Box<Expr>, Vec<Expr>),
    /// 括号或类型断言。
    Wrapped(Box<Expr>),
    Other,
}

impl Expr {
    /// 去掉外层括号与类型断言。
    pub(crate) fn inner(&self) -> &Self {
        match &self.kind {
            Kind::Wrapped(inner) => inner.inner(),
            _ => self,
        }
    }

    /// 表字面量里某个字段的值。有计算键或重复键时说不准，返回 `None`。
    pub(crate) fn field(&self, matches: impl Fn(&str) -> bool) -> Option<&Self> {
        let Kind::Table(fields) = &self.inner().kind else {
            return None;
        };
        let mut found = fields
            .iter()
            .filter(|field| field.name.as_deref().is_some_and(&matches));
        let value = &found.next()?.value;
        (found.next().is_none() && fields.iter().all(|field| !field.computed)).then_some(value)
    }

    fn is_text(&self) -> bool {
        matches!(self.inner().kind, Kind::Str(_) | Kind::Text)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Field {
    /// 静态可知的键：`name =`、`["name"] =`。数组项与计算键是 `None`。
    pub(crate) name: Option<String>,
    pub(crate) computed: bool,
    pub(crate) value: Expr,
}

/// `keyword "id" { ... }`。下标加一就是运行时的调用点编号。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Declaration {
    pub(crate) keyword: String,
    pub(crate) keyword_span: Span,
    pub(crate) id: Expr,
    pub(crate) spec: Expr,
    pub(crate) span: Span,
    /// 文件顶层的独立语句：恰好执行一次，字段可以静态读出。
    pub(crate) top_level: bool,
}

/// 参数指向库里定义的 `ui.*` 调用。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostCall {
    pub(crate) name: &'static str,
    /// `ui.name` 的范围。
    pub(crate) callee: Span,
    pub(crate) args: Vec<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
struct FunctionSite {
    span: Span,
    /// 直接作为 `name = function` 的值时，`name` 的位置。
    key: Option<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureKind {
    Local,
    Type,
}

/// 一处名字引用。`declared` 是声明名字的字节位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Capture {
    pub(crate) name: String,
    pub(crate) at: usize,
    pub(crate) kind: CaptureKind,
    declared: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Strict,
    Nonstrict,
    Nocheck,
}

/// 改写给谁看。为运行时保真而插入的，静态分析不需要看见。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audience {
    Both,
    Runtime,
    Analysis,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edit {
    pub(crate) span: Span,
    pub(crate) text: String,
    audience: Audience,
    /// 同一位置的插入次序：先闭合内层，再打开外层。
    order: i64,
}

impl Edit {
    pub(crate) fn replace(span: Span, text: impl Into<String>) -> Self {
        Self {
            span,
            text: text.into(),
            audience: Audience::Both,
            order: 0,
        }
    }

    fn runtime(span: Span, text: impl Into<String>, order: i64) -> Self {
        Self {
            audience: Audience::Runtime,
            order,
            ..Self::replace(span, text)
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Syntax {
    source: String,
    line_starts: Vec<usize>,
    pub(crate) mode: Option<Mode>,
    pub(crate) declarations: Vec<Declaration>,
    pub(crate) host_calls: Vec<HostCall>,
    functions: Vec<FunctionSite>,
    /// 顶层语句条数。
    pub(crate) statements: usize,
    uses: Vec<Capture>,
    edits: Vec<Edit>,
}

impl Syntax {
    pub(crate) fn parse(source: &str) -> Result<Self, SyntaxError> {
        let line_starts = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(at, _)| at + 1))
            .collect::<Vec<_>>();
        let located = |(at, message): Failure| {
            let (line, column) = position(source, &line_starts, at);
            SyntaxError {
                line,
                column,
                message,
            }
        };
        if source.len() > MAX_SOURCE_BYTES {
            return Err(located((
                0,
                format!("plugin source is larger than {MAX_SOURCE_BYTES} bytes"),
            )));
        }
        let mut edits = Vec::new();
        // 旧加载器会跳过 BOM 与 `#!` 首行；换成等长空白，位置不变。
        if source.starts_with('\u{feff}') {
            edits.push(Edit::replace(0..3, "   "));
        }
        let start = edits.last().map_or(0, |edit| edit.span.end);
        if source[start..].starts_with('#') {
            let end = source.find('\n').unwrap_or(source.len());
            edits.push(Edit::replace(start..end, ""));
        }
        let start = edits.last().map_or(0, |edit| edit.span.end);
        let (tokens, mode, directives) = lex(source, start).map_err(located)?;
        // 文件头由宿主解释。否则 Luau 会用文件头覆盖每一遍分析指定的模式。
        for at in directives {
            edits.push(Edit::replace(at..at + 3, "-- "));
        }
        if let Some(lexeme) = tokens.iter().find(|lexeme| lexeme.is_weak_mode(source)) {
            return Err(located((
                lexeme.start,
                "weak tables (`__mode`) are not available: their contents depend on garbage collection"
                    .to_owned(),
            )));
        }
        let mut parser = Parser {
            source,
            tokens,
            at: 0,
            depth: 0,
            blocks: 0,
            nested: 0,
            locals: Vec::new(),
            functions: vec![Scope {
                vararg: true,
                locals: 0,
                loops: Vec::new(),
            }],
            types: Vec::new(),
            type_uses: Vec::new(),
            place: Place {
                name: None,
                access: Access::Itself,
            },
            reassigned: HashSet::new(),
            receivers: Vec::new(),
            out: Syntax {
                source: String::new(),
                line_starts: Vec::new(),
                mode,
                declarations: Vec::new(),
                host_calls: Vec::new(),
                functions: Vec::new(),
                statements: 0,
                uses: Vec::new(),
                edits,
            },
        };
        parser.block(false).map_err(located)?;
        parser.expect_eof().map_err(located)?;
        parser.resolve_types();
        // `o:m(f())` 里 f 可能改写 o。旧 VM 先取 o，Luau 求完参数才取。
        for (declared, span) in std::mem::take(&mut parser.receivers) {
            if parser.reassigned.contains(&declared) {
                parser.runtime(&span, " __synap_receiver(", ")");
            }
        }
        let mut out = parser.out;
        out.line_starts = line_starts;
        out.source = source.to_owned();
        Ok(out)
    }

    /// 1 起的行号与列号；列按 Unicode 字符计。
    pub(crate) fn position(&self, at: usize) -> (usize, usize) {
        position(&self.source, &self.line_starts, at)
    }

    pub(crate) fn text(&self, span: &Span) -> &str {
        &self.source[span.clone()]
    }

    fn line_index(&self, at: usize) -> usize {
        self.line_starts.partition_point(|start| *start <= at) - 1
    }

    /// 某一行的内容，不含换行符。`\r\n` 与旧版 `str::lines` 一样去掉 `\r`。
    fn line_span(&self, line: usize) -> Span {
        let start = self.line_starts[line];
        let end = self
            .line_starts
            .get(line + 1)
            .map_or(self.source.len(), |next| next - 1);
        let end = if self.source[start..end].ends_with('\r') && end < self.source.len() {
            end - 1
        } else {
            end
        };
        start..end
    }

    /// 覆盖 `span` 的整行文本，行间统一为 `\n`。
    pub(crate) fn whole_lines(&self, span: &Span) -> String {
        let last = self.line_index(span.end.max(span.start + 1) - 1);
        (self.line_index(span.start)..=last)
            .map(|line| &self.source[self.line_span(line)])
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `span` 的文本，行间统一为 `\n`。
    pub(crate) fn normalized(&self, span: &Span) -> String {
        self.source[span.clone()].replace("\r\n", "\n")
    }

    /// `span` 首行之前、末行之后同一行里的文本。
    pub(crate) fn margins(&self, span: &Span) -> (&str, &str) {
        let first = self.line_span(self.line_index(span.start));
        let last = self.line_span(self.line_index(span.end.max(span.start + 1) - 1));
        (
            &self.source[first.start..span.start],
            &self.source[span.end.min(last.end)..last.end],
        )
    }

    /// `span` 恰好是一个函数表达式。
    pub(crate) fn is_function(&self, span: &Span) -> bool {
        self.function(span).is_some()
    }

    fn function(&self, span: &Span) -> Option<&FunctionSite> {
        self.functions.iter().find(|site| site.span == *span)
    }

    /// VM 报告在 `line`（1 起）定义的函数，是否就是 `span` 或由 `span` 求值得到。
    pub(crate) fn function_at(&self, span: &Span, line: usize) -> bool {
        let starts_at = |site: &FunctionSite| self.line_index(site.span.start) + 1 == line;
        match self.function(span) {
            Some(site) => starts_at(site),
            None => self.functions.iter().any(|site| {
                span.start <= site.span.start && site.span.end <= span.end && starts_at(site)
            }),
        }
    }

    /// 与函数写在同一行的 `name =`。
    pub(crate) fn leading_key(&self, span: &Span) -> Option<&str> {
        let key = self.function(span)?.key.as_ref()?;
        (self.line_index(key.start) == self.line_index(span.start)).then(|| self.text(key))
    }

    /// 声明不是直接写出来的（别名、包装函数）时，按行号和字段名找函数。多个候选不猜。
    pub(crate) fn sole_function(&self, line: usize, field: &str) -> Option<Span> {
        let on_line = |site: &&FunctionSite| self.line_index(site.span.start) + 1 == line;
        let sole = |sites: Vec<&FunctionSite>| match sites.as_slice() {
            [site] => Some(site.span.clone()),
            _ => None,
        };
        let named =
            |site: &&FunctionSite| site.key.as_ref().is_some_and(|key| self.text(key) == field);
        sole(
            self.functions
                .iter()
                .filter(on_line)
                .filter(named)
                .collect(),
        )
        .or_else(|| sole(self.functions.iter().filter(on_line).collect()))
    }

    /// 某条声明是否按严格模式写成。
    pub(crate) fn is_strict(&self, declaration: Option<usize>) -> bool {
        self.mode == Some(Mode::Strict)
            && !declaration.is_some_and(|index| {
                let start = self.declarations[index].span.start;
                let line = self.line_index(start);
                line > 0
                    && self.source[self.line_span(line - 1)].trim() == NONSTRICT
                    && self.source[self.line_starts[line]..start].trim().is_empty()
            })
    }

    /// `span` 引用、但在它外面声明的局部变量与类型。
    pub(crate) fn captures(&self, span: &Span) -> impl Iterator<Item = &Capture> {
        let span = span.clone();
        self.uses
            .iter()
            .filter(move |item| span.contains(&item.at) && !span.contains(&item.declared))
    }

    /// 送进 VM 的文本。声明关键字带上调用点编号，归属不靠行号猜。
    pub(crate) fn lowered(&self) -> String {
        let sites = self
            .declarations
            .iter()
            .enumerate()
            .flat_map(|(index, item)| {
                wrap(
                    &item.keyword_span,
                    &format!(" __synap_at({}, ", index + 1),
                    ")",
                )
            });
        let edits = self
            .edits
            .iter()
            .filter(|edit| edit.audience != Audience::Analysis)
            .cloned();
        apply(&self.source, edits.chain(sites)).0
    }

    /// 送进静态分析器的文本与偏移映射。`extra` 是调用方的替换。
    pub(crate) fn analyzable(&self, extra: Vec<Edit>) -> (String, OffsetMap) {
        apply(
            &self.source,
            self.edits
                .iter()
                .filter(|edit| edit.audience != Audience::Runtime)
                .cloned()
                .chain(extra),
        )
    }
}

/// 生成文本到原文的偏移映射。插入的文本映射到它所在的原文位置。
#[derive(Debug, Clone, Default)]
pub(crate) struct OffsetMap {
    /// `(生成文本起点, 原文起点, 是否逐字节对应)`，按生成文本排序。
    pieces: Vec<(usize, usize, bool)>,
}

impl OffsetMap {
    pub(crate) fn source(&self, at: usize) -> usize {
        let index = self.pieces.partition_point(|(start, ..)| *start <= at);
        let Some((start, source, verbatim)) = index.checked_sub(1).map(|i| self.pieces[i]) else {
            return at;
        };
        if verbatim {
            source + (at - start)
        } else {
            source
        }
    }
}

fn wrap(span: &Span, open: &str, close: &str) -> [Edit; 2] {
    let size = (span.end - span.start) as i64;
    let edit = |at: usize, text: &str, order: i64| Edit::runtime(at..at, text, order);
    // 闭合排在打开之前：小的先闭合，大的先打开。
    [
        edit(span.start, open, i64::MAX / 2 - size),
        edit(span.end, close, size - i64::MAX / 2),
    ]
}

fn apply(source: &str, edits: impl Iterator<Item = Edit>) -> (String, OffsetMap) {
    let mut edits: Vec<Edit> = edits.collect();
    // 范围相同的包裹，后加的在外层，要先打开。
    edits.reverse();
    // 同一位置先做插入，再替换原文。
    edits.sort_by_key(|edit| (edit.span.start, !edit.span.is_empty(), edit.order));
    let mut out = String::with_capacity(source.len() + edits.len() * 16);
    let mut map = OffsetMap::default();
    let mut at = 0;
    for edit in edits {
        if edit.span.start > at {
            map.pieces.push((out.len(), at, true));
            out.push_str(&source[at..edit.span.start]);
        }
        map.pieces.push((out.len(), edit.span.start, false));
        out.push_str(&edit.text);
        at = at.max(edit.span.end);
    }
    map.pieces.push((out.len(), at, true));
    out.push_str(&source[at..]);
    (out, map)
}

fn position(source: &str, line_starts: &[usize], at: usize) -> (usize, usize) {
    let at = at.min(source.len());
    let line = line_starts.partition_point(|start| *start <= at);
    let start = line_starts[line - 1];
    (
        line,
        source.as_bytes()[start..at]
            .iter()
            .filter(|byte| (**byte & 0xC0) != 0x80)
            .count()
            + 1,
    )
}

type Failure = (usize, String);
type Parse<T> = Result<T, Failure>;

// ---- 词法 -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Name,
    Reserved,
    Number,
    Quoted,
    Raw,
    /// 插值字符串的一段。`open` 是第一段，`close` 是最后一段。
    Interp {
        open: bool,
        close: bool,
    },
    Attribute,
    Symbol,
    Eof,
}

#[derive(Debug, Clone, Copy)]
struct Lexeme {
    token: Token,
    start: usize,
    end: usize,
}

impl Lexeme {
    fn is_weak_mode(&self, source: &str) -> bool {
        let text = &source[self.start..self.end];
        match self.token {
            Token::Name => text == "__mode",
            Token::Quoted | Token::Raw => {
                cook(text, self.token == Token::Raw).as_deref() == Some("__mode")
            }
            _ => false,
        }
    }
}

const KEYWORDS: [&str; 21] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

const SYMBOLS: [&str; 18] = [
    "...", "..=", "//=", "..", "//", "::", "->", "+=", "-=", "*=", "/=", "%=", "^=", "==", "~=",
    "<=", ">=", "@[",
];

pub(crate) fn is_reserved(word: &str) -> bool {
    KEYWORDS.contains(&word)
}

/// 非 ASCII 的变量名换成按字节写的 ASCII 名。
fn mangled(name: &str) -> String {
    if name.is_ascii() {
        return name.to_owned();
    }
    // 用户可以声明 `__u...`，只有宿主保留的前缀不会遮蔽原有变量。
    use std::fmt::Write;
    let mut encoded = String::with_capacity(RESERVED.len() + 2 + name.len() * 2);
    encoded.push_str(RESERVED);
    encoded.push_str("_u");
    for byte in name.bytes() {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

/// 字符串写成只含 ASCII 的字面量。
fn quoted(text: &str) -> String {
    let body: String = text
        .bytes()
        .map(|byte| match byte {
            b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => char::from(byte).to_string(),
            _ => format!("\\{byte:03}"),
        })
        .collect();
    format!("\"{body}\"")
}

fn name_byte(byte: u8) -> bool {
    // 旧 VM 接受非 ASCII 标识符，加载前换成等价的 ASCII 写法。
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// 记号、检查模式，以及文件头里 `--!` 注释的位置。
type Lexed = (Vec<Lexeme>, Option<Mode>, Vec<usize>);

fn lex(source: &str, start: usize) -> Parse<Lexed> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut mode = None;
    let mut directives = Vec::new();
    // 插值字符串里的 `{` 压 true，普通 `{` 压 false。
    let mut braces: Vec<bool> = Vec::new();
    let mut at = start;
    let peek = |at: usize| bytes.get(at).copied().unwrap_or(0);
    while let Some(&byte) = bytes.get(at) {
        let start = at;
        let token = match byte {
            0 => return Err((at, "unexpected NUL byte".to_owned())),
            b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => {
                at += 1;
                continue;
            }
            b'-' if peek(at + 1) == b'-' => {
                at = match bracket_level(bytes, at + 2) {
                    Some(level) => long_end(bytes, at + 2, level)
                        .ok_or_else(|| (start, "unfinished long comment".to_owned()))?,
                    None => line_end(bytes, at),
                };
                // 文件头的热注释决定检查模式；第一个记号之后的不算。
                if tokens.is_empty() && source[start..at].starts_with("--!") {
                    directives.push(start);
                    // 与 Luau 一致，第一条模式指令决定文件默认值。
                    if mode.is_none() {
                        mode = match source[start..at].trim_end() {
                            "--!strict" => Some(Mode::Strict),
                            NONSTRICT => Some(Mode::Nonstrict),
                            "--!nocheck" => Some(Mode::Nocheck),
                            _ => None,
                        };
                    }
                }
                continue;
            }
            b'[' if bracket_level(bytes, at).is_some() => {
                let level = bracket_level(bytes, at).expect("checked above");
                at = long_end(bytes, at, level)
                    .ok_or_else(|| (start, "unfinished long string".to_owned()))?;
                Token::Raw
            }
            b'"' | b'\'' => {
                at += 1;
                loop {
                    match peek(at) {
                        0 | b'\n' | b'\r' => {
                            return Err((start, "unfinished string".to_owned()));
                        }
                        b'\\' => at = escape_end(bytes, at),
                        quote if quote == byte => break,
                        _ => at += 1,
                    }
                }
                at += 1;
                Token::Quoted
            }
            b'`' => {
                let close = interp_end(bytes, &mut at).map_err(|message| (start, message))?;
                if !close {
                    braces.push(true);
                }
                Token::Interp { open: true, close }
            }
            b'}' if braces.last() == Some(&true) => {
                braces.pop();
                let close = interp_end(bytes, &mut at).map_err(|message| (start, message))?;
                if !close {
                    braces.push(true);
                }
                Token::Interp { open: false, close }
            }
            b'0'..=b'9' => {
                number_end(bytes, &mut at);
                Token::Number
            }
            b'.' if peek(at + 1).is_ascii_digit() => {
                at += 1;
                number_end(bytes, &mut at);
                Token::Number
            }
            b'@' if peek(at + 1) != b'[' => {
                at += 1;
                while name_byte(peek(at)) {
                    at += 1;
                }
                Token::Attribute
            }
            _ if name_byte(byte) => {
                while name_byte(peek(at)) {
                    at += 1;
                }
                if KEYWORDS.contains(&&source[start..at]) {
                    Token::Reserved
                } else {
                    Token::Name
                }
            }
            _ => {
                match byte {
                    b'{' if !braces.is_empty() => braces.push(false),
                    b'}' if !braces.is_empty() => {
                        braces.pop();
                    }
                    _ => {}
                }
                at += SYMBOLS
                    .iter()
                    .find(|symbol| bytes[at..].starts_with(symbol.as_bytes()))
                    .map_or(1, |symbol| symbol.len());
                Token::Symbol
            }
        };
        tokens.push(Lexeme {
            token,
            start,
            end: at,
        });
    }
    tokens.push(Lexeme {
        token: Token::Eof,
        start: source.len(),
        end: source.len(),
    });
    Ok((tokens, mode, directives))
}

fn line_end(bytes: &[u8], at: usize) -> usize {
    bytes[at..]
        .iter()
        .position(|byte| matches!(byte, b'\n' | b'\r' | 0))
        .map_or(bytes.len(), |offset| at + offset)
}

fn bracket_level(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes.get(at) != Some(&b'[') {
        return None;
    }
    let level = bytes[at + 1..]
        .iter()
        .take_while(|byte| **byte == b'=')
        .count();
    (bytes.get(at + 1 + level) == Some(&b'[')).then_some(level)
}

/// 长括号的结尾（开区间）。`at` 指向第一个 `[`。
fn long_end(bytes: &[u8], at: usize, level: usize) -> Option<usize> {
    let mut close = vec![b'='; level + 2];
    close[0] = b']';
    close[level + 1] = b']';
    let body = at + level + 2;
    bytes[body..]
        .windows(close.len())
        .position(|window| window == close)
        .map(|offset| body + offset + close.len())
}

/// `at` 指向反斜杠，返回转义之后的位置。
fn escape_end(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at + 1) {
        Some(b'\r') if bytes.get(at + 2) == Some(&b'\n') => at + 3,
        Some(b'z') => {
            let spaces = bytes[at + 2..]
                .iter()
                .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c))
                .count();
            at + 2 + spaces
        }
        Some(_) => at + 2,
        None => at + 1,
    }
}

/// `at` 指向反引号或收尾的 `}`；读到下一个 `{` 或结尾反引号。
fn interp_end(bytes: &[u8], at: &mut usize) -> Result<bool, String> {
    *at += 1;
    loop {
        match bytes.get(*at) {
            None | Some(0 | b'\n' | b'\r') => {
                return Err("unfinished interpolated string".to_owned());
            }
            Some(b'\\') if bytes[*at..].starts_with(b"\\u{") => *at += 3,
            Some(b'\\') => *at = escape_end(bytes, *at),
            Some(b'{') if bytes.get(*at + 1) == Some(&b'{') => {
                return Err("double braces are not permitted in an interpolated string".to_owned());
            }
            Some(b'{') => {
                *at += 1;
                return Ok(false);
            }
            Some(b'`') => {
                *at += 1;
                return Ok(true);
            }
            Some(_) => *at += 1,
        }
    }
}

fn number_end(bytes: &[u8], at: &mut usize) {
    let is = |at: usize, test: fn(&u8) -> bool| bytes.get(at).is_some_and(test);
    while is(*at, |b| b.is_ascii_digit() || matches!(b, b'.' | b'_')) {
        *at += 1;
    }
    let mut exponent = is(*at, |b| matches!(b, b'e' | b'E'));
    loop {
        if exponent {
            *at += 1;
            if is(*at, |b| matches!(b, b'+' | b'-')) {
                *at += 1;
            }
        }
        while is(*at, |b| b.is_ascii_alphanumeric() || *b == b'_') {
            // `0x1p-4`：旧 VM 接受十六进制浮点。
            if is(*at, |b| matches!(b, b'p' | b'P')) && is(*at + 1, |b| matches!(b, b'+' | b'-')) {
                *at += 1;
            }
            *at += 1;
        }
        // `0xA.8`
        exponent = false;
        if !is(*at, |b| *b == b'.') || is(*at + 1, |b| *b == b'.') {
            break;
        }
        *at += 1;
    }
}

/// 字符串字面量的值。非法转义交给 VM 报错。
fn cook(text: &str, raw: bool) -> Option<String> {
    if raw {
        let open = text[1..].find('[')? + 2;
        let body = &text[open..text.len() - open];
        let body = body
            .strip_prefix("\r\n")
            .or_else(|| body.strip_prefix('\n'))
            .unwrap_or(body);
        return Some(body.replace("\r\n", "\n"));
    }
    let body = &text[1..text.len() - 1];
    if !body.contains('\\') {
        return Some(body.to_owned());
    }
    let bytes = body.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        let end = escape_end(bytes, at);
        match *bytes.get(at + 1)? {
            b'z' => {}
            b'\n' | b'\r' => out.push(b'\n'),
            b'a' => out.push(7),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(11),
            b'x' => {
                let digits = body.get(at + 2..at + 4)?;
                out.push(u8::from_str_radix(digits, 16).ok()?);
                at += 4;
                continue;
            }
            b'u' => {
                let close = body[at..].find('}')? + at;
                let digits = body.get(at + 3..close)?;
                let scalar = char::from_u32(u32::from_str_radix(digits, 16).ok()?)?;
                out.extend_from_slice(scalar.encode_utf8(&mut [0; 4]).as_bytes());
                at = close + 1;
                continue;
            }
            digit if digit.is_ascii_digit() => {
                let count = bytes[at + 1..]
                    .iter()
                    .take(3)
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                out.push(body[at + 1..at + 1 + count].parse().ok()?);
                at += 1 + count;
                continue;
            }
            other => out.push(other),
        }
        at = end;
    }
    String::from_utf8(out).ok()
}

// ---- 语法 -------------------------------------------------------------------

struct Scope {
    vararg: bool,
    /// 这个函数自己的局部变量从 `locals` 的哪一项开始。
    locals: usize,
    /// 当前函数里打开着的循环，各自记下待处理的 `goto`。
    loops: Vec<Vec<(String, Span)>>,
}

/// 最近读完的主表达式最后一层的写法。它作为赋值目标时要用。
#[derive(Clone)]
struct Place {
    /// 只有一个名字，或最后一层直接取自一个名字。
    name: Option<Lexeme>,
    access: Access,
}

#[derive(Clone)]
enum Access {
    Itself,
    /// `.name` 的范围与名字。
    Field(Span, Lexeme),
    /// 两个方括号；键只有一个名字时记下它。
    Index(Lexeme, Lexeme, Option<Lexeme>),
}

struct TypeDeclaration {
    name: String,
    at: usize,
    scope: Span,
}

struct Parser<'s> {
    source: &'s str,
    tokens: Vec<Lexeme>,
    at: usize,
    depth: usize,
    blocks: usize,
    /// 当前块里已经读完的内层块的记号数。
    nested: usize,
    locals: Vec<(&'s str, usize)>,
    functions: Vec<Scope>,
    types: Vec<TypeDeclaration>,
    type_uses: Vec<(&'s str, usize)>,
    place: Place,
    /// 被内层函数改写过的局部变量，按声明位置记。
    reassigned: HashSet<usize>,
    /// 带参数的 `name:method(...)` 里的 `name`，它是本函数的局部变量。
    receivers: Vec<(usize, Span)>,
    out: Syntax,
}

/// 二元运算的左右优先级；`..` 与 `^` 右结合。
fn binary(op: &str) -> Option<(u8, u8)> {
    Some(match op {
        "or" => (1, 1),
        "and" => (2, 2),
        "<" | ">" | "<=" | ">=" | "~=" | "==" => (3, 3),
        ".." => (5, 4),
        "+" | "-" => (6, 6),
        "*" | "/" | "//" | "%" => (7, 7),
        "^" => (10, 9),
        _ => return None,
    })
}

const UNARY: u8 = 8;

impl<'s> Parser<'s> {
    // ---- 记号 ----

    fn current(&self) -> Lexeme {
        self.tokens[self.at]
    }

    fn ahead(&self, count: usize) -> Lexeme {
        self.tokens[(self.at + count).min(self.tokens.len() - 1)]
    }

    fn text(&self, lexeme: Lexeme) -> &'s str {
        &self.source[lexeme.start..lexeme.end]
    }

    /// 当前是否为这个关键字或符号。
    fn is(&self, text: &str) -> bool {
        self.is_at(0, text)
    }

    fn is_at(&self, count: usize, text: &str) -> bool {
        let lexeme = self.ahead(count);
        matches!(lexeme.token, Token::Reserved | Token::Symbol) && self.text(lexeme) == text
    }

    fn advance(&mut self) -> Lexeme {
        let lexeme = self.current();
        if lexeme.token != Token::Eof {
            self.at += 1;
        }
        lexeme
    }

    fn accept(&mut self, text: &str) -> bool {
        let found = self.is(text);
        if found {
            self.advance();
        }
        found
    }

    fn previous_end(&self) -> usize {
        self.at.checked_sub(1).map_or(0, |at| self.tokens[at].end)
    }

    fn unexpected<T>(&self, wanted: &str) -> Parse<T> {
        let lexeme = self.current();
        let found = match lexeme.token {
            Token::Eof => "the end of the source".to_owned(),
            _ => format!("`{}`", self.text(lexeme).lines().next().unwrap_or("")),
        };
        Err((lexeme.start, format!("expected {wanted}, got {found}")))
    }

    fn expect(&mut self, text: &str) -> Parse<Lexeme> {
        if self.is(text) {
            Ok(self.advance())
        } else {
            self.unexpected(&format!("`{text}`"))
        }
    }

    /// 收尾记号；不匹配时把开头的位置也写出来。
    fn close(&mut self, text: &str, open: usize) -> Parse<Lexeme> {
        if self.is(text) {
            return Ok(self.advance());
        }
        let line = self.source[..open].matches('\n').count() + 1;
        let word = self.source[open..]
            .split(|c: char| !c.is_ascii_alphabetic())
            .next()
            .filter(|word| !word.is_empty())
            .unwrap_or(&self.source[open..=open]);
        self.unexpected(&format!("`{text}` (to close `{word}` at line {line})"))
    }

    fn expect_eof(&self) -> Parse<()> {
        if self.current().token == Token::Eof {
            Ok(())
        } else {
            self.unexpected("the end of the source")
        }
    }

    fn name(&mut self, what: &str) -> Parse<Lexeme> {
        if self.current().token == Token::Name {
            Ok(self.advance())
        } else {
            self.unexpected(what)
        }
    }

    fn enter(&mut self) -> Parse<()> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err((
                self.current().start,
                format!("code is nested deeper than {MAX_NESTING} levels"),
            ));
        }
        Ok(())
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        self.enter()?;
        let value = parse(self)?;
        self.depth -= 1;
        Ok(value)
    }

    fn compat(&mut self, span: Span, text: impl Into<String>) {
        self.out.edits.push(Edit::replace(span, text));
    }

    fn runtime(&mut self, span: &Span, open: &str, close: &str) {
        self.out.edits.extend(wrap(span, open, close));
    }

    // ---- 名字 ----

    /// 变量名。Luau 只认 ASCII 标识符，其余按字节换成唯一的 ASCII 名。
    fn variable(&mut self, lexeme: Lexeme) -> Parse<&'s str> {
        let name = self.text(lexeme);
        if name.starts_with(RESERVED) {
            return Err((
                lexeme.start,
                format!(
                    "`{name}` is reserved: names starting with `{RESERVED}` belong to the host"
                ),
            ));
        }
        if !name.is_ascii() {
            self.compat(lexeme.start..lexeme.end, mangled(name));
        }
        Ok(name)
    }

    fn declare(&mut self, lexeme: Lexeme) -> Parse<()> {
        let name = self.variable(lexeme)?;
        self.locals.push((name, lexeme.start));
        Ok(())
    }

    /// 名字指向的局部变量：声明位置，以及是不是当前函数自己的。
    fn local(&self, name: &str) -> Option<(usize, bool)> {
        let at = self.locals.iter().rposition(|(local, _)| *local == name)?;
        let own = self.functions.last().map_or(0, |scope| scope.locals);
        Some((self.locals[at].1, at >= own))
    }

    /// 从 `from` 读到这里的记号去掉外层括号后是不是单独一个名字。
    fn sole_name(&self, from: usize) -> Option<Lexeme> {
        let mut tokens = &self.tokens[from..self.at];
        while let [open, inner @ .., _] = tokens {
            if self.text(*open) != "(" {
                break;
            }
            tokens = inner;
        }
        match tokens {
            [name] if name.token == Token::Name => Some(*name),
            _ => None,
        }
    }

    /// 记下被内层函数改写的局部变量。
    fn assigned(&mut self, name: Option<Lexeme>) {
        if let Some((declared, false)) = name.and_then(|name| self.local(self.text(name))) {
            self.reassigned.insert(declared);
        }
    }

    fn reference(&mut self, lexeme: Lexeme) -> Parse<Kind> {
        let name = self.variable(lexeme)?;
        match self.local(name) {
            Some((declared, _)) => {
                self.out.uses.push(Capture {
                    name: name.to_owned(),
                    at: lexeme.start,
                    kind: CaptureKind::Local,
                    declared,
                });
                Ok(Kind::Other)
            }
            None => Ok(Kind::Global(name.to_owned())),
        }
    }

    fn resolve_types(&mut self) {
        for (name, at) in std::mem::take(&mut self.type_uses) {
            let declared = self
                .types
                .iter()
                .filter(|item| item.name == name && item.scope.contains(&at))
                .min_by_key(|item| item.scope.end - item.scope.start);
            if let Some(item) = declared {
                self.out.uses.push(Capture {
                    name: name.to_owned(),
                    at,
                    kind: CaptureKind::Type,
                    declared: item.at,
                });
            }
        }
        self.out.uses.sort_by_key(|item| item.at);
    }

    // ---- 语句 ----

    fn block_follow(&self) -> bool {
        self.current().token == Token::Eof
            || ["else", "elseif", "end", "until"]
                .iter()
                .any(|word| self.is(word))
    }

    /// 语句块。`body` 表示它就是循环体，末尾的标签相当于 `continue` 的落点。
    fn block(&mut self, body: bool) -> Parse<()> {
        let scope = self.locals.len();
        self.block_open(body)?;
        self.locals.truncate(scope);
        Ok(())
    }

    fn block_open(&mut self, body: bool) -> Parse<()> {
        self.enter()?;
        self.blocks += 1;
        let start = self.current().start;
        let first = self.at;
        let outer = std::mem::take(&mut self.nested);
        let types = self.types.len();
        // 块尾的标签：后面只剩标签与分号。
        let mut trailing: Vec<&'s str> = Vec::new();
        while !self.block_follow() {
            if self.accept(";") {
                continue;
            }
            if self.is("::") {
                let open = self.advance();
                let label = self.name("a label name")?;
                let close = self.expect("::")?;
                self.compat(open.start..close.end, "");
                trailing.push(self.text(label));
                continue;
            }
            trailing.clear();
            self.out.statements += usize::from(self.blocks == 1);
            if self.statement()? {
                while self.accept(";") {}
                if !self.block_follow() {
                    return self.unexpected("the end of the block after the last statement");
                }
            }
        }
        if body {
            let gotos = self
                .functions
                .last_mut()
                .and_then(|scope| scope.loops.last_mut())
                .map(std::mem::take)
                .unwrap_or_default();
            for (label, span) in gotos {
                if !trailing.contains(&label.as_str()) {
                    return Err(unsupported_goto(&label, span.start));
                }
                self.compat(span, "do continue end");
            }
        }
        // 类型别名在整个块里可见，包括声明之前。
        let end = self.current().start;
        for item in &mut self.types[types..] {
            if item.scope.end == usize::MAX {
                item.scope = start..end.max(start + 1);
            }
        }
        let tokens = self.at - first;
        let own = tokens - self.nested;
        self.nested = outer + tokens;
        if own > LONG_BLOCK {
            // 每 8 个记号约合一个单位。
            let text = format!(" __synap_charge({}); ", own * 128);
            self.out.edits.push(Edit::runtime(start..start, text, 0));
        }
        self.blocks -= 1;
        self.depth -= 1;
        Ok(())
    }

    /// 返回这条语句是否必须是块里的最后一条。
    fn statement(&mut self) -> Parse<bool> {
        let start = self.current();
        match self.text(start) {
            "if" if start.token == Token::Reserved => {
                self.advance();
                self.expression(0)?;
                self.expect("then")?;
                self.block(false)?;
                loop {
                    if self.accept("elseif") {
                        self.expression(0)?;
                        self.expect("then")?;
                        self.block(false)?;
                    } else if self.accept("else") {
                        self.block(false)?;
                        self.close("end", start.start)?;
                        break;
                    } else {
                        self.close("end", start.start)?;
                        break;
                    }
                }
            }
            "while" if start.token == Token::Reserved => {
                self.advance();
                self.expression(0)?;
                self.expect("do")?;
                self.loop_body(start)?;
            }
            "do" if start.token == Token::Reserved => {
                self.advance();
                self.block(false)?;
                self.close("end", start.start)?;
            }
            "for" if start.token == Token::Reserved => self.for_loop()?,
            "repeat" if start.token == Token::Reserved => {
                self.advance();
                let scope = self.locals.len();
                self.push_loop();
                // `until` 的条件看得见循环体里的局部变量。
                self.block_open(true)?;
                self.pop_loop();
                self.close("until", start.start)?;
                self.expression(0)?;
                self.locals.truncate(scope);
            }
            "function" if start.token == Token::Reserved => self.function_statement(start.start)?,
            "local" if start.token == Token::Reserved => {
                self.advance();
                self.local_statement(start.start)?;
            }
            "return" if start.token == Token::Reserved => {
                self.advance();
                if !self.block_follow() && !self.is(";") {
                    self.expression_list()?;
                }
                return Ok(true);
            }
            "break" if start.token == Token::Reserved => {
                self.advance();
                return Ok(true);
            }
            "goto" if self.ahead(1).token == Token::Name => {
                self.advance();
                let label = self.advance();
                let name = self.text(label).to_owned();
                match self.functions.last_mut().and_then(|f| f.loops.last_mut()) {
                    Some(gotos) => gotos.push((name, start.start..label.end)),
                    None => return Err(unsupported_goto(&name, start.start)),
                }
            }
            _ if start.token == Token::Attribute || self.is("@[") => {
                self.attributes()?;
                if self.is("function") {
                    self.function_statement(start.start)?;
                } else {
                    if !self.accept("local") {
                        self.contextual("const")?;
                    }
                    if !self.is("function") {
                        return self.unexpected("`function` after an attribute");
                    }
                    self.local_statement(start.start)?;
                }
            }
            _ => return self.expression_statement(),
        }
        Ok(false)
    }

    fn contextual(&mut self, word: &str) -> Parse<()> {
        if self.current().token == Token::Name && self.text(self.current()) == word {
            self.advance();
            Ok(())
        } else {
            self.unexpected(&format!("`{word}`"))
        }
    }

    fn expression_statement(&mut self) -> Parse<bool> {
        let start = self.current();
        let expr = self.primary(true)?;
        if matches!(expr.kind, Kind::Call(..)) {
            if let Some(item) = self
                .out
                .declarations
                .last_mut()
                .filter(|item| item.span == expr.span)
            {
                item.top_level = self.blocks == 1 && self.functions.len() == 1;
            }
            return Ok(false);
        }
        if matches!(self.place.access, Access::Itself) {
            self.assigned(self.place.name);
        }
        if self.is(",") || self.is("=") {
            let mut places = vec![self.place.clone()];
            while self.accept(",") {
                self.primary(true)?;
                if matches!(self.place.access, Access::Itself) {
                    self.assigned(self.place.name);
                }
                places.push(self.place.clone());
                if places.len() > MAX_TARGETS {
                    return Err((
                        start.start,
                        format!("more than {MAX_TARGETS} targets in one assignment; split it"),
                    ));
                }
            }
            let equals = self.expect("=")?;
            self.expression_list()?;
            if places.len() > 1 {
                self.assign_backwards(start.start, &places, equals);
            }
            return Ok(false);
        }
        for op in ["+=", "-=", "*=", "/=", "//=", "%=", "^=", "..="] {
            if self.accept(op) {
                let value = self.expression(0)?;
                if op == "..=" && !value.is_text() {
                    self.runtime(&value.span, " __synap_text(", ")");
                }
                return Ok(false);
            }
        }
        let next = self.current();
        let word = if expr.span == (start.start..start.end) {
            self.text(start)
        } else {
            ""
        };
        match word {
            "type" if next.token == Token::Name || self.is("function") => self.type_alias(start)?,
            "export" if next.token == Token::Name && self.text(next) == "type" => {
                self.advance();
                self.type_alias(start)?;
            }
            "const" if next.token == Token::Name || self.is("function") => {
                self.local_statement(start.start)?;
            }
            "continue" => return Ok(true),
            _ => return self.unexpected("an assignment or a function call"),
        }
        Ok(false)
    }

    /// 旧 VM 的多重赋值先求出全部的值，再从右往左写。Luau 从左往右写，还会边求值边写局部变量。
    /// 目标是同一处（`t[i], t[j]` 在 `i == j` 时），或后面的值会改动前面的目标时，结果就不同。
    /// 改写成先把目标和值都求出来，再按旧次序写：
    ///
    /// `t[i], u.x = a, b` → `do local o0, k0, o1 = t, i, u local v0, v1 = a, b o1.x = v1 o0[k0] = v0 end`
    fn assign_backwards(&mut self, start: usize, places: &[Place], equals: Lexeme) {
        // 本函数的局部变量留到写入时再读，和旧 VM 一样。排在右边的目标先写，
        // 会改到它时就得先存下来。
        let late = |name: Option<Lexeme>, index: usize| {
            let name = self.text(name?);
            let own = matches!(self.local(name), Some((_, true)));
            let overwritten = places[index + 1..].iter().any(|place| {
                matches!(place.access, Access::Itself)
                    && place.name.is_some_and(|other| self.text(other) == name)
            });
            (own && !overwritten).then(|| mangled(name))
        };
        let (mut slots, mut values, mut stores) = (Vec::new(), Vec::new(), String::new());
        let (mut edits, mut dropped) = (Vec::new(), Vec::new());
        for (index, place) in places.iter().enumerate() {
            slots.push(format!("__synap_o{index}"));
            values.push(format!("__synap_v{index}"));
            let object = late(place.name, index).unwrap_or_else(|| slots[slots.len() - 1].clone());
            let target = match &place.access {
                Access::Itself => mangled(place.name.map_or("", |name| self.text(name))),
                Access::Field(span, name) => {
                    dropped.push(span.clone());
                    match self.text(*name) {
                        name if name.is_ascii() => format!("{object}.{name}"),
                        name => format!("{object}[\"{name}\"]"),
                    }
                }
                Access::Index(open, close, key) => {
                    edits.push(Edit::runtime(open.start..open.end, ", ", 0));
                    edits.push(Edit::runtime(close.start..close.end, "", 0));
                    slots.push(format!("__synap_k{index}"));
                    let key = late(*key, index).unwrap_or_else(|| slots[slots.len() - 1].clone());
                    format!("{object}[{key}]")
                }
            };
            stores.insert_str(0, &format!(" {target} = __synap_v{index}"));
        }
        let end = self.previous_end();
        edits.extend([
            Edit::runtime(
                start..start,
                format!(" do local {} = ", slots.join(", ")),
                1,
            ),
            Edit::runtime(
                equals.start..equals.end,
                format!(" local {} = ", values.join(", ")),
                0,
            ),
            Edit::runtime(end..end, format!("{stores} end "), -1),
        ]);
        // 非 ASCII 的字段名已经有一处改写，换成删去。
        let first = self
            .out
            .edits
            .iter()
            .rposition(|edit| edit.span.start < start);
        let mut tail = self.out.edits.split_off(first.map_or(0, |at| at + 1));
        tail.retain(|edit| edit.audience != Audience::Runtime || !dropped.contains(&edit.span));
        edits.extend(dropped.into_iter().map(|span| Edit::runtime(span, "", 0)));
        self.out.edits.extend(tail.into_iter().chain(edits));
    }

    fn push_loop(&mut self) {
        self.functions
            .last_mut()
            .expect("the chunk is a function")
            .loops
            .push(Vec::new());
    }

    fn pop_loop(&mut self) {
        self.functions
            .last_mut()
            .expect("the chunk is a function")
            .loops
            .pop();
    }

    fn loop_body(&mut self, start: Lexeme) -> Parse<()> {
        self.push_loop();
        self.block(true)?;
        self.pop_loop();
        self.close("end", start.start)?;
        Ok(())
    }

    fn for_loop(&mut self) -> Parse<()> {
        let start = self.advance();
        let mut names = vec![self.binding()?];
        if self.accept("=") {
            self.expression(0)?;
            self.expect(",")?;
            self.expression(0)?;
            if self.accept(",") {
                let from = self.at;
                let step = self.expression(0)?;
                let nonzero = matches!(self.constant(from), Some(true))
                    && crate::number::parse(self.text(self.tokens[self.at - 1]).as_bytes())
                        .is_some_and(|value| value != 0.0);
                if !nonzero {
                    self.runtime(&step.span, " __synap_step(", ")");
                }
            }
        } else {
            while self.accept(",") {
                names.push(self.binding()?);
            }
            self.expect("in")?;
            let values = self.expression_list()?;
            let sorted = matches!(values.as_slice(), [Expr { kind: Kind::Call(callee, _), .. }]
                if matches!(&callee.kind, Kind::Global(name) if name == "pairs" || name == "ipairs"));
            if let (false, Some(first), Some(last)) = (sorted, values.first(), values.last()) {
                self.runtime(&(first.span.start..last.span.end), " __synap_iter(", ")");
            }
        }
        self.expect("do")?;
        let scope = self.locals.len();
        for name in names {
            self.declare(name)?;
        }
        self.loop_body(start)?;
        self.locals.truncate(scope);
        Ok(())
    }

    /// `function a.b:c() end`。
    fn function_statement(&mut self, start: usize) -> Parse<()> {
        let keyword = self.expect("function")?;
        let name = self.name("a function name")?;
        self.reference(name)?;
        if !self.is(".") && !self.is(":") {
            self.assigned(Some(name));
        }
        let mut method = false;
        while !method && (self.is(".") || self.is(":")) {
            method = self.is(":");
            self.advance();
            let name = self.name("a field name")?;
            self.ascii_only(name)?;
        }
        self.function_body(keyword, start, method)?;
        Ok(())
    }

    fn ascii_only(&self, lexeme: Lexeme) -> Parse<()> {
        let name = self.text(lexeme);
        if name.is_ascii() {
            return Ok(());
        }
        Err((
            lexeme.start,
            format!(
                "method and type names must be ASCII in Luau; write `[\"{name}\"]` or rename it"
            ),
        ))
    }

    /// `local` 或 `const` 之后的部分。
    fn local_statement(&mut self, start: usize) -> Parse<()> {
        if self.is("function") {
            let keyword = self.advance();
            let name = self.name("a function name")?;
            self.declare(name)?;
            self.function_body(keyword, start, false)?;
            return Ok(());
        }
        let mut names = vec![self.binding()?];
        while self.accept(",") {
            names.push(self.binding()?);
        }
        if self.accept("=") {
            self.expression_list()?;
        }
        for name in names {
            self.declare(name)?;
        }
        Ok(())
    }

    fn binding(&mut self) -> Parse<Lexeme> {
        let name = self.name("a variable name")?;
        if self.accept(":") {
            self.type_expr()?;
        }
        Ok(name)
    }

    // ---- 表达式 ----

    fn expression_list(&mut self) -> Parse<Vec<Expr>> {
        let mut list = vec![self.expression(0)?];
        while self.accept(",") {
            list.push(self.expression(0)?);
        }
        Ok(list)
    }

    fn expression(&mut self, limit: u8) -> Parse<Expr> {
        self.enter()?;
        let start = self.current().start;
        let length = self.is("#");
        let mut left = if length || self.is("not") || self.is("-") {
            let at = self.advance();
            let operand = self.expression(UNARY)?;
            let span = start..operand.span.end;
            // 带空洞的表有不止一个合法长度，两台 VM 取到的可能不同。
            if length && !operand.is_text() {
                self.runtime(&span, " __synap_len(", ")");
                self.out.edits.push(Edit::runtime(at.start..at.end, "", 0));
            }
            Expr {
                span,
                kind: Kind::Other,
            }
        } else {
            self.assertion()?
        };
        loop {
            let op = self.current();
            if !matches!(op.token, Token::Reserved | Token::Symbol) {
                break;
            }
            let op = self.text(op);
            let Some((priority, right)) = binary(op).filter(|(left, _)| *left > limit) else {
                break;
            };
            self.advance();
            let right = self.expression(right)?;
            let span = start..right.span.end;
            let mut kind = Kind::Other;
            debug_assert!(priority > limit);
            match op {
                // 旧 VM 把数字写成 %.14g。操作数先转文本，拼接结果和原来一样。
                ".." => {
                    for operand in [&left, &right] {
                        if !operand.is_text() {
                            self.runtime(&operand.span, " __synap_text(", ")");
                        }
                    }
                    kind = Kind::Text;
                }
                // Luau 对常数指数另有捷径，末位和旧 VM 不同。
                "^" => self.runtime(&right.span, " __synap_exponent(", ")"),
                _ => {}
            }
            left = Expr { span, kind };
        }
        self.depth -= 1;
        Ok(left)
    }

    fn assertion(&mut self) -> Parse<Expr> {
        let expr = self.simple()?;
        // `x = f() ::continue::` 是标签，不是类型断言。
        let label = self.ahead(1).token == Token::Name && self.is_at(2, "::");
        if !self.is("::") || label {
            return Ok(expr);
        }
        self.advance();
        self.type_expr()?;
        Ok(Expr {
            span: expr.span.start..self.previous_end(),
            kind: Kind::Wrapped(Box::new(expr)),
        })
    }

    fn simple(&mut self) -> Parse<Expr> {
        let start = self.current();
        let done = |kind| Expr {
            span: start.start..start.end,
            kind,
        };
        match start.token {
            Token::Number => {
                self.advance();
                self.number(start)?;
                Ok(done(Kind::Other))
            }
            Token::Quoted | Token::Raw => Ok(self.string()),
            Token::Interp { open: true, close } => {
                self.advance();
                let mut close = close;
                while !close {
                    self.expression(0)?;
                    let Token::Interp {
                        open: false,
                        close: last,
                    } = self.current().token
                    else {
                        return self.unexpected("`}` in the interpolated string");
                    };
                    self.advance();
                    close = last;
                }
                Ok(Expr {
                    span: start.start..self.previous_end(),
                    kind: Kind::Text,
                })
            }
            Token::Attribute => self.attributed_function(start),
            Token::Reserved | Token::Symbol => match self.text(start) {
                "@[" => self.attributed_function(start),
                "nil" => {
                    self.advance();
                    Ok(done(Kind::Other))
                }
                word @ ("true" | "false") => {
                    self.advance();
                    Ok(done(Kind::Bool(word == "true")))
                }
                "..." => {
                    self.advance();
                    if !self.functions.last().is_some_and(|scope| scope.vararg) {
                        return Err((
                            start.start,
                            "cannot use `...` outside of a vararg function".to_owned(),
                        ));
                    }
                    Ok(done(Kind::Other))
                }
                "function" => {
                    self.advance();
                    self.function_body(start, start.start, false)
                }
                "{" => self.table(),
                "if" => self.if_expression(),
                _ => self.primary(false),
            },
            _ => self.primary(false),
        }
    }

    fn number(&mut self, lexeme: Lexeme) -> Parse<()> {
        let text = self.text(lexeme).replace('_', "").to_ascii_lowercase();
        let value = crate::number::parse(text.as_bytes()).ok_or_else(|| {
            (
                lexeme.start,
                format!("malformed number `{}`", self.text(lexeme)),
            )
        })?;
        let hex = text.starts_with("0x");
        // Luau 不认识十六进制浮点，长十六进制整数的舍入也不同。
        let foreign = hex && (text.contains(['.', 'p']) || text.len() > 15);
        // 编译器用 C 库读小数点，它随进程的区域设置变化。
        if foreign || (!hex && text.contains('.')) {
            self.out.edits.push(Edit {
                audience: if foreign {
                    Audience::Both
                } else {
                    Audience::Runtime
                },
                ..Edit::replace(
                    lexeme.start..lexeme.end,
                    crate::number::exact_literal(value),
                )
            });
        }
        Ok(())
    }

    fn string(&mut self) -> Expr {
        let lexeme = self.advance();
        let value = cook(self.text(lexeme), lexeme.token == Token::Raw);
        Expr {
            span: lexeme.start..lexeme.end,
            kind: value.map_or(Kind::Text, Kind::Str),
        }
    }

    fn if_expression(&mut self) -> Parse<Expr> {
        let start = self.advance();
        loop {
            self.expression(0)?;
            self.expect("then")?;
            self.expression(0)?;
            if !self.accept("elseif") {
                break;
            }
        }
        self.expect("else")?;
        let last = self.expression(0)?;
        Ok(Expr {
            span: start.start..last.span.end,
            kind: Kind::Other,
        })
    }

    /// 从 `from` 读到这里的记号是不是常量：`Some(true)` 一定是，`Some(false)` 可能是。
    fn constant(&self, from: usize) -> Option<bool> {
        let tokens = &self.tokens[from..self.at];
        let literal = |lexeme: &Lexeme| match lexeme.token {
            Token::Number | Token::Quoted | Token::Raw => true,
            Token::Reserved => matches!(self.text(*lexeme), "nil" | "true" | "false"),
            _ => false,
        };
        let possible = tokens.iter().all(|lexeme| {
            literal(lexeme)
                || match lexeme.token {
                    Token::Reserved => matches!(self.text(*lexeme), "and" | "or" | "not"),
                    Token::Symbol => !matches!(self.text(*lexeme), "{" | "}" | "..."),
                    _ => false,
                }
        });
        possible.then(|| match tokens {
            [one] => literal(one),
            [sign, number] => self.text(*sign) == "-" && number.token == Token::Number,
            _ => false,
        })
    }

    fn table(&mut self) -> Parse<Expr> {
        let open = self.expect("{")?;
        let mut fields = Vec::new();
        // 旧 VM 先写值是常量的字段，再按次序写其余的；Luau 全按次序写。同一个键写两次时，
        // 只要常量在后面，结果就不同。`settled` 是值不是常量的键，`computed_keys` 是运行时才知道的键，
        // 连同它之前已有几个 `later`。
        let mut position = 0;
        let mut settled = HashSet::new();
        let mut computed_keys: Vec<(Option<Lexeme>, Span, Span, usize)> = Vec::new();
        let mut later: Vec<String> = Vec::new();
        while !self.is("}") {
            let start = self.current();
            let mut computed = false;
            let mut key = None;
            let mut name = None;
            let mut index_key = None;
            let mut literal = None;
            if self.accept("[") {
                let from = self.at;
                let index = self.expression(0)?;
                if self.constant(from) == Some(true) {
                    literal = match &index.kind {
                        Kind::Bool(value) => Some(value.to_string()),
                        Kind::Str(_) => None,
                        _ => crate::number::parse(self.source[index.span.clone()].as_bytes())
                            .map(crate::number::exact_literal),
                    };
                }
                index_key = Some((self.sole_name(from), index.span.clone()));
                self.close("]", start.start)?;
                self.expect("=")?;
                name = match &index.inner().kind {
                    Kind::Str(text) => Some(text.clone()),
                    _ => None,
                };
                computed = name.is_none();
            } else if start.token == Token::Name && self.is_at(1, "=") {
                self.advance();
                self.advance();
                let span = start.start..start.end;
                let text = self.text(start);
                if !text.is_ascii() {
                    self.compat(span.clone(), format!("[\"{text}\"]"));
                }
                key = Some(span);
                name = Some(text.to_owned());
            } else {
                position += 1;
                literal = Some(position.to_string());
            }
            let from = self.at;
            let value = self.expression(0)?;
            let constant = self.constant(from);
            match name.as_deref().map(quoted).or(literal) {
                Some(literal) => {
                    if constant.is_some() {
                        if settled.contains(&literal) {
                            return Err((
                                start.start,
                                format!("table sets key {literal} twice; remove one of them"),
                            ));
                        }
                        if !computed_keys.is_empty() {
                            later.push(literal.clone());
                        }
                    }
                    if constant != Some(true) {
                        settled.insert(literal);
                    }
                }
                None => computed_keys.extend(
                    index_key.map(|(name, span)| (name, span, value.span.clone(), later.len())),
                ),
            }
            if value.kind == Kind::Function {
                // 刚读完的函数总在最后。
                if let Some(site) = self.out.functions.last_mut() {
                    site.key = key;
                }
            }
            fields.push(Field {
                name,
                computed,
                value,
            });
            if !self.accept(",") && !self.accept(";") {
                break;
            }
        }
        let close = self.close("}", open.start)?;
        if computed_keys.len().saturating_mul(later.len()) > MAX_KEY_CHECKS {
            return Err((
                open.start,
                "too many computed keys before constant fields in one table; put the computed keys last"
                    .to_owned(),
            ));
        }
        for (name, key, value, from) in computed_keys {
            if from < later.len() {
                let later: String = later[from..]
                    .iter()
                    .map(|key| format!("[{key}]=1,"))
                    .collect();
                let name = name.map(|name| self.text(name));
                if let Some(name) = name.filter(|name| matches!(self.local(name), Some((_, true))))
                {
                    // 键是局部变量时，旧 VM 求完值才读它。
                    let close = format!(", {}, {{{later}}})", mangled(name));
                    self.runtime(&value, " __synap_field(", &close);
                } else {
                    self.runtime(&key, " __synap_key(", &format!(", {{{later}}})"));
                }
            }
        }
        Ok(Expr {
            span: open.start..close.end,
            kind: Kind::Table(fields),
        })
    }

    fn primary(&mut self, statement: bool) -> Parse<Expr> {
        let (start, first) = (self.current(), self.at);
        let mut expr = if self.accept("(") {
            let inner = self.expression(0)?;
            let close = self.close(")", start.start)?;
            Expr {
                span: start.start..close.end,
                kind: Kind::Wrapped(Box::new(inner)),
            }
        } else if start.token == Token::Name {
            self.advance();
            Expr {
                span: start.start..start.end,
                kind: self.reference(start)?,
            }
        } else {
            return self.unexpected(if statement {
                "a statement"
            } else {
                "an expression"
            });
        };
        let mut host = None;
        let mut place = Place {
            name: (start.token == Token::Name).then_some(start),
            access: Access::Itself,
        };
        loop {
            let next = self.current();
            let direct = self.sole_name(first);
            let mut callee = None;
            let called = host.take();
            if self.accept(".") {
                let name = self.name("a field name")?;
                let text = self.text(name);
                if matches!(&expr.kind, Kind::Global(global) if global == "ui") {
                    host = HOST_CALLS.into_iter().find(|item| *item == text);
                }
                if !text.is_ascii() {
                    for audience in [Audience::Runtime, Audience::Analysis] {
                        self.out.edits.push(Edit {
                            audience,
                            ..Edit::replace(next.start..name.end, format!("[\"{text}\"]"))
                        });
                    }
                }
                place = Place {
                    name: direct,
                    access: Access::Field(next.start..name.end, name),
                };
            } else if self.accept("[") {
                let from = self.at;
                self.expression(0)?;
                let key = self.sole_name(from);
                let close = self.close("]", next.start)?;
                place = Place {
                    name: direct,
                    access: Access::Index(next, close, key),
                };
            } else if self.is("<") && self.is_at(1, "<") {
                self.advance();
                self.type_arguments()?;
                self.expect(">")?;
            } else if self.accept(":") {
                let name = self.name("a method name")?;
                self.ascii_only(name)?;
                if self.is("<") && self.is_at(1, "<") {
                    self.advance();
                    self.type_arguments()?;
                    self.expect(">")?;
                }
                let args = self.arguments(self.previous_end())?;
                let local = direct.filter(|_| !args.is_empty());
                if let Some((declared, true)) = local.and_then(|name| self.local(self.text(name))) {
                    self.receivers.push((declared, expr.span.clone()));
                }
                callee = Some(args);
            } else if self.is("(")
                || self.is("{")
                || matches!(next.token, Token::Quoted | Token::Raw)
            {
                callee = Some(self.arguments(expr.span.end)?);
            } else {
                break;
            }
            let span = expr.span.start..self.previous_end();
            if let (Some(name), Some(args), false) = (called, &callee, self.is_method(next)) {
                self.out.host_calls.push(HostCall {
                    name,
                    callee: expr.span.clone(),
                    args: args.clone(),
                });
            }
            expr = match callee {
                Some(args) => self.call(expr, args, span, self.is_method(next)),
                None => Expr {
                    span,
                    kind: Kind::Other,
                },
            };
        }
        self.place = place;
        Ok(expr)
    }

    fn is_method(&self, lexeme: Lexeme) -> bool {
        self.text(lexeme) == ":"
    }

    fn arguments(&mut self, callee_end: usize) -> Parse<Vec<Expr>> {
        let open = self.current();
        if matches!(open.token, Token::Quoted | Token::Raw) {
            return Ok(vec![self.string()]);
        }
        if self.is("{") {
            return Ok(vec![self.table()?]);
        }
        self.expect("(")?;
        // 旧 VM 会把下一行的 `(` 接成调用，Luau 当成新语句。含义不同，不替作者选。
        if self.source[callee_end..open.start].contains('\n') {
            return Err((
                open.start,
                "ambiguous `(` on a new line: put it on the line of the called expression, or separate the statements with `;`"
                    .to_owned(),
            ));
        }
        let args = if self.is(")") {
            Vec::new()
        } else {
            self.expression_list()?
        };
        self.close(")", open.start)?;
        Ok(args)
    }

    fn call(&mut self, callee: Expr, args: Vec<Expr>, span: Span, method: bool) -> Expr {
        if let (Kind::Call(keyword, id), [spec], false) = (&callee.kind, args.as_slice(), method) {
            if let (Kind::Global(name), [id]) = (&keyword.kind, id.as_slice()) {
                if crate::manifest::KEYWORDS.contains(&name.as_str()) {
                    self.out.declarations.push(Declaration {
                        keyword: name.clone(),
                        keyword_span: keyword.span.clone(),
                        id: id.clone(),
                        spec: spec.clone(),
                        span: span.clone(),
                        top_level: false,
                    });
                }
            }
        }
        // 只需要认出 `keyword "id" {}`；更深的调用链不保留，免得析构时递归过深。
        let kind = match &callee.kind {
            Kind::Global(_) if !method => Kind::Call(Box::new(callee), args),
            _ => Kind::Call(
                Box::new(Expr {
                    span: callee.span,
                    kind: Kind::Other,
                }),
                Vec::new(),
            ),
        };
        Expr { span, kind }
    }

    // ---- 函数 ----

    fn attributes(&mut self) -> Parse<()> {
        loop {
            if self.current().token == Token::Attribute {
                self.advance();
            } else if self.is("@[") {
                let open = self.advance();
                loop {
                    self.name("an attribute name")?;
                    if self.is("(")
                        || self.is("{")
                        || matches!(self.current().token, Token::Quoted | Token::Raw)
                    {
                        self.arguments(self.current().start)?;
                    }
                    if !self.accept(",") {
                        break;
                    }
                }
                self.close("]", open.start)?;
            } else {
                return Ok(());
            }
        }
    }

    fn attributed_function(&mut self, start: Lexeme) -> Parse<Expr> {
        self.attributes()?;
        let keyword = self.expect("function")?;
        self.function_body(keyword, start.start, false)
    }

    /// `function` 之后的泛型、参数、返回类型和函数体。
    fn function_body(&mut self, keyword: Lexeme, start: usize, method: bool) -> Parse<Expr> {
        self.enter()?;
        let types = self.types.len();
        if self.is("<") {
            self.generics(false)?;
        }
        let open = self.expect("(")?;
        let mut names = Vec::new();
        let mut vararg = false;
        while !self.is(")") {
            if self.accept("...") {
                vararg = true;
                if self.accept(":") && !self.type_pack()? {
                    self.type_expr()?;
                }
                break;
            }
            names.push(self.binding()?);
            if !self.accept(",") {
                break;
            }
        }
        self.close(")", open.start)?;
        if self.accept(":") {
            self.return_type()?;
        }
        let scope = self.locals.len();
        if method {
            self.locals.push(("self", keyword.start));
        }
        for name in names {
            self.declare(name)?;
        }
        self.functions.push(Scope {
            vararg,
            locals: scope,
            loops: Vec::new(),
        });
        self.block(false)?;
        self.functions.pop();
        self.locals.truncate(scope);
        let end = self.close("end", keyword.start)?;
        self.scope_types(types, start..end.end);
        self.depth -= 1;
        self.out.functions.push(FunctionSite {
            span: start..end.end,
            key: None,
        });
        Ok(Expr {
            span: start..end.end,
            kind: Kind::Function,
        })
    }

    // ---- 类型 ----

    /// 泛型参数只在自己的函数或别名里可见。
    fn scope_types(&mut self, from: usize, span: Span) {
        for item in &mut self.types[from..] {
            if item.scope.end == 0 {
                item.scope = span.clone();
            }
        }
    }

    fn generics(&mut self, defaults: bool) -> Parse<()> {
        let open = self.expect("<")?;
        loop {
            let name = self.name("a generic type name")?;
            self.ascii_only(name)?;
            self.types.push(TypeDeclaration {
                name: self.text(name).to_owned(),
                at: name.start,
                scope: 0..0,
            });
            let pack = self.accept("...");
            if defaults && self.accept("=") {
                if pack {
                    if !self.type_pack()? {
                        self.type_or_pack()?;
                    }
                } else {
                    self.type_expr()?;
                }
            }
            if !self.accept(",") {
                break;
            }
        }
        self.close(">", open.start)?;
        Ok(())
    }

    fn type_alias(&mut self, start: Lexeme) -> Parse<()> {
        let types = self.types.len();
        let function = self.current();
        let is_function = self.accept("function");
        let name = self.name("a type name")?;
        self.ascii_only(name)?;
        if is_function {
            // 类型函数在分析期运行，看不见外层局部变量。
            let locals = std::mem::take(&mut self.locals);
            self.function_body(function, start.start, false)?;
            self.locals = locals;
        } else {
            if self.is("<") {
                self.generics(true)?;
            }
            self.expect("=")?;
            self.type_expr()?;
            self.scope_types(types, start.start..self.previous_end());
        }
        self.types.push(TypeDeclaration {
            name: self.text(name).to_owned(),
            at: name.start,
            scope: 0..usize::MAX,
        });
        Ok(())
    }

    fn type_expr(&mut self) -> Parse<()> {
        self.nested(|this| {
            if !this.is("|") && !this.is("&") {
                this.simple_type()?;
            }
            this.type_suffix()
        })
    }

    fn type_suffix(&mut self) -> Parse<()> {
        loop {
            if self.accept("|") || self.accept("&") {
                self.nested(Self::simple_type)?;
            } else if !self.accept("?") {
                return Ok(());
            }
        }
    }

    /// `...T` 或 `T...`。不是类型包时不动，返回 `false`。
    fn type_pack(&mut self) -> Parse<bool> {
        if self.accept("...") {
            self.type_expr()?;
            return Ok(true);
        }
        if self.current().token == Token::Name && self.is_at(1, "...") {
            let name = self.advance();
            self.type_uses.push((self.text(name), name.start));
            self.advance();
            return Ok(true);
        }
        Ok(false)
    }

    fn type_or_pack(&mut self) -> Parse<()> {
        // 括号里的类型列表与函数类型同形，`simple_type` 都接受。
        self.nested(Self::simple_type)?;
        self.type_suffix()
    }

    fn type_arguments(&mut self) -> Parse<()> {
        let open = self.expect("<")?;
        while !self.is(">") {
            if !self.type_pack()? {
                self.type_or_pack()?;
            }
            if !self.accept(",") {
                break;
            }
        }
        self.close(">", open.start)?;
        Ok(())
    }

    /// 括号里的 `a: T, U, ...V`。
    fn type_list(&mut self) -> Parse<()> {
        let open = self.expect("(")?;
        while !self.is(")") {
            if self.type_pack()? {
                break;
            }
            if self.current().token == Token::Name && self.is_at(1, ":") {
                let name = self.advance();
                self.ascii_only(name)?;
                self.advance();
            }
            self.type_expr()?;
            if !self.accept(",") {
                break;
            }
        }
        self.close(")", open.start)?;
        Ok(())
    }

    fn return_type(&mut self) -> Parse<()> {
        self.nested(|this| {
            if this.is("(") {
                this.type_list()?;
                if this.accept("->") {
                    return this.return_type();
                }
                return this.type_suffix();
            }
            if !this.type_pack()? {
                this.type_expr()?;
            }
            Ok(())
        })
    }

    fn simple_type(&mut self) -> Parse<()> {
        let start = self.current();
        match start.token {
            Token::Quoted | Token::Raw => {
                self.advance();
                return Ok(());
            }
            Token::Name => {
                self.advance();
                if self.text(start) == "typeof" && self.is("(") {
                    self.advance();
                    self.expression(0)?;
                    self.close(")", start.start)?;
                    return Ok(());
                }
                self.ascii_only(start)?;
                if self.accept(".") {
                    // `module.Type`：前缀是局部变量，照变量引用处理。
                    self.reference(start)?;
                    let name = self.name("a type name")?;
                    self.ascii_only(name)?;
                } else {
                    self.type_uses.push((self.text(start), start.start));
                }
                if self.is("<") {
                    self.type_arguments()?;
                }
                return Ok(());
            }
            _ => {}
        }
        if self.accept("nil") || self.accept("true") || self.accept("false") {
            return Ok(());
        }
        if self.is("{") {
            return self.table_type();
        }
        if self.is("(") || self.is("<") {
            let types = self.types.len();
            if self.is("<") {
                self.generics(false)?;
            }
            self.type_list()?;
            if self.accept("->") {
                self.return_type()?;
            }
            self.scope_types(types, start.start..self.previous_end());
            return Ok(());
        }
        self.unexpected("a type")
    }

    fn table_type(&mut self) -> Parse<()> {
        let open = self.expect("{")?;
        while !self.is("}") {
            let start = self.current();
            if start.token == Token::Name
                && matches!(self.text(start), "read" | "write")
                && !self.is_at(1, ":")
            {
                self.advance();
            }
            let start = self.current();
            if self.accept("[") {
                self.type_expr()?;
                self.close("]", start.start)?;
                self.expect(":")?;
            } else if start.token == Token::Name && self.is_at(1, ":") {
                self.advance();
                self.advance();
                let name = self.text(start);
                if !name.is_ascii() {
                    self.compat(start.start..start.end, format!("[\"{name}\"]"));
                }
            }
            self.type_expr()?;
            if !self.accept(",") && !self.accept(";") {
                break;
            }
        }
        self.close("}", open.start)?;
        Ok(())
    }
}

fn unsupported_goto(label: &str, at: usize) -> Failure {
    (
        at,
        format!(
            "`goto {label}` is not available in Luau: only a jump to the end of the innermost loop body can be kept; use `continue`, `break` or a helper function"
        ),
    )
}

#[cfg(test)]
mod tests;
