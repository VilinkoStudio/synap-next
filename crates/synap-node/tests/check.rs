//! `synap-node check` 的命令行契约：按 main 或草稿的定义报错，不执行插件、不改库。
//!
//! 需要 `synap-luau-check`（见 `tools/luau-check`）。先认 `SYNAP_LUAU_CHECK`，再认
//! `target/luau-check` 里构建好的那个；都没有时跳过，CI 里则算失败。

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::{json, Value};

const NODE: &str = env!("CARGO_BIN_EXE_synap-node");
const READING: &str = include_str!("fixtures/reading.lua");
const SHELF: &str = include_str!("fixtures/shelf.lua");
const COFFEE: &str = include_str!("../../../evals/plugins/coffee.lua");
const JOURNAL: &str = include_str!("../../../evals/plugins/coffee_journal.lua");

fn analyzer() -> Option<PathBuf> {
    let built = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/luau-check")
        .join(format!("synap-luau-check{}", std::env::consts::EXE_SUFFIX));
    let found = std::env::var_os("SYNAP_LUAU_CHECK")
        .map(PathBuf::from)
        .or_else(|| built.is_file().then_some(built));
    assert!(
        found.is_some() || std::env::var_os("CI").is_none(),
        "CI must build tools/luau-check first"
    );
    if found.is_none() {
        eprintln!("skipped: synap-luau-check is not built (see tools/luau-check)");
    }
    found
}

