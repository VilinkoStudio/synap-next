use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{CaptureKind, Kind, Mode, Syntax};

fn parse(source: &str) -> Syntax {
    Syntax::parse(source).unwrap_or_else(|error| panic!("{error}\n{source}"))
}

/// 第一条声明里 `field` 的原文。
fn field<'s>(syntax: &'s Syntax, name: &str) -> &'s str {
    let value = syntax.declarations[0].spec.field(|key| key == name);
    syntax.text(&value.unwrap_or_else(|| panic!("`{name}` is static")).span)
}

fn captured(source: &str, name: &str) -> Vec<(String, CaptureKind)> {
    let syntax = parse(source);
    let value = syntax.declarations[0].spec.field(|key| key == name);
    let captures = syntax.captures(&value.unwrap().span);
    captures
        .map(|item| (item.name.clone(), item.kind))
        .collect()
}

#[test]
fn function_ranges_ignore_text_that_only_looks_like_code() {
    let body = "function(t)\n    -- end }\n    --[==[ end ]] ]==]\n    \
                local s = [=[end, }]=] .. 'end' .. \"\\\"end\" .. `end {1 + #{ 1 }} end`\n    \
                if s then return function() return { s } end end\n  end";
    let source = format!("projection \"a/b\" {{\n  map = {body}, -- end\n  index = true,\n}}\n");
    let syntax = parse(&source);
    assert_eq!(field(&syntax, "map"), body);
    assert_eq!(field(&syntax, "index"), "true");
}

#[test]
fn same_line_functions_and_repeated_names_stay_apart() {
    let syntax = parse(
        "impl \"a/b@1\" { extract = function(r) return { extract = function() return 1 end } end, \
         set = function(r) return r end; [\"get\"] = (function(r) return r end) }",
    );
    assert_eq!(
        field(&syntax, "extract"),
        "function(r) return { extract = function() return 1 end } end"
    );
    assert_eq!(field(&syntax, "set"), "function(r) return r end");
    assert_eq!(field(&syntax, "get"), "(function(r) return r end)");
}

#[test]
fn computed_or_repeated_keys_are_never_guessed() {
    let read = |source: &str| {
        let syntax = parse(source);
        let spec = &syntax.declarations[0].spec;
        spec.field(|key| key == "map").is_some()
    };
    assert!(read("projection \"a/b\" { map = f }"));
    assert!(!read("projection \"a/b\" { map = f, [k] = g }"));
    assert!(!read("projection \"a/b\" { map = f, map = g }"));
    assert!(!read("projection \"a/b\" (spec)"));
}

#[test]
fn luau_syntax_is_understood() {
    let source = r#"--!strict
type Pair<A, B = string> = { first: A, second: B, [string]: any }
export type Fn = <T>(T, ...number) -> (T?, ...string)
local function pick<T>(items: { T }, at: number?): (T?, number)
  local n: number = at or 1
  n += 1_000 // 3
  for _, item: T in items do
    if n > 0x_ff then continue end
    return item, n
  end
  return nil, if n > 1 then n elseif n < 0 then -n else 0b11
end
schema "a/b" {
  construct = function(args: Args_a_b_1, ctx: Context): { title: string }
    local count = #args.list :: number
    return { title = `n = {if count > 1 then "many" else ({ "one" })[1]}` }
  end,
}
"#;
    let syntax = parse(source);
    assert_eq!(syntax.mode, Some(Mode::Strict));
    assert!(field(&syntax, "construct").ends_with(
        "return { title = `n = {if count > 1 then \"many\" else ({ \"one\" })[1]}` }\n  end"
    ));
    assert!(captured(source, "construct").is_empty());
}

