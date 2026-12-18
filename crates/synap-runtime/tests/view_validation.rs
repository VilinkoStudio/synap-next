//! 安装期四重静态校验：选择器/字段路径、窄腰动作、组件白名单与可定位报错。

use synap_runtime::{PluginError, Registry};

const COFFEE: &str = r#"
plugin "coffee" { api = 1 }

trait "coffee/Brew@1" {
  read = {
    ratio = "float",
    temp_c = "int",
    seconds = "int",
    curve = "[float]?",
    rating = "u8",
    bean = "text",
  },
  write = {
    set_rating = { args = { rating = "u8" }, doc = "打分" },
  },
}

schema "coffee/brew" {
  fields = {
    ratio = "float",
    temp_c = "int",
    seconds = "int",
    curve = "[float]?",
    rating = "u8",
    bean = "text",
  },
  merge = {
    ratio = "lww",
    temp_c = "lww",
    seconds = "lww",
    curve = "lww",
    rating = "lww",
    bean = "lww",
  },
  args = { bean = "text", ratio = "float?" },
  construct = function(args)
    return {
      ratio = args.ratio,
      temp_c = 92,
      seconds = 180,
      curve = nil,
      rating = 0,
      bean = args.bean,
    }
  end,
}

impl "coffee/Brew@1" {
  schema = "coffee/brew@1",
  extract = function(r)
    return {
      ratio = r.ratio,
      temp_c = r.temp_c,
      seconds = r.seconds,
      curve = r.curve,
      rating = r.rating,
      bean = r.bean,
    }
  end,
  set_rating = function(r, a)
    r.rating = a.rating
    return r
  end,
}

view "coffee/brew_rating@1" {
  match = { traits = { "coffee/Brew@1" } },
  slot = "trail",
  density = { "row", "card", "page" },
  label = "冲煮评分",
  render = ui.stars({
    value = ui.get("Brew.rating"),
    max = 5,
    on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
  }),
}

view "coffee/brew_card@1" {
  match = { schema = "coffee/brew@1", traits = { "coffee/Brew@1" } },
  slot = "body",
  density = { "card", "page" },
  label = "萃取参数",
  render = ui.col({ gap = "sm" }, {
    ui.row({ gap = "sm", wrap = true }, {
      ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
      ui.metric({ label = "水温", value = ui.fmt("{0} °C", ui.get("Brew.temp_c")) }),
      ui.metric({ label = "耗时", value = ui.fmt("{0} s", ui.get("Brew.seconds")) }),
    }),
    ui.when(ui.get("Brew.curve"),
      ui.sparkline({ points = ui.get("Brew.curve") })
    ),
    ui.when(ui.eq(ui.density(), "page"),
      ui.button({
        label = "按此参数再冲一杯",
        kind = "ghost",
        on_tap = ui.construct("coffee/brew@1", {
          bean = ui.get("Brew.bean"),
          ratio = ui.get("Brew.ratio"),
        }),
      })
    ),
  }),
}
"#;

const READING: &str = r#"
plugin "reading" { api = 1 }

trait "reading/Book@1" {
  read = { status = "text", title = "text", author = "text", tags = "[text]?" },
}

schema "reading/book" {
  fields = { status = "text", title = "text", author = "text", tags = "[text]?" },
  merge = { status = "lww", title = "lww", author = "lww", tags = "lww" },
  args = { title = "text" },
  construct = function(args)
    return { status = "open", title = args.title, author = "", tags = nil }
  end,
}

impl "reading/Book@1" {
  schema = "reading/book@1",
  extract = function(r)
    return { status = r.status, title = r.title, author = r.author, tags = r.tags }
  end,
}

projection "reading/shelf" {
  from = "reading/Book@1",
  map = function(t)
    return { t.Book.title }, {
      status = t.Book.status,
      title = t.Book.title,
      author = t.Book.author,
      tags = t.Book.tags,
    }
  end,
  index = true,
}

view "reading/shelf_row@1" {
  match = { projection = "reading/shelf" },
  slot = "root",
  density = { "row" },
  render = ui.row({ gap = "md", align = "center" }, {
    ui.text(ui.get("row.title"), { role = "title", max_lines = 1 }),
    ui.text(ui.get("row.author"), { role = "caption", max_lines = 1 }),
    ui.badge(ui.get("row.status"), { tone = "neutral" }),
  }),
}

view "reading/shelf_tags@1" {
  match = { projection = "reading/shelf" },
  slot = "meta",
  density = { "row" },
  render = ui.each(ui.get("row.tags"), "item",
    ui.text(ui.get("item.name"), { role = "caption" })
  ),
}
"#;

