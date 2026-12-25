//! 换 VM 的承诺：旧定义的规范字节与修订不变，旧函数的结果不变，新写法离开源文件仍能恢复，
//! 坏函数受控失败。
//!
//! `fixtures/luajit/*.json` 是在换 VM 之前的提交（7cf41f0，LuaJIT）上由同一份 `.lua`
//! 实际跑出来的，不是照新实现补写的。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};
use synap_core::{CanonicalValue, Hlc};

use crate::revision::{synthesize, DefinitionRecord};
use crate::{
    from_json, to_json, Budget, Definitions, Plugin, PluginError, Pool, Registry, VersionedName,
    STDLIB,
};

const FORMS: &str = include_str!("../tests/fixtures/luajit/forms.lua");
const FORMS_THEN: &str = include_str!("../tests/fixtures/luajit/forms.json");
const BEHAVIOR: &str = include_str!("../tests/fixtures/luajit/behavior.lua");
const BEHAVIOR_THEN: &str = include_str!("../tests/fixtures/luajit/behavior.json");
const MODERN: &str = include_str!("../tests/fixtures/luau_forms.lua");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    let digit = |at: usize| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(digit).collect()
}

fn load(sources: &[&str]) -> Registry {
    Registry::load(sources.iter().map(|source| source.as_bytes())).expect("load")
}

/// 插件各条定义的规范字节，按键列出。
fn canonical(source: &str) -> BTreeMap<String, String> {
    let plugin = Plugin::load(source.as_bytes()).expect("load");
    plugin
        .records()
        .iter()
        .map(|record| (record.key().to_string(), hex(record.canonical())))
        .collect()
}

fn construct(
    registry: &Registry,
    schema: &str,
    args: Value,
) -> Result<CanonicalValue, PluginError> {
    registry.construct_with_budget(
        &VersionedName::parse(schema).unwrap(),
        &from_json(&args).unwrap(),
        Hlc {
            physical_ms: 0,
            logical: 0,
            node_id: 0,
        },
        // 够正常样本用；死循环的样本不必等满默认预算。
        Budget {
            instructions: 5_000_000,
        },
    )
}

#[test]
fn legacy_definitions_keep_their_bytes() {
    let then: BTreeMap<String, String> = serde_json::from_str(FORMS_THEN).unwrap();
    assert_eq!(canonical(FORMS), then);

    // CRLF 源码得到同样的行，保存时统一成 LF。
    let renamed = FORMS.replace("legacy.forms", "legacy.crlf");
    assert_eq!(
        canonical(&renamed.replace('\n', "\r\n")),
        canonical(&renamed)
    );
}

#[test]
fn legacy_bytes_restore_without_the_file() {
    let then: BTreeMap<String, String> = serde_json::from_str(FORMS_THEN).unwrap();
    let records = then
        .values()
        .map(|bytes| DefinitionRecord::decode(&unhex(bytes)).expect("decode"))
        .collect::<Vec<_>>();
    for (record, bytes) in records.iter().zip(then.values()) {
        assert_eq!(&hex(record.canonical()), bytes);
    }
    // 重建的源码统一用两格缩进，四格缩进的那条因此换字节；旧运行时也是这样。
    let mut restored = canonical(&synthesize("legacy.forms", 1, &records));
    let reindented = "component legacy.forms/Body@1";
    let again = restored.remove(reindented).expect("restored");
    assert_ne!(again, then[reindented]);
    assert!(restored.iter().all(|(key, bytes)| then[key] == *bytes));
    assert_eq!(restored.len() + 1, then.len());
}

#[test]
fn legacy_functions_return_what_they_did() {
    let then: BTreeMap<String, Value> = serde_json::from_str(BEHAVIOR_THEN).unwrap();
    let registry = load(&[BEHAVIOR]);
    for (schema, case) in then {
        let value = construct(&registry, &schema, case["args"].clone()).expect("construct");
        assert_eq!(
            hex(&value.encode()),
            case["canonical"],
            "{schema}\nthen: {}\nnow:  {}",
            case["value"],
            to_json(&value)
        );
    }
}

#[test]
fn luau_definitions_restore_without_the_file() {
    let first = canonical(MODERN);
    let plugin = Plugin::load(MODERN.as_bytes()).unwrap();
    let source = synthesize(plugin.id(), 1, plugin.records());
    assert_eq!(canonical(&source), first);

    // 只有类型和注释的差别也属于函数原文，但不会改变别的定义。
    assert!(!source.contains("FileOnly"), "{source}");

    // 严格与否逐条保存：重建出来的源码仍按原来的模式检查。
    let strict = |text: &str| {
        let plugin = Plugin::load(text.as_bytes()).unwrap();
        let marked = |record: &&DefinitionRecord| record.is_strict();
        let keys = plugin.records().iter().filter(marked);
        let mut keys = keys
            .map(|record| record.key().to_string())
            .collect::<Vec<_>>();
        keys.sort();
        keys
    };
    assert_eq!(
        strict(MODERN),
        [
            "impl modern.forms/Sized@1 for modern.forms/box@1",
            "schema modern.forms/box@1"
        ]
    );
    assert_eq!(strict(&source), strict(MODERN));

    let args = json!({ "title": "书", "size": 5, "label": null });
    let registry = load(&[STDLIB, &source]);
    let value = construct(&registry, "modern.forms/box@1", args.clone()).unwrap();
    assert_eq!(
        value,
        construct(&load(&[STDLIB, MODERN]), "modern.forms/box@1", args).unwrap()
    );
    assert_eq!(to_json(&value)["title"]["title"], "书 · 大 {原样}");
}

