use std::collections::BTreeMap;

use synap_core::CanonicalValue;
use synap_runtime::{Plugin, PluginError, VersionedName, ViewDensity, ViewSlot};

const COFFEE: &str = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row", "card", "page" },
  label   = "冲煮评分",
  render  = ui.stars({
    value     = ui.get("Brew.rating"),
    max       = 5,
    on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
  }),
  doc = "0-5 星点按打分。",
}

view "coffee/brew_card@1" {
  match   = { schema = "coffee/brew@1", traits = { "coffee/Brew@1" } },
  slot    = "body",
  density = { "card", "page" },
  label   = "萃取参数",
  render  = ui.col({ gap = "sm" }, {
    ui.row({ gap = "sm", wrap = true }, {
      ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
      ui.metric({ label = "水温",   value = ui.fmt("{0} °C", ui.get("Brew.temp_c")) }),
      ui.metric({ label = "耗时",   value = ui.fmt("{0} s",  ui.get("Brew.seconds")) }),
    }),
    ui.when(ui.get("Brew.curve"),
      ui.sparkline({ points = ui.get("Brew.curve") })
    ),
    ui.when(ui.eq(ui.density(), "page"),
      ui.button({
        label  = "按此参数再冲一杯",
        kind   = "ghost",
        on_tap = ui.construct("coffee/brew@1", {
          bean  = ui.get("Brew.bean"),
          ratio = ui.get("Brew.ratio"),
        }),
      })
    ),
  }),
}
"#;

const READING: &str = r#"
plugin "reading" { api = 1 }

view "reading/shelf_row@1" {
  match   = { projection = "reading/shelf" },
  slot    = "root",
  density = { "row" },
  render  = ui.row({ gap = "md", align = "center" }, {
    ui.badge(ui.get("row.status"), { tone = "neutral" }),
    ui.text(ui.get("row.title"),   { role = "title", max_lines = 1 }),
    ui.text(ui.get("row.author"),  { role = "caption", max_lines = 1 }),
  }),
}

view "reading/shelf_page@1" {
  match   = { projection = "reading/shelf" },
  slot    = "children",
  density = { "page" },
  render  = ui.col({ align = "stretch" }, {
    ui.switch(ui.get("row.status"), {
      open = ui.text(ui.get("row.title"), { role = "title" }),
    }, ui.badge(ui.get("row.status"), { tone = "warn" })),
    ui.each(ui.get("row.tags"), "tag", ui.text(ui.get("tag"), { role = "caption" })),
    ui.embed({ ref = ui.get("id"), density = "card" }),
    ui.container({
      projection = "reading/shelf",
      key_prefix = ui.get("id"),
      lens = "list",
      item_density = "row",
    }),
  }),
}
"#;

fn string(text: &str) -> CanonicalValue {
    CanonicalValue::String(text.to_owned())
}

fn int(value: i64) -> CanonicalValue {
    CanonicalValue::Int(value)
}

fn node(kind: &str, fields: &[(&str, CanonicalValue)]) -> CanonicalValue {
    let mut map = BTreeMap::new();
    map.insert("$node".to_owned(), string(kind));
    for (key, value) in fields {
        map.insert((*key).to_owned(), value.clone());
    }
    CanonicalValue::Map(map)
}