#[test]
fn captures_follow_scopes() {
    let wrap = |body: &str| {
        format!("local up = 1\ntype Row = string\nschema \"a/b\" {{ construct = function(args)\n{body}\nend }}")
    };
    let local = |name: &str| vec![(name.to_owned(), CaptureKind::Local)];
    assert_eq!(captured(&wrap("return up"), "construct"), local("up"));
    assert_eq!(captured(&wrap("return `{up}`"), "construct"), local("up"));
    assert_eq!(captured(&wrap("up += 1"), "construct"), local("up"));
    assert_eq!(
        captured(
            &wrap("return function() return { [up] = 1 } end"),
            "construct"
        ),
        local("up")
    );
    // 同名的字段、内层局部变量、参数都不是捕获。
    for body in [
        "return args.up, { up = 1 }",
        "local up = 2 return up",
        "return (function(up) return up end)(2)",
        "for up = 1, 2 do args[up] = up end",
        "local x: up = 1",
    ] {
        assert!(captured(&wrap(body), "construct").is_empty(), "{body}");
    }
    // `local up = up` 右边仍是外层的；重复块里的局部变量在 until 里可见。
    assert_eq!(
        captured(&wrap("local up = up return up"), "construct"),
        local("up")
    );
    assert!(captured(&wrap("repeat local up = 1 until up"), "construct").is_empty());
    // 文件级类型同样不随定义走。
    assert_eq!(
        captured(&wrap("local x: { Row } = args return x"), "construct"),
        [("Row".to_owned(), CaptureKind::Type)]
    );
    assert!(captured(
        &wrap("type Row = number local x: Row = 1 return x"),
        "construct"
    )
    .is_empty());
}

#[test]
fn declarations_know_whether_they_are_top_level() {
    let syntax = parse(
        "trait \"a/a@1\" {}\ndo trait \"a/b@1\" {} end\nlocal f = function() trait \"a/c@1\" {} end\n\
         local trait2 = trait(\"a/d@1\")\nlocal impl = nil\nimpl \"a/e@1\" {}\nview(\"a/f@1\")({})\n",
    );
    let seen = syntax
        .declarations
        .iter()
        .map(|item| match &item.id.kind {
            Kind::Str(id) => (id.as_str(), item.top_level),
            _ => unreachable!(),
        })
        .collect::<Vec<_>>();
    // 被遮蔽的 `impl` 不是宿主关键字。
    assert_eq!(
        seen,
        [
            ("a/a@1", true),
            ("a/b@1", false),
            ("a/c@1", false),
            ("a/f@1", true)
        ]
    );
}

#[test]
fn positions_count_characters_and_survive_crlf() {
    let source = "-- 说明\r\nlocal 名 = 1 local = 2\r\n";
    let error = Syntax::parse(source).unwrap_err();
    assert_eq!((error.line, error.column), (2, 19));

    let syntax = parse("trait \"a/b@1\" {\r\n  doc = \"x\",\r\n}\r\n");
    let span = syntax.declarations[0].span.clone();
    assert_eq!(
        syntax.normalized(&span),
        "trait \"a/b@1\" {\n  doc = \"x\",\n}"
    );
    assert_eq!(
        syntax.whole_lines(&span),
        "trait \"a/b@1\" {\n  doc = \"x\",\n}"
    );
}

#[test]
fn rewritten_text_keeps_lines_and_maps_back() {
    let source = "\u{feff}#!shebang\nlocal 名 = 10000000000000001\nfor i = 1, 2 do\n  \
                  if i == 1 then goto continue end\n  print(名)\n  ::continue::\nend\n";
    let syntax = parse(source);
    let lines = |text: &str| text.matches('\n').count();
    assert_eq!(lines(&syntax.lowered()), lines(source));
    let (text, map) = syntax.analyzable(Vec::new());
    assert_eq!(lines(&text), lines(source));
    let at = text.find("print(").unwrap();
    assert_eq!(map.source(at), source.find("print(").unwrap());
    assert!(!text.contains("goto"));
}

