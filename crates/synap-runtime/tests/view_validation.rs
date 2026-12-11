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
        load(&[&source]).expect("built-in projection");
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