fn list(items: Vec<CanonicalValue>) -> CanonicalValue {
    CanonicalValue::List(items)
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn load(source: &str) -> Plugin {
    Plugin::load(source.as_bytes()).expect("plugin loads")
}

fn error(source: &str) -> PluginError {
    Plugin::load(source.as_bytes()).expect_err("plugin is rejected")
}

#[test]
fn parses_the_three_spec_examples() {
    let coffee = load(COFFEE);
    let views = coffee.views();
    assert_eq!(views.len(), 2);

    let rating = &views[0];
    assert_eq!(rating.id, name("coffee/brew_rating@1"));
    assert_eq!(rating.slot, ViewSlot::Trail);
    assert_eq!(
        rating.densities,
        vec![ViewDensity::Row, ViewDensity::Card, ViewDensity::Page]
    );
    assert_eq!(rating.label.as_deref(), Some("冲煮评分"));
    assert_eq!(rating.doc.as_deref(), Some("0-5 星点按打分。"));
    assert_eq!(rating.match_spec.schema, None);
    assert_eq!(rating.match_spec.projection, None);
    assert_eq!(rating.match_spec.traits.len(), 1);
    assert_eq!(rating.match_spec.traits[0].to_string(), "coffee/Brew@1");
    assert_eq!(
        rating.render,
        node(
            "stars",
            &[
                ("value", node("get", &[("path", string("Brew.rating"))])),
                ("max", int(5)),
                (
                    "on_change",
                    node(
                        "call",
                        &[
                            ("trait", string("coffee/Brew@1")),
                            ("method", string("set_rating")),
                            (
                                "args",
                                CanonicalValue::Map(BTreeMap::from([(
                                    "rating".to_owned(),
                                    node("arg", &[("name", string("value"))]),
                                )])),
                            ),
                        ],
                    ),
                ),
            ],
        )
    );

    let card = &views[1];
    assert_eq!(card.id, name("coffee/brew_card@1"));
    assert_eq!(card.slot, ViewSlot::Body);
    assert_eq!(card.densities, vec![ViewDensity::Card, ViewDensity::Page]);
    assert_eq!(card.match_spec.schema, Some(name("coffee/brew@1")));
    assert_eq!(card.match_spec.traits.len(), 1);

    let metric = |label: &str, value: CanonicalValue| {
        node("metric", &[("label", string(label)), ("value", value)])
    };
    let fmt = |template: &str, path: &str| {
        node(
            "fmt",
            &[
                ("tpl", string(template)),
                ("args", list(vec![node("get", &[("path", string(path))])])),
            ],
        )
    };
    let expected = node(
        "col",
        &[
            ("gap", string("sm")),
            (
                "children",
                list(vec![
                    node(
                        "row",
                        &[
                            ("gap", string("sm")),
                            ("wrap", CanonicalValue::Bool(true)),
                            (
                                "children",
                                list(vec![
                                    metric(
                                        "粉水比",
                                        node("get", &[("path", string("Brew.ratio"))]),
                                    ),
                                    metric("水温", fmt("{0} °C", "Brew.temp_c")),
                                    metric("耗时", fmt("{0} s", "Brew.seconds")),
                                ]),
                            ),
                        ],
                    ),
                    node(
                        "when",
                        &[
                            ("cond", node("get", &[("path", string("Brew.curve"))])),
                            (
                                "then",
                                node(
                                    "sparkline",
                                    &[("points", node("get", &[("path", string("Brew.curve"))]))],
                                ),
                            ),
                        ],
                    ),
                    node(
                        "when",
                        &[
                            (
                                "cond",
                                node(
                                    "eq",
                                    &[("left", node("density", &[])), ("right", string("page"))],
                                ),
                            ),
                            (
                                "then",
                                node(
                                    "button",
                                    &[
                                        ("label", string("按此参数再冲一杯")),
                                        ("kind", string("ghost")),
                                        (
                                            "on_tap",
                                            node(
                                                "construct",
                                                &[
                                                    ("schema", string("coffee/brew@1")),
                                                    (
                                                        "args",
                                                        CanonicalValue::Map(BTreeMap::from([
                                                            (
                                                                "bean".to_owned(),
                                                                node(
                                                                    "get",
                                                                    &[(
                                                                        "path",
                                                                        string("Brew.bean"),
                                                                    )],
                                                                ),
                                                            ),
                                                            (
                                                                "ratio".to_owned(),
                                                                node(
                                                                    "get",
                                                                    &[(
                                                                        "path",
                                                                        string("Brew.ratio"),
                                                                    )],
                                                                ),
                                                            ),
                                                        ])),
                                                    ),
                                                ],
                                            ),
                                        ),
                                    ],
                                ),
                            ),
                        ],
                    ),
                ]),
            ),
        ],
    );
    assert_eq!(card.render, expected);

    let reading = load(READING);
    let row = &reading.views()[0];
    assert_eq!(row.id, name("reading/shelf_row@1"));
    assert_eq!(row.slot, ViewSlot::Root);
    assert_eq!(row.densities, vec![ViewDensity::Row]);
    assert_eq!(row.match_spec.projection.as_deref(), Some("reading/shelf"));
    assert_eq!(row.match_spec.schema, None);
    assert!(row.match_spec.traits.is_empty());
    assert_eq!(row.label, None);
    assert_eq!(
        row.render,
        node(
            "row",
            &[
                ("gap", string("md")),
                ("align", string("center")),
                (
                    "children",
                    list(vec![
                        node(
                            "badge",
                            &[
                                ("value", node("get", &[("path", string("row.status"))])),
                                ("tone", string("neutral")),
                            ],
                        ),
                        node(
                            "text",
                            &[
                                ("value", node("get", &[("path", string("row.title"))])),
                                ("role", string("title")),
                                ("max_lines", int(1)),
                            ],
                        ),
                        node(
                            "text",
                            &[
                                ("value", node("get", &[("path", string("row.author"))])),
                                ("role", string("caption")),
                                ("max_lines", int(1)),
                            ],
                        ),
                    ]),
                ),
            ],
        )
    );
}

#[test]
fn render_function_is_rejected_with_a_pointer_to_ui_when() {
    let source = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row" },
  render  = function(d) return d end,
}
"#;
    let error = error(source);
    let text = error.to_string();
    assert!(text.contains("not a function"), "unexpected error: {text}");
    assert!(text.contains("ui.when / ui.switch / ui.each"), "{text}");
    assert!(text.contains("view 'coffee/brew_rating@1'"), "{text}");
}

