use synap_runtime::{Registry, STDLIB};

const PLUGINS: &str = include_str!("../../../client-windows/Synap.Desktop/Guide/Plugins.md");
const CONTROLS: &str = include_str!("../../../client-windows/Synap.Desktop/Guide/Controls.md");
const COFFEE: &str = include_str!("../../../evals/plugins/coffee.lua");

fn examples(markdown: &str) -> impl Iterator<Item = &str> {
    markdown
        .split("```")
        .skip(1)
        .step_by(2)
        .filter_map(|block| block.strip_prefix("lua"))
        .map(str::trim)
}

#[test]
fn complete_files_install_in_tutorial_order() {
    let mut sources = vec![STDLIB.as_bytes()];
    for example in examples(PLUGINS) {
        sources.push(example.as_bytes());
        Registry::load(sources.iter().copied()).expect("guide plugin must install");
    }
    assert_eq!(sources.len(), 5);
}

#[test]
fn validate_control_expressions_with_their_dependencies() {
    let mut source = String::from("plugin \"guide.test\" { api = 1 }\n");
    for (idx, example) in examples(CONTROLS).enumerate() {
        source.push_str(&format!(
            r#"
view "guide.test/example{idx}@1" {{
  match = {{ projection = "sys/timeline",
    traits = {{ "std/Titled@1", "std/HasText@1", "std/Checkable@1", "coffee/Brew@1" }} }},
  slot = "root", density = {{ "page" }},
  render = {example}
}}
"#
        ));
    }
    let registry = Registry::load([STDLIB.as_bytes(), COFFEE.as_bytes(), source.as_bytes()])
        .expect("invalid guide control expression");
    let count = registry
        .views()
        .filter(|(p, _)| p.id() == "guide.test")
        .count();
    assert!(count >= 20, "only checked {count} code blocks");
    println!("validated {count} render expressions");
}