/// 临时库上的节点，只绑回环的随机端口。
struct Node {
    dir: PathBuf,
    child: Child,
    url: String,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Node {
    fn start() -> Self {
        let dir = std::env::temp_dir().join(format!("synap-check-{}", synap_core::EntityId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new(NODE)
            .args(["serve", "--data-dir"])
            .arg(dir.join("vault"))
            .args(["--listen", "127.0.0.1:0", "--mcp-listen", "127.0.0.1:0"])
            .env_remove("SYNAP_NODE_RELAY")
            .env("TOKIO_WORKER_THREADS", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // 节点还会打印 MCP 地址；只借用读端，让 Child 持有它直到节点退出。
        let addr = BufReader::new(child.stdout.as_mut().unwrap())
            .lines()
            .map(Result::unwrap)
            .find_map(|line| line.strip_prefix("synap-node app on ").map(str::to_owned))
            .expect("node reports its ephemeral App address");
        Self {
            dir,
            child,
            url: format!("http://{addr}"),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(NODE);
        command
            .args(args)
            .env("SYNAP_NODE_URL", &self.url)
            .env("TOKIO_WORKER_THREADS", "1");
        if let Some(path) = analyzer() {
            command.env("SYNAP_LUAU_CHECK", path);
        }
        command.output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn write(&self, name: &str, source: &str) -> String {
        let path = self.dir.join(name);
        std::fs::write(&path, source).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn install(&self, name: &str, source: &str, draft: Option<&str>) {
        let file = self.write(name, source);
        let mut args = vec!["plugin", "--install", "--file", &file];
        args.extend(draft.iter().flat_map(|id| ["--draft", id]));
        self.json(&args);
    }

    /// 检查一份源码，返回 `(退出码, 报告)`。
    fn check(&self, source: &str, draft: Option<&str>) -> (i32, Value) {
        let file = self.write("checked.lua", source);
        let mut args = vec!["check", "--json", "--file", &file];
        args.extend(draft.iter().flat_map(|id| ["--draft", id]));
        let out = self.run(&args);
        let code = out.status.code().unwrap();
        assert!(
            code < 2,
            "check could not run: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (code, serde_json::from_slice(&out.stdout).unwrap())
    }

    fn passes(&self, source: &str, draft: Option<&str>) {
        let (code, report) = self.check(source, draft);
        assert_eq!((code, &report["errors"]), (0, &json!(0)), "{report:#}");
    }

    /// 改坏一处必须报错，而且指到改坏的那段原文；原来的写法必须通过。
    fn rejects(&self, good: &str, from: &str, to: &str, at: &str, draft: Option<&str>) -> String {
        assert_eq!(good.matches(from).count(), 1, "`{from}` must be unique");
        let bad = good.replace(from, to);
        let (code, report) = self.check(&bad, draft);
        assert_eq!(code, 1, "`{to}` was not reported");
        let found = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["severity"] == "error" && marked(&bad, item) == at)
            .unwrap_or_else(|| panic!("no finding marks `{at}`: {report:#}"));
        found["message"].as_str().unwrap().to_owned()
    }
}

/// 诊断范围指着的原文。只用于单行范围。
fn marked<'s>(source: &'s str, finding: &Value) -> &'s str {
    let number = |key: &str| finding[key].as_u64().unwrap() as usize;
    let line = source.lines().nth(number("line") - 1).unwrap();
    let offset = |column: usize| {
        line.char_indices()
            .nth(column - 1)
            .map_or(line.len(), |(at, _)| at)
    };
    if number("line") != number("end_line") {
        return "";
    }
    &line[offset(number("column"))..offset(number("end_column"))]
}

fn strict(source: &str) -> String {
    format!("--!strict\n{source}")
}

#[test]
fn draft_types_exist_only_while_that_draft_does() {
    if analyzer().is_none() {
        return;
    }
    let node = Node::start();
    node.passes(READING, None);
    let draft = node.json(&["draft", "open"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = Some(draft.as_str());
    node.install("reading.lua", READING, id);
    let state = || {
        [
            node.json(&["describe"]),
            node.json(&["describe", "--draft", &draft]),
            node.json(&["draft", "changeset", "--id", &draft]),
        ]
    };
    let before = state();

    // main 还不认识草稿里的 Trait，草稿认识，也查得出它的字段类型。
    let (code, report) = node.check(SHELF, None);
    assert_eq!(code, 1);
    assert_eq!(report["root"], "main");
    assert!(report["findings"].as_array().unwrap().iter().all(|item| {
        item["message"] == "trait `me.reading/Progress@1` is not defined in main or in this file"
    }));
    node.passes(SHELF, id);
    node.rejects(
        SHELF,
        "t.Progress.finished_at",
        "t.Progress.finishd_at",
        "t.Progress.finishd_at",
        id,
    );
    let message = node.rejects(SHELF, "{ pages = 10 }", "{ pages = \"10\" }", "\"10\"", id);
    assert!(message.contains("number"), "{message}");

    // 重装同一个插件会整体替换它：旧草稿里的 Trait 不能掩盖源码里删掉的那条。
    let trait_block =
        &READING[READING.find("trait \"").unwrap()..READING.find("schema \"").unwrap()];
    let (code, report) = node.check(&READING.replace(trait_block, ""), id);
    assert_eq!(code, 1, "{report:#}");

    assert_eq!(state(), before, "checking must not touch any root");

    node.json(&["draft", "discard", "--id", &draft]);
    assert_eq!(node.check(SHELF, None).0, 1);
    let file = node.write("checked.lua", SHELF);
    let gone = node.run(&["check", "--file", &file, "--draft", &draft]);
    assert_eq!(
        gone.status.code(),
        Some(2),
        "a discarded draft has no types"
    );
}

#[test]
fn real_plugins_pass_and_their_typos_are_located() {
    if analyzer().is_none() {
        return;
    }
    let node = Node::start();
    // 没写注解的插件照常通过；同一份源码换成严格模式也通过。
    node.passes(COFFEE, None);
    let coffee = strict(COFFEE);
    node.passes(&coffee, None);
    node.install("coffee.lua", COFFEE, None);
    node.passes(JOURNAL, None);
    let journal = strict(JOURNAL);
    node.passes(&journal, None);

    let cases = [
        ("r.rating = a.rating", "r.rating = a.ratting", "a.ratting"),
        (
            "t.Titled and t.Titled.title or t.Brew.bean",
            "t.Titled.title",
            "t.Titled.title",
        ),
        ("rating = 0,", "rating = \"0\",", "\"0\""),
        (
            "at_ms = ctx.now.physical_ms,",
            "at_ms = ctx.now,",
            "ctx.now",
        ),
        (
            "schema = \"coffee/brew@1\",\n  extract",
            "schema = \"coffee/brew@2\",\n  extract",
            "\"coffee/brew@2\"",
        ),
        (
            "{ rating = ui.arg(\"value\") }",
            "{ ratting = ui.arg(\"value\") }",
            "ratting",
        ),
        ("seconds = r.seconds,", "secnds = r.seconds,", "secnds"),
    ];
    for (from, to, at) in cases {
        node.rejects(&coffee, from, to, at, None);
    }
    let message = node.rejects(
        &journal,
        "ui.text(ui.get(\"row.bean\"), { role = \"title\", max_lines = 2 })",
        "ui.text(ui.get(\"row.bean\"), { role = \"titlle\", max_lines = 2 })",
        "\"titlle\"",
        None,
    );
    assert!(message.contains("\"subtitle\""), "{message}");
}

#[test]
fn nonstrict_only_relaxes_the_next_declaration() {
    if analyzer().is_none() {
        return;
    }
    let node = Node::start();
    let source = r#"--!strict
plugin "mixed" { api = 1 }
local 名: number = 1
local __ue5908d: string = "two"
local n: number = 名
--!nonstrict
projection "mixed/legacy" {
  from = "std/Checkable@1", index = true,
  map = function(t) return { t.id }, t.Titled.title end,
}
projection "mixed/current" {
  from = "std/Checkable@1", index = true,
  map = function(t) return { t.id }, t.Titled and t.Titled.title or "" end,
}
"#;
    let source = source.replace('\n', "\r\n");
    node.passes(&source, None);
    node.rejects(&source, "--!nonstrict", "", "t.Titled.title", None);
    node.rejects(
        &source,
        "t.Titled and t.Titled.title or \"\"",
        "t.Titled.title",
        "t.Titled.title",
        None,
    );
    node.rejects(&source, "n: number = 名", "n: string = 名", "名", None);
}

#[test]
fn checking_never_runs_the_file() {
    if analyzer().is_none() {
        return;
    }
    let node = Node::start();
    node.passes(
        "plugin \"me.idle\" { api = 1 }\nif 1 == 1 then error(\"ran\") end\nwhile true do end\n",
        None,
    );
}

#[test]
fn unreadable_declarations_are_reported_not_guessed() {
    if analyzer().is_none() {
        return;
    }
    let node = Node::start();
    let (code, report) = node.check(
        "--!strict\nplugin \"me.dyn\" { api = 1 }\n\
         for _, name in ipairs({ \"a\", \"b\" }) do\n\
         \x20 trait(\"me.dyn/\" .. name .. \"@1\") { read = { x = \"text\" } }\nend\n\
         projection \"me.dyn/p\" {\n  from = \"me.dyn/a@1\", index = true,\n\
         \x20 map = function(t) return { t.id }, t.a.x end,\n}\n",
        None,
    );
    assert_eq!(code, 0, "{report:#}");
    let lines = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["severity"].as_str().unwrap(),
                item["line"].as_u64().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(lines, [("warning", 4), ("warning", 7)], "{report:#}");
}

#[test]
fn text_output_names_file_line_and_column() {
    if analyzer().is_none() {
        return;
    }
    let node = Node::start();
    let file = node.write(
        "bad.lua",
        "--!strict\r\nplugin \"me.bad\" { api = 1 }\r\n\
         projection \"me.bad/p\" { from = \"std/Titled@1\", index = true,\r\n\
         \x20 map = function(t) local 名字 = \"你好\" return { 名字 }, t.Titled.titel end }\r\n",
    );
    let out = node.run(&["check", "--file", &file]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("{file}:4:52: error: Key 'titel' not found in table 'Read_std_Titled_1'\n")
    );
}

#[test]
fn missing_or_mismatched_tools_fail_with_a_way_out() {
    let node = Node::start();
    let file = node.write("reading.lua", READING);
    let fails = |args: &[&str]| {
        let mut all = vec!["check", "--file", &file];
        all.extend(args);
        let out = node.run(&all);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        String::from_utf8(out.stderr).unwrap()
    };
    let missing = fails(&["--analyzer", "/no/such/synap-luau-check"]);
    assert!(missing.contains("was not found"), "{missing}");
    assert!(missing.contains("cmake -S tools/luau-check"), "{missing}");
    // 另一个版本的分析器不能凑合用；这里拿节点自己冒充。
    let other = fails(&["--analyzer", NODE]);
    assert!(other.contains("is not the matching analyzer"), "{other}");
    let unreachable = fails(&["--url", "http://127.0.0.1:1"]);
    assert!(unreachable.contains("127.0.0.1:1"), "{unreachable}");

    // 只看类型不需要分析器。
    let types = node.run(&[
        "check",
        "--types",
        "--file",
        &file,
        "--analyzer",
        "/no/such",
    ]);
    assert_eq!(types.status.code(), Some(0));
    let types = String::from_utf8(types.stdout).unwrap();
    for line in [
        "export type Read_std_Titled_1 = { title: string }",
        "export type Read_me_reading_Progress_1 = { finished_at: Hlc?, page: number, total: number }",
        "export type Args_me_reading_Progress_1_advance = { pages: number }",
    ] {
        assert!(types.contains(line), "{types}");
    }
}