fn load(sources: &[&str]) -> Result<Registry, PluginError> {
    Registry::load(sources.iter().map(|source| source.as_bytes()))
}

fn reject(sources: &[&str]) -> String {
    load(sources)
        .expect_err("the view must be rejected at install time")
        .to_string()
}

#[test]
fn accepts_the_spec_views() {
    let registry = load(&[COFFEE, READING]).expect("valid views install");
    let views: usize = registry
        .definitions()
        .plugins()
        .iter()
        .map(|plugin| plugin.views().len())
        .sum();
    assert_eq!(views, 4, "all declared views are validated and kept");
}

#[test]
fn accepts_definitions_installed_in_the_same_batch() {
    const SHARED: &str = r#"
plugin "shared" { api = 1 }

trait "shared/Thing@1" {
  read = { name = "text" },
}

schema "shared/thing" {
  fields = { name = "text" },
  merge = { name = "lww" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}

impl "shared/Thing@1" {
  schema = "shared/thing@1",
  extract = function(r) return { name = r.name } end,
}
"#;
    const UI: &str = r#"
plugin "ui" { api = 1 }

view "ui/thing_card@1" {
  match = { schema = "shared/thing@1", traits = { "shared/Thing@1" } },
  slot = "body",
  density = { "card" },
  render = ui.text(ui.get("Thing.name"), { role = "title" }),
}
"#;
    load(&[SHARED, UI]).expect("a view may reference definitions from its batch");
    let message = reject(&[UI]);
    assert!(message.contains("shared/Thing@1") || message.contains("shared/thing@1"));
}

#[test]
fn rejects_unknown_trait_field_and_names_the_trait() {
    let source = COFFEE.replacen("ui.get(\"Brew.rating\")", "ui.get(\"Brew.score\")", 1);
    let message = reject(&[&source]);
    assert!(message.contains("score"), "{message}");
    assert!(message.contains("coffee/Brew@1"), "{message}");
    assert!(message.contains("coffee/brew_rating@1"), "{message}");
}

#[test]
fn rejects_row_paths_without_a_projection() {
    let source = READING.replacen(
        "match = { projection = \"reading/shelf\" }",
        "match = { traits = { \"reading/Book@1\" } }",
        1,
    );
    let message = reject(&[&source]);
    assert!(message.contains("row.title"), "{message}");
    assert!(message.contains("match.projection"), "{message}");
    assert!(message.contains("reading/shelf_row@1"), "{message}");
}

#[test]
fn rejects_unknown_match_references() {
    let trait_source = COFFEE.replacen(
        "match = { traits = { \"coffee/Brew@1\" } }",
        "match = { traits = { \"coffee/Tea@1\" } }",
        1,
    );
    let message = reject(&[&trait_source]);
    assert!(
        message.contains("no loaded trait `coffee/Tea@1`"),
        "{message}"
    );

    let schema_source = COFFEE.replacen(
        "match = { schema = \"coffee/brew@1\"",
        "match = { schema = \"coffee/tea@1\"",
        1,
    );
    let message = reject(&[&schema_source]);
    assert!(
        message.contains("no loaded schema `coffee/tea@1`"),
        "{message}"
    );

    let projection_source = READING.replacen(
        "match = { projection = \"reading/shelf\" }",
        "match = { projection = \"reading/nope\" }",
        1,
    );
    let message = reject(&[&projection_source]);
    assert!(
        message.contains("no loaded projection `reading/nope`"),
        "{message}"
    );
}

#[test]
fn accepts_public_system_projections() {
    for projection in [synap_runtime::SYS_TIMELINE, synap_runtime::SYS_BACKLINKS] {
        let source = READING.replacen(
            "match = { projection = \"reading/shelf\" }",
            &format!("match = {{ projection = {projection:?} }}"),
            1,
        );
        let registry = load(&[&source]).expect("built-in projection");
        for (_, view) in registry.views() {
            let key = synap_runtime::DefKey::View(view.id.clone());
            let references = registry.record(&key).unwrap().references();
            if view.id.to_string() == "reading/shelf_row@1" {
                assert!(
                    references.is_empty(),
                    "{projection} needs no plugin provider"
                );
            } else {
                assert_eq!(
                    references,
                    [synap_runtime::DefKey::Projection("reading/shelf".into())]
                );
            }
        }
    }
}

#[test]
fn rejects_calls_to_unknown_write_methods() {
    let source = COFFEE.replacen(
        "ui.call(\"coffee/Brew@1\", \"set_rating\"",
        "ui.call(\"coffee/Brew@1\", \"rate\"",
        1,
    );
    let message = reject(&[&source]);
    assert!(message.contains("no write method `rate`"), "{message}");
    assert!(message.contains("coffee/Brew@1"), "{message}");
    assert!(message.contains("coffee/brew_rating@1"), "{message}");
}

#[test]
fn rejects_unknown_and_missing_call_arguments() {
    let unknown = COFFEE.replacen(
        "{ rating = ui.arg(\"value\") }",
        "{ rating = ui.arg(\"value\"), score = 3 }",
        1,
    );
    let message = reject(&[&unknown]);
    assert!(
        message.contains("does not take argument `score`"),
        "{message}"
    );
    assert!(message.contains("coffee/Brew@1"), "{message}");

    let missing = COFFEE.replacen("{ rating = ui.arg(\"value\") }", "{}", 1);
    let message = reject(&[&missing]);
    assert!(
        message.contains("missing required argument `rating`"),
        "{message}"
    );
}

#[test]
fn rejects_read_only_extension_impls_for_calls() {
    const BASE: &str = r#"
plugin "base" { api = 1 }

trait "base/Thing@1" {
  read = { name = "text" },
  write = { rename = { args = { name = "text" } } },
}

schema "base/thing" {
  fields = { name = "text" },
  merge = { name = "lww" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
"#;
    const EXT: &str = r#"
plugin "ext" { api = 1 }

impl "base/Thing@1" {
  schema = "base/thing@1",
  extract = function(r) return { name = r.name } end,
}

view "ext/thing_card@1" {
  match = { schema = "base/thing@1", traits = { "base/Thing@1" } },
  slot = "body",
  density = { "card" },
  render = ui.button({
    label = "改名",
    on_tap = ui.call("base/Thing@1", "rename", { name = ui.arg("value") }),
  }),
}
"#;
    let message = reject(&[BASE, EXT]);
    assert!(message.contains("read-only extension impl"), "{message}");
    assert!(message.contains("base/Thing@1"), "{message}");
    assert!(message.contains("ext/thing_card@1"), "{message}");
}

#[test]
fn rejects_unknown_construct_arguments() {
    let source = COFFEE.replacen("bean = ui.get(\"Brew.bean\"),", "bad_arg = 1,", 1);
    let message = reject(&[&source]);
    assert!(message.contains("does not take `bad_arg`"), "{message}");
    assert!(message.contains("coffee/brew@1"), "{message}");
    assert!(message.contains("coffee/brew_card@1"), "{message}");
}

#[test]
fn rejects_bare_pixel_tokens_and_unknown_components() {
    let pixel = COFFEE.replacen("ui.col({ gap = \"sm\" }", "ui.col({ gap = 16 }", 1);
    let message = reject(&[&pixel]);
    assert!(message.contains("gap"), "{message}");
    assert!(message.contains("must be one of"), "{message}");
    assert!(message.contains("16"), "{message}");
    assert!(message.contains("coffee/brew_card@1"), "{message}");

    let bad_tone = r##"
plugin "bad" { api = 1 }

view "bad/chip@1" {
  match = { traits = { "bad/T@1" } },
  slot = "trail",
  density = { "chip" },
  render = ui.badge(ui.get("T.name"), { tone = "#ff0000" }),
}
"##;
    let message = reject(&[bad_tone]);
    assert!(message.contains("tone"), "{message}");
    assert!(message.contains("#ff0000"), "{message}");
    assert!(message.contains("bad/chip@1"), "{message}");

    let unknown_component = r#"
plugin "bad" { api = 1 }

view "bad/chip@1" {
  match = { traits = { "bad/T@1" } },
  slot = "trail",
  density = { "chip" },
  render = ui.raw_box({}),
}
"#;
    let message = reject(&[unknown_component]);
    assert!(
        message.contains("unknown ui component `raw_box`"),
        "{message}"
    );
    assert!(message.contains("bad/chip@1"), "{message}");

    let unknown_node = r#"
plugin "bad" { api = 1 }

view "bad/chip@1" {
  match = { traits = { "bad/T@1" } },
  slot = "trail",
  density = { "chip" },
  render = { ["$node"] = "raw_box" },
}
"#;
    let message = reject(&[unknown_node]);
    assert!(message.contains("unknown ui node `raw_box`"), "{message}");
    assert!(message.contains("bad/chip@1"), "{message}");
}

/// Flutter 端 `client/test/declarative_view_test.dart` 与
/// `client/test/view_e2e_smoke_test.dart` 解释的同一棵树：Rust 校验通过的就是
/// 前端实际执行的 AST，避免“后端收下、前端静默忽略”。
const CONTAINER_PREFIX_FIXTURE: &str = include_str!("fixtures/declarative/container_prefix.json");

fn lua_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn lua_literal(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "nil".to_owned(),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::String(text) => lua_string(text),
        serde_json::Value::Array(items) => format!(
            "{{ {} }}",
            items.iter().map(lua_literal).collect::<Vec<_>>().join(", ")
        ),
        serde_json::Value::Object(map) => format!(
            "{{ {} }}",
            map.iter()
                .map(|(key, item)| format!("[{}] = {}", lua_string(key), lua_literal(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// 共享夹具的 `ui.container.key_prefix` 必须真的被安装期校验接受。
#[test]
fn accepts_the_shared_container_prefix_fixture() {
    let fixture: serde_json::Value =
        serde_json::from_str(CONTAINER_PREFIX_FIXTURE).expect("fixture is JSON");
    let id = fixture["view"].as_str().expect("fixture view id");
    let source = format!(
        "{READING}\n\nview \"{id}\" {{\n  match = {{ projection = \"reading/shelf\" }},\n  slot = \"children\",\n  density = {{ \"page\" }},\n  label = \"共享夹具\",\n  render = {},\n}}\n",
        lua_literal(&fixture["render"])
    );
    let registry = load(&[&source]).expect("fixture view installs");
    let views: usize = registry
        .definitions()
        .plugins()
        .iter()
        .flat_map(|plugin| plugin.views())
        .filter(|view| view.id.to_string() == id)
        .count();
    assert_eq!(views, 1, "fixture view is kept after validation");
}

/// `ui.container` 的投影是查询目标，安装期就给出确定诊断。
#[test]
fn rejects_container_with_unknown_projection() {
    let source = format!(
        "{READING}\n\nview \"reading/shelf_missing@1\" {{\n  match = {{ projection = \"reading/shelf\" }},\n  slot = \"children\",\n  density = {{ \"page\" }},\n  render = ui.container({{ projection = \"reading/missing\" }}),\n}}\n"
    );
    let message = reject(&[&source]);
    assert!(
        message.contains("no loaded projection `reading/missing`"),
        "{message}"
    );
    assert!(message.contains("reading/shelf_missing@1"), "{message}");
}

/// 容器里拼错的字段不许悄悄变成没人读的键。
#[test]
fn rejects_container_unknown_field() {
    let source = format!(
        "{READING}\n\nview \"reading/shelf_badfield@1\" {{\n  match = {{ projection = \"reading/shelf\" }},\n  slot = \"children\",\n  density = {{ \"page\" }},\n  render = {{ [\"$node\"] = \"container\", projection = \"reading/shelf\", sort = \"title\" }},\n}}\n"
    );
    let message = reject(&[&source]);
    assert!(message.contains("unknown field `sort`"), "{message}");
    assert!(message.contains("reading/shelf_badfield@1"), "{message}");
}

/// `ui.open` 不再收下一个宿主无处接收的 `density`。
#[test]
fn rejects_open_density() {
    let source = r#"
plugin "bad" { api = 1 }

view "bad/open@1" {
  match = { traits = { "bad/T@1" } },
  slot = "root",
  density = { "row" },
  render = ui.button({
    label = "打开",
    on_tap = ui.open(ui.get("id"), { density = "card" }),
  }),
}
"#;
    let message = reject(&[source]);
    assert!(message.contains("unknown option"), "{message}");
    assert!(message.contains("density"), "{message}");
}

/// `ui.each` 没有 `gap`：手写 AST 也必须在该字段上报错，而不是渲染期静默忽略。
#[test]
fn rejects_each_gap_and_out_of_range_max_lines() {
    let gap = r#"
plugin "bad" { api = 1 }

view "bad/each@1" {
  match = { traits = { "bad/T@1" } },
  slot = "root",
  density = { "row" },
  render = { ["$node"] = "each", list = { ["$node"] = "get", path = "id" }, var = "x", item = { ["$node"] = "text", value = { ["$node"] = "get", path = "x" }, role = "body" }, gap = "sm" },
}
"#;
    let message = reject(&[gap]);
    assert!(message.contains("unknown field `gap`"), "{message}");
    assert!(message.contains("bad/each@1"), "{message}");

    let lines = r#"
plugin "bad" { api = 1 }

view "bad/lines@1" {
  match = { traits = { "bad/T@1" } },
  slot = "root",
  density = { "row" },
  render = ui.text(ui.get("id"), { role = "body", max_lines = 0 }),
}
"#;
    let message = reject(&[lines]);
    assert!(message.contains("must be >= 1"), "{message}");
    assert!(message.contains("0"), "{message}");
}