#[test]
fn rejects_illegal_slot() {
    let source = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "sidebar",
  density = { "row" },
  render  = ui.get("Brew.rating"),
}
"#;
    let text = error(source).to_string();
    assert!(text.contains("unknown slot `sidebar`"), "{text}");
    assert!(text.contains("view 'coffee/brew_rating@1'"), "{text}");
}

#[test]
fn rejects_empty_density_and_duplicates_are_collapsed() {
    let empty = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = {},
  render  = ui.get("Brew.rating"),
}
"#;
    let text = error(empty).to_string();
    assert!(text.contains("non-empty"), "{text}");

    let duplicated = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row", "row", "card" },
  render  = ui.get("Brew.rating"),
}
"#;
    let plugin = load(duplicated);
    assert_eq!(
        plugin.views()[0].densities,
        vec![ViewDensity::Row, ViewDensity::Card]
    );
}

#[test]
fn rejects_match_without_selector() {
    let source = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = {},
  slot    = "trail",
  density = { "row" },
  render  = ui.get("Brew.rating"),
}
"#;
    let text = error(source).to_string();
    assert!(
        text.contains("`match` must specify schema, projection or traits"),
        "{text}"
    );
}

#[test]
fn rejects_view_without_major_version() {
    let source = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row" },
  render  = ui.get("Brew.rating"),
}
"#;
    let text = error(source).to_string();
    assert!(text.contains("@major"), "{text}");
}

#[test]
fn nested_control_flow_actions_and_recursion_become_plain_data() {
    let reading = load(READING);
    let page = &reading.views()[1];
    assert_eq!(page.slot, ViewSlot::Children);
    let CanonicalValue::Map(root) = &page.render else {
        panic!("root is a map");
    };
    assert_eq!(root.get("$node"), Some(&string("col")));
    assert_eq!(root.get("align"), Some(&string("stretch")));
    let Some(CanonicalValue::List(children)) = root.get("children") else {
        panic!("children list");
    };
    assert_eq!(children.len(), 4);

    let CanonicalValue::Map(switch) = &children[0] else {
        panic!("switch node");
    };
    assert_eq!(switch.get("$node"), Some(&string("switch")));
    assert_eq!(
        switch.get("expr"),
        Some(&node("get", &[("path", string("row.status"))]))
    );
    let Some(CanonicalValue::Map(cases)) = switch.get("cases") else {
        panic!("cases map");
    };
    assert_eq!(cases.len(), 1);
    assert!(cases.contains_key("open"));
    assert_eq!(
        switch.get("default"),
        Some(&node(
            "badge",
            &[
                ("value", node("get", &[("path", string("row.status"))])),
                ("tone", string("warn")),
            ]
        ))
    );

    let CanonicalValue::Map(each) = &children[1] else {
        panic!("each node");
    };
    assert_eq!(each.get("$node"), Some(&string("each")));
    assert_eq!(each.get("var"), Some(&string("tag")));
    assert_eq!(
        each.get("list"),
        Some(&node("get", &[("path", string("row.tags"))]))
    );

    assert_eq!(
        children[2],
        node(
            "embed",
            &[
                ("ref", node("get", &[("path", string("id"))])),
                ("density", string("card")),
            ]
        )
    );

    assert_eq!(
        children[3],
        node(
            "container",
            &[
                ("projection", string("reading/shelf")),
                ("key_prefix", node("get", &[("path", string("id"))])),
                ("lens", string("list")),
                ("item_density", string("row")),
            ]
        )
    );
}