#[test]
fn unicode_locals_do_not_shadow_ascii_names() {
    let source = r#"
plugin "names" { api = 1 }
schema "names/item" {
  fields = { a = "i64", b = "i64" }, args = {},
  construct = function()
    local 名 = 1
    local __ue5908d = 2
    名, __ue5908d = __ue5908d, 名
    return { a = 名, b = __ue5908d }
  end,
}
"#;
    let value = construct(&load(&[source]), "names/item@1", json!({})).unwrap();
    assert_eq!(to_json(&value)["$self"], json!({ "a": 2, "b": 1 }));
}

#[test]
fn editing_one_definition_leaves_its_neighbours_alone() {
    let before = canonical(MODERN);
    let edit = |from: &str, to: &str| {
        assert_eq!(MODERN.matches(from).count(), 1);
        let after = canonical(&MODERN.replace(from, to));
        before
            .iter()
            .filter(|(key, bytes)| after.get(*key) != Some(bytes))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        edit("\"plain\"", "\"bare\""),
        ["projection modern.forms/by_size"]
    );
    // 同一行里的另一个函数、文件级的局部变量和类型都不进这条定义。
    assert_eq!(
        edit("r.size *= 2", "r.size *= 3"),
        ["schema modern.forms/box@1"]
    );
    assert_eq!(
        edit("r.size += a.by", "r.size += a.by + 0"),
        ["impl modern.forms/Sized@1 for modern.forms/box@1"]
    );
    assert!(edit(
        "type FileOnly = { note: string }",
        "type FileOnly = { note: string, more: number }"
    )
    .is_empty());
}

/// 每种坏函数都只让这一次调用失败；同一个池随后照常工作。
/// 取长度要检查空洞，逐个追加不能因此变成平方级：不设检查额度时这里会用光预算。
#[test]
fn appending_to_a_long_list_stays_linear() {
    let registry = load(&[r#"plugin "t.long" { api = 1 }
schema "t.long/list" { fields = { x = "int" }, args = {}, construct = function()
  local out = {}
  for i = 1, 200000 do out[#out + 1] = i end
  return { x = #out }
end }"#]);
    let value = registry
        .construct(
            &VersionedName::parse("t.long/list@1").unwrap(),
            &from_json(&json!({})).unwrap(),
        )
        .expect("within the default budget");
    assert_eq!(to_json(&value)["$self"]["x"], 200_000);
}

#[test]
fn hostile_functions_fail_inside_the_call() {
    let cases = [
        ("while true do end", "preempted"),
        ("repeat until false", "preempted"),
        (
            "while true do pcall(function() while true do end end) end",
            "preempted",
        ),
        (
            "local function f() return pcall(f) end while true do f() end",
            "preempted",
        ),
        (
            "return (\"(a*)*b\"):rep(1), ((\"a\"):rep(60000)):find((\"a*\"):rep(30) .. \"b\")",
            "preempted",
        ),
        (
            "local t = {} while true do t[#t + 1] = (\"x\"):rep(1048576) .. #t end",
            "memory",
        ),
        ("local t = {} for i = 1, 1e9 do t[i] = i end", ""),
        ("return { x = (\"x\"):rep(2e9) }", ""),
        ("local function f() return 1 + f() end return f()", "stack"),
        ("string.upper = nil", "readonly"),
        ("synap.api = 2", "readonly"),
        ("_G.x = 1", ""),
        ("return { x = function() end }", "function"),
        ("local t = {} t.x = t return t", ""),
        // 旧 VM 留下 k 的值，Luau 留下 1。
        (
            "local k = \"a\" return { x = { [k] = k, a = 1 } }",
            "table sets key a twice",
        ),
        (
            "local k = \"a\" return { x = { [k .. \"\"] = k, a = 1 } }",
            "table sets key a twice",
        ),
        (
            "for i = 1, 3, 0 do break end return { x = 1 }",
            "step is zero",
        ),
        // 旧 VM 给 1，Luau 给 3。
        ("return { x = #{ 1, nil, 3 } }", "[2] is nil but [3] is set"),
        (
            "return { x = table.concat({ \"a\", nil, \"c\" }) }",
            "list with a gap",
        ),
        (
            "local t = { 1, 2, 3, 4 } t[2] = nil table.insert(t, 5) return { x = 1 }",
            "list with a gap",
        ),
        ("return { x = 1, 2 }", ""),
        ("return 5", ""),
        ("error({ code = 1 })", ""),
        ("return nil + 1", "nil"),
    ];
    let mut source = String::from("plugin \"t.bad\" { api = 1 }\n");
    for (index, (body, _)) in cases.iter().enumerate() {
        source.push_str(&format!(
            "schema \"t.bad/c{index}\" {{ fields = {{ x = \"any\" }}, args = {{}}, construct = function() {body} end }}\n"
        ));
    }
    source.push_str("schema \"t.bad/fine\" { fields = { x = \"int\" }, args = {}, construct = function() return { x = 7 } end }\n");
    let definitions = Definitions::load([source.as_bytes()]).expect("load");
    let pool = Pool::new(Arc::new(definitions), 1).expect("pool");
    let run = |schema: String| {
        let job = move |registry: &Registry| {
            construct(registry, &schema, json!({})).map_err(|error| error.to_string())
        };
        pool.run_many(vec![job])
            .remove(0)
            .expect("the worker survives")
    };
    for (index, (body, reason)) in cases.iter().enumerate() {
        let Err(error) = run(format!("t.bad/c{index}@1")) else {
            panic!("`{body}` must fail");
        };
        assert!(error.contains(reason), "`{body}`: {error}");
        assert!(
            run("t.bad/fine@1".to_owned()).is_ok(),
            "the pool is stuck after `{body}`"
        );
    }
}
