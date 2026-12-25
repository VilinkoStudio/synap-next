//! 静态检查里不需要分析器的部分：版本锁定、宿主声明与运行时一致、类型命名和失败方式。
//! 诊断本身的正反例在 `synap-node` 的 `tests/check.rs`。

use std::collections::BTreeSet;

use serde_json::{json, Value};
use synap_runtime::{Plugin, Severity, SourceCheck, LUAU_VERSION};

const EMPTY: &str = "plugin \"me\" { api = 1 }\n";
const DONE: &str = "{\"done\":true}\n";

fn metadata(traits: Value) -> Value {
    json!({ "traits": traits, "components": [], "schemas": [], "projections": [] })
}

fn environment() -> String {
    let check = SourceCheck::new(EMPTY, &metadata(json!([]))).unwrap();
    check.environment().to_owned()
}

/// 插件装载时算出的一段文本。
fn at_load(body: &str) -> String {
    let source = format!("{EMPTY}error({body}, 0)\n");
    let error = Plugin::load(source.as_bytes()).unwrap_err().to_string();
    let error = error.split("\nstack traceback").next().unwrap();
    error.rsplit(": ").next().unwrap().trim().to_owned()
}

fn words(text: &str, by: char) -> BTreeSet<String> {
    text.split(by)
        .map(|word| word.trim().trim_matches('"').to_owned())
        .filter(|word| !word.is_empty())
        .collect()
}