#[test]
fn what_luau_cannot_keep_is_refused_before_running() {
    for (source, line, reason) in [
        (
            "local t = setmetatable({}, { __mode = \"k\" })",
            1,
            "weak tables",
        ),
        ("goto done\nlocal x\n::done::", 1, "not available in Luau"),
        ("local f = print\n(f or print)(1)", 2, "ambiguous"),
        ("local __synap_iter = 1", 1, "reserved"),
        ("local t = {\n  x = f(),\n  x = 1,\n}", 3, "key \"x\" twice"),
        ("local t = { f(), [\"x\"] = 2, [1] = 3 }", 1, "key 1 twice"),
        ("local t = { [2] = f(), 1, 2 }", 1, "key 2 twice"),
        ("local x = 1 +", 1, "expected"),
        ("local s = 'open", 1, ""),
    ] {
        let error = Syntax::parse(source).unwrap_err();
        assert_eq!(error.line, line, "{source}: {error}");
        assert!(error.message.contains(reason), "{source}: {error}");
    }
    // 这些重复的键，两台 VM 留下的值相同。
    for source in [
        "local t = { x = 1, x = 2 }",
        "local t = { x = 1, x = f() }",
        "local t = { x = f(), x = g() }",
    ] {
        Syntax::parse(source).unwrap();
    }
    let assign = |count: usize| format!("{} = 1", vec!["t.x"; count].join(", "));
    assert!(Syntax::parse(&assign(60)).is_ok());
    assert!(Syntax::parse(&assign(61)).is_err());
    let deep = format!("local x = {}1{}", "(".repeat(300), ")".repeat(300));
    assert!(Syntax::parse(&deep).is_err());
}

// ---- 与官方解析器对照 ----

fn analyzer() -> Option<PathBuf> {
    let built = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/luau-check")
        .join(format!("synap-luau-check{}", std::env::consts::EXE_SUFFIX));
    std::env::var_os("SYNAP_LUAU_CHECK")
        .map(PathBuf::from)
        .or_else(|| built.is_file().then_some(built))
}

/// 函数范围与局部变量引用：`(种类, 起点, 终点或声明位置)`，都是原文字节位置。
type Facts = BTreeSet<(&'static str, usize, usize)>;

fn official(tool: &Path, syntax: &Syntax) -> Facts {
    let (text, map) = syntax.analyzable(Vec::new());
    let mut child = Command::new(tool)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    write!(stdin, "outline - {}\n{text}\n", text.len()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let starts = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect::<Vec<_>>();
    let mut out = Facts::new();
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        let item: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(item["message"].is_null(), "official parser: {line}\n{text}");
        for kind in ["function", "local"] {
            let Some(at) = item[kind].as_array() else {
                continue;
            };
            let at = |i: usize| {
                let number = |i: usize| at[i].as_u64().unwrap() as usize;
                map.source(starts[number(i)] + number(i + 1))
            };
            out.insert((kind, at(0), at(2)));
        }
    }
    out
}

fn ours(syntax: &Syntax) -> Facts {
    let functions = syntax
        .functions
        .iter()
        .map(|site| ("function", site.span.start, site.span.end));
    let locals = syntax
        .uses
        .iter()
        .filter(|item| item.kind == CaptureKind::Local)
        .map(|item| ("local", item.at, item.declared));
    functions.chain(locals).collect()
}

#[test]
fn ranges_and_scopes_match_the_official_parser() {
    let Some(tool) = analyzer() else {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must build tools/luau-check first"
        );
        eprintln!("skipped: synap-luau-check is not built (see tools/luau-check)");
        return;
    };
    let sources = [
        crate::STDLIB,
        crate::SEARCH_PLUGIN,
        crate::AUTHORING_GUIDE,
        include_str!("../../tests/fixtures/luajit/forms.lua"),
        include_str!("../../tests/fixtures/luau_forms.lua"),
        include_str!("../../../synap-engine/src/workspace.lua"),
        include_str!("../../../synap-engine/src/terminal.lua"),
        include_str!("../../../synap-node/src/ingest/reading.lua"),
        include_str!("../../../../evals/plugins/project.lua"),
        include_str!("../../../../evals/plugins/chat.lua"),
    ];
    for source in sources {
        let syntax = parse(source);
        let (ours, official) = (ours(&syntax), official(&tool, &syntax));
        assert!(!official.is_empty());
        let show = |facts: &Facts, other: &Facts| {
            facts
                .difference(other)
                .map(|(kind, a, b)| (*kind, syntax.position(*a), syntax.position(*b)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (show(&ours, &official), show(&official, &ours)),
            (vec![], vec![])
        );
    }
}