#[test]
fn call_and_construct_keep_only_plain_arguments() {
    let source = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row" },
  render  = ui.button({
    label  = "保存",
    icon   = "check",
    kind   = "primary",
    on_tap = ui.call("coffee/Brew@1", "set_rating", {
      rating = ui.arg("value"),
      note   = ui.coalesce(ui.get("Brew.note"), ui.param("fallback")),
      dry    = ui.construct("coffee/brew@1", { bean = ui.get("Brew.bean") }),
    }),
  }),
}
"#;
    let plugin = load(source);
    let CanonicalValue::Map(button) = &plugin.views()[0].render else {
        panic!("button node");
    };
    assert_eq!(button.get("icon"), Some(&string("check")));
    assert_eq!(button.get("kind"), Some(&string("primary")));
    let Some(CanonicalValue::Map(call)) = button.get("on_tap") else {
        panic!("call node");
    };
    assert_eq!(call.get("trait"), Some(&string("coffee/Brew@1")));
    assert_eq!(call.get("method"), Some(&string("set_rating")));
    let Some(CanonicalValue::Map(args)) = call.get("args") else {
        panic!("args map");
    };
    assert_eq!(
        args.get("rating"),
        Some(&node("arg", &[("name", string("value"))]))
    );
    assert_eq!(
        args.get("note"),
        Some(&node(
            "coalesce",
            &[(
                "items",
                list(vec![
                    node("get", &[("path", string("Brew.note"))]),
                    node("param", &[("name", string("fallback"))]),
                ])
            )]
        ))
    );
    let Some(CanonicalValue::Map(construct)) = args.get("dry") else {
        panic!("construct node");
    };
    assert_eq!(construct.get("schema"), Some(&string("coffee/brew@1")));
}

#[test]
fn ui_table_is_read_only() {
    let source = r#"
plugin "coffee" { api = 1 }
ui.get = function() return 1 end
"#;
    let text = error(source).to_string();
    assert!(text.contains("readonly table"), "{text}");

    let reassign = r#"
plugin "coffee" { api = 1 }
ui = {}
"#;
    let text = error(reassign).to_string();
    assert!(text.contains("cannot assign global `ui`"), "{text}");
}

#[test]
fn rejects_unknown_ui_nodes_and_options() {
    let unknown_node = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row" },
  render  = { ["$node"] = "sparkles" },
}
"#;
    let text = error(unknown_node).to_string();
    assert!(text.contains("unknown ui node `sparkles`"), "{text}");

    let unknown_option = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row" },
  render  = ui.text(ui.get("Brew.rating"), { role = "body", sise = 3 }),
}
"#;
    let text = error(unknown_option).to_string();
    assert!(text.contains("unknown option"), "{text}");

    let bad_token = r#"
plugin "coffee" { api = 1 }

view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",
  density = { "row" },
  render  = ui.col({ gap = "16" }, { ui.get("Brew.rating") }),
}
"#;
    let text = error(bad_token).to_string();
    assert!(text.contains("must be one of lg/md/sm/xs"), "{text}");
}

#[test]
fn keeps_the_original_declaration_slice() {
    let coffee = load(COFFEE);
    let rating = &coffee.views()[0];
    assert!(
        rating.source.starts_with("view \"coffee/brew_rating@1\" {"),
        "{}",
        rating.source
    );
    assert!(rating.source.contains("doc = \"0-5 星点按打分。\""));
    assert!(rating.source.trim_end().ends_with('}'));
    assert!(!rating.source.contains("coffee/brew_card@1"));

    let card = &coffee.views()[1];
    assert!(
        card.source.starts_with("view \"coffee/brew_card@1\" {"),
        "{}",
        card.source
    );
    assert!(!card.source.contains("brew_rating"));
}