#[test]
fn runtime_and_analyzer_are_the_same_luau() {
    let build = format!("+luau{}", LUAU_VERSION.split('.').next_back().unwrap());
    for lock in [
        include_str!("../../../Cargo.lock"),
        include_str!("../../synap-bridge/Cargo.lock"),
    ] {
        let version = lock
            .split("name = \"luau0-src\"\nversion = \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("luau0-src is locked");
        assert!(version.ends_with(&build), "{version} is not {LUAU_VERSION}");
    }
    let cmake = include_str!("../../../tools/luau-check/CMakeLists.txt");
    assert!(cmake.contains(&format!("set(SYNAP_LUAU_VERSION {LUAU_VERSION})")));
}

#[test]
fn declared_host_functions_are_the_ones_plugins_get() {
    let environment = environment();
    let declared = |table: &str, indent: &str| -> BTreeSet<String> {
        environment
            .split(&format!("{table}: {{\n"))
            .nth(1)
            .unwrap_or_else(|| panic!("`{table}` is declared"))
            .lines()
            .take_while(|line| line.starts_with(indent))
            .filter(|line| !line[indent.len()..].starts_with([' ', '}']))
            .filter_map(|line| Some(line.split_once(':')?.0.trim().to_owned()))
            .collect()
    };
    for (table, indent) in [
        ("ui", "  "),
        ("synap", "  "),
        ("bit", "  "),
        ("  date", "    "),
        ("  text", "    "),
    ] {
        let path = match table.trim() {
            nested @ ("date" | "text") => format!("synap.{nested}"),
            name => name.to_owned(),
        };
        let actual = at_load(&format!(
            "(function() local out = {{}} for name in pairs({path}) do out[#out + 1] = name end \
             return table.concat(out, \" \") end)()"
        ));
        assert_eq!(declared(table, indent), words(&actual, ' '), "{path}");
    }
}

#[test]
fn declared_ui_tokens_are_the_accepted_ones() {
    let environment = environment();
    let node = "ui.get(\"id\")";
    for (name, call) in [
        ("UiGap", "ui.col({ gap = \"?\" }, {})".to_owned()),
        ("UiAlign", "ui.col({ align = \"?\" }, {})".to_owned()),
        ("UiRole", format!("ui.text({node}, {{ role = \"?\" }})")),
        ("UiTone", format!("ui.badge({node}, {{ tone = \"?\" }})")),
        (
            "UiKind",
            format!("ui.button({{ label = \"x\", on_tap = {node}, kind = \"?\" }})"),
        ),
        (
            "Density",
            format!("ui.embed({{ ref = {node}, density = \"?\" }})"),
        ),
    ] {
        let declared = environment
            .split(&format!("export type {name} = "))
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .unwrap_or_else(|| panic!("`{name}` is declared"));
        // 报错会列出允许的取值："... must be one of a/b/c, got `?`"。
        let message = at_load(&call);
        let accepted = message
            .split("must be one of ")
            .nth(1)
            .and_then(|rest| rest.split(", got").next())
            .unwrap_or_else(|| panic!("{call}: {message}"));
        assert_eq!(words(declared, '|'), words(accepted, '/'), "{name}");
    }
}

#[test]
fn ambiguous_type_names_belong_to_nobody() {
    let row = |id: &str, field: &str| json!({ "id": id, "plugin": "x", "read": { field: "text" }, "write": {} });
    let traits = json!([
        row("a.b/C@1", "one"),
        row("a/b_C@1", "two"),
        row("a/D@1", "x"),
        row("a/D@2", "y")
    ]);
    let check = SourceCheck::new(EMPTY, &metadata(traits)).unwrap();
    let environment = check.environment();
    for line in [
        "export type Read_a_b_C_1__1 = { one: string }",
        "export type Read_a_b_C_1__2 = { two: string }",
        "export type Read_a_D_1 = { x: string }",
        "export type Read_a_D_2 = { y: string }",
    ] {
        assert!(environment.contains(line), "{environment}");
    }
    assert!(!environment.contains("type Read_a_b_C_1 ="));
    assert!(environment.contains("-- `Read_a_b_C_1` is not defined"));
}

#[test]
fn environment_does_not_depend_on_metadata_order() {
    let row = |id: &str| json!({ "id": id, "plugin": "x", "read": {}, "write": {} });
    let first = metadata(json!([row("a/A@1"), row("b/B@1")]));
    let second = metadata(json!([row("b/B@1"), row("a/A@1")]));
    let types = |data: &Value| {
        SourceCheck::new(EMPTY, data)
            .unwrap()
            .environment()
            .to_owned()
    };
    assert_eq!(types(&first), types(&second));
}

#[test]
fn broken_inputs_never_look_like_a_pass() {
    let data = metadata(json!([]));
    // 不是 `describe` 的结果，或字段类型来自更新的版本。
    assert!(SourceCheck::new(EMPTY, &json!({ "error": "nope" })).is_err());
    let newer =
        json!([{ "id": "a/A@1", "plugin": "x", "read": { "x": "quaternion" }, "write": {} }]);
    assert!(SourceCheck::new(EMPTY, &metadata(newer)).is_err());

    // 分析器中途退出、输出被截断、或答非所问。
    for output in [
        "",
        "{\"check\":0",
        "{\"check\":7,\"message\":\"x\"}\n{\"done\":true}\n",
    ] {
        let check = SourceCheck::new(EMPTY, &data).unwrap();
        assert!(check.finish(output).is_err(), "{output:?}");
    }
    let clean = SourceCheck::new(EMPTY, &data).unwrap();
    assert!(clean.request().is_some());
    assert_eq!(clean.finish(DONE).unwrap(), []);

    // 语法错误不需要分析器就能定位。
    let check = SourceCheck::new("plugin \"me\" { api = 1 }\nlocal = 1\n", &data).unwrap();
    assert!(check.request().is_none());
    let findings = check.finish("").unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(
        (findings[0].severity, findings[0].line, findings[0].column),
        (Severity::Error, 2, 7)
    );
}

#[test]
fn file_types_come_from_the_file_not_from_its_installed_version() {
    let installed = json!([
        { "id": "me/Old@1", "plugin": "me", "read": { "x": "text" }, "write": {} },
        { "id": "me/Kept@1", "plugin": "me", "read": { "x": "text" }, "write": {} },
    ]);
    let source = format!("{EMPTY}trait \"me/Kept@1\" {{ read = {{ x = \"i64\" }} }}\n");
    let check = SourceCheck::new(&source, &metadata(installed)).unwrap();
    let environment = check.environment();
    assert!(environment.contains("export type Read_me_Kept_1 = { x: number }"));
    assert!(!environment.contains("Read_me_Old_1"));
}
