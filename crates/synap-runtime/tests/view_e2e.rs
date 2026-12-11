//! 012 声明式 UI 插件端到端闭环：草稿试装 → 静态校验 → catalog / view_info → apply →
//! remove_view → 实体无损。
//!
//! 演示插件是 `evals/plugins/coffee.lua`（真实可安装的 `.lua` 文件，不是测试内联夹具）。
//! 这里只经 `Engine` 的公开接口走一遍，验证同一条 view 在草稿、main 与卸载后都按
//! docs/012-ui-composition.md 的契约表现。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use synap_core::{CanonicalValue, ProjNamespace, TraitId};
use synap_runtime::{to_json, DraftApply, Engine, VersionedName, STDLIB};
use synap_store::{KeyWindow, MasterCustody, ScanDir, Volume, MAIN_ROOT};

/// 示范插件原样从仓库里读，保证测试覆盖的就是用户会装的那份文件。
const COFFEE: &str = include_str!("../../../evals/plugins/coffee.lua");

const CARD_VIEW: &str = "coffee/brew_card@1";
const RATING_VIEW: &str = "coffee/brew_rating@1";

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-view-e2e-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self { path }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn create(path: &Path) -> Volume {
    Volume::create(path, MasterCustody::Embedded)
        .expect("create volume")
        .volume
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn trait_id(text: &str) -> TraitId {
    let (name, major) = text.rsplit_once('@').expect("@major");
    TraitId::parse(name, major.parse().expect("major")).expect("trait id")
}

fn map(pairs: &[(&str, CanonicalValue)]) -> CanonicalValue {
    CanonicalValue::Map(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect(),
    )
}

fn text(value: &str) -> CanonicalValue {
    CanonicalValue::String(value.to_owned())
}

/// 目录里的视图轻量索引；不存在时返回 `None`。
fn catalog_view<'a>(catalog: &'a Value, id: &str) -> Option<&'a Value> {
    catalog["views"]
        .as_array()
        .unwrap_or_else(|| panic!("catalog.views must be an array: {catalog}"))
        .iter()
        .find(|entry| entry["id"] == id)
}

fn view_ids(catalog: &Value) -> Vec<String> {
    catalog["views"]
        .as_array()
        .expect("catalog.views")
        .iter()
        .map(|entry| entry["id"].as_str().expect("view id").to_owned())
        .collect()
}

fn rows(engine: &Engine, root: &str, projection: &str) -> Vec<Value> {
    let namespace: ProjNamespace = engine
        .projection_namespace_at(root, projection)
        .unwrap_or_else(|| panic!("projection `{projection}` on `{root}`"));
    engine
        .volume()
        .view(root)
        .expect("view")
        .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 16)
        .expect("range")
        .rows
        .into_iter()
        .map(|row| to_json(&CanonicalValue::decode(&row.value).expect("row decodes")))
        .collect()
}

fn trait_value<'a>(entity: &'a Value, trait_name: &str) -> &'a Value {
    &entity["traits"][trait_name]
}

/// 演示插件里 `brew_card` 的 AST 断言：指标、曲线与 page 密度按钮都在。
fn assert_brew_card_ast(view: &Value) {
    assert_eq!(view["id"], CARD_VIEW);
    assert_eq!(view["slot"], "body");
    assert_eq!(view["density"], serde_json::json!(["card", "page"]));
    assert_eq!(
        view["match"],
        serde_json::json!({
            "schema": "coffee/brew@1",
            "projection": null,
            "traits": ["coffee/Brew@1"],
        })
    );
    let render = &view["render"];
    assert_eq!(render["$node"], "col");
    let children = render["children"].as_array().expect("col children");
    assert_eq!(children.len(), 3);
    let metrics = children[0]["children"].as_array().expect("metric row");
    let labels: Vec<_> = metrics
        .iter()
        .map(|metric| metric["label"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(labels, ["粉水比", "水温", "耗时"]);
    assert_eq!(children[1]["then"]["$node"], "sparkline");
    assert_eq!(children[1]["then"]["points"]["path"], "Brew.curve");
    assert_eq!(children[2]["then"]["$node"], "button");
    assert_eq!(
        children[2]["then"]["on_tap"]["$node"], "construct",
        "{view}"
    );
}

fn assert_brew_rating_ast(view: &Value) {
    assert_eq!(view["id"], RATING_VIEW);
    assert_eq!(view["slot"], "trail");
    assert_eq!(view["density"], serde_json::json!(["row", "card", "page"]));
    assert_eq!(view["match"]["schema"], Value::Null);
    assert_eq!(
        view["match"]["traits"],
        serde_json::json!(["coffee/Brew@1"])
    );
    let render = &view["render"];
    assert_eq!(render["$node"], "stars");
    assert_eq!(render["value"]["path"], "Brew.rating");
    assert_eq!(render["max"], 5);
    assert_eq!(render["on_change"]["$node"], "call");
    assert_eq!(render["on_change"]["trait"], "coffee/Brew@1");
    assert_eq!(render["on_change"]["method"], "set_rating");
    assert_eq!(
        render["on_change"]["args"]["rating"],
        serde_json::json!({"$node": "arg", "name": "value"})
    );
}

#[test]
fn coffee_plugin_closes_the_loop_from_draft_to_removed_view() {
    let file = TempFile::new();
    let mut engine =
        Engine::open(create(&file.path), &[STDLIB.as_bytes()], 7).expect("open engine");
    assert!(
        catalog_view(&engine.catalog().expect("main catalog"), CARD_VIEW).is_none(),
        "main starts without the coffee views"
    );

    // 1. 同一草稿里装 schema + projection + 两条 view，并写入样本实体。
    let draft = engine.open_draft().expect("open draft");
    engine
        .stage_plugin(&draft, COFFEE.as_bytes())
        .expect("stage the coffee plugin");
    let draft_root = Volume::draft_root_name(&draft);

    let entity = engine
        .create_in_draft(
            &draft,
            &name("coffee/brew@1"),
            &map(&[
                ("bean", text("耶加雪菲")),
                ("ratio", CanonicalValue::Float(16.5)),
                ("temp_c", CanonicalValue::Int(92)),
                ("seconds", CanonicalValue::Int(28)),
                (
                    "curve",
                    CanonicalValue::List(vec![
                        CanonicalValue::Float(1.0),
                        CanonicalValue::Float(3.0),
                        CanonicalValue::Float(2.0),
                        CanonicalValue::Float(5.0),
                        CanonicalValue::Float(4.0),
                    ]),
                ),
                ("text", text("蜜桃与红茶尾韵")),
            ]),
        )
        .expect("construct in the draft");

    let draft_catalog = engine.catalog_at(&draft_root).expect("draft catalog");
    let card = catalog_view(&draft_catalog, CARD_VIEW).expect("draft lists brew_card");
    assert_eq!(card["plugin"], "coffee");
    assert_eq!(card["label"], "萃取参数");
    assert!(
        card["revision"].as_str().is_some_and(|rev| rev.len() == 64),
        "the lightweight index carries the 64-hex revision: {card}"
    );
    assert!(
        card.get("render").is_none(),
        "catalog is not the UI tree: {card}"
    );
    assert!(
        catalog_view(&draft_catalog, RATING_VIEW).is_some(),
        "the sibling view installs in the same draft"
    );

    // 草稿的 view_info 带完整 render AST；main 还看不见。
    let card_info = engine
        .view_info_at(&draft_root, CARD_VIEW)
        .expect("draft view detail");
    assert_brew_card_ast(&card_info);
    let rating_info = engine
        .view_info_at(&draft_root, RATING_VIEW)
        .expect("draft rating detail");
    assert_brew_rating_ast(&rating_info);
    assert!(
        engine.view_info(CARD_VIEW).is_err(),
        "unpublished views are invisible on main"
    );
    assert!(
        catalog_view(&engine.catalog().expect("main catalog"), CARD_VIEW).is_none(),
        "main catalog must not see the draft"
    );

    // 草稿投影直接消费同批安装的定义与样本实体。
    let draft_rows = rows(&engine, &draft_root, "coffee/recent");
    assert_eq!(draft_rows.len(), 1, "{draft_rows:?}");
    assert_eq!(draft_rows[0]["bean"], "耶加雪菲");
    assert_eq!(draft_rows[0]["id"]["$ref"], entity.to_string());
    assert_eq!(draft_rows[0]["rating"], 0);

    // 2. 安装期静态校验：同一草稿里写错字段直接拒绝，草稿根不动。
    let broken = COFFEE.replacen("ui.get(\"Brew.ratio\")", "ui.get(\"Brew.raito\")", 1);
    assert_ne!(broken, COFFEE, "the fixture must contain Brew.ratio");
    let rejected = engine.open_draft().expect("open a second draft");
    let rejected_root = Volume::draft_root_name(&rejected);
    let before = engine
        .catalog_at(&rejected_root)
        .expect("second draft catalog");
    let error = engine
        .stage_plugin(&rejected, broken.as_bytes())
        .expect_err("a typo in ui.get must be rejected at install time");
    let message = error.to_string();
    assert!(
        message.contains(CARD_VIEW) && message.contains("raito"),
        "the error must locate the view and the bad field: {message}"
    );
    assert_eq!(
        engine
            .catalog_at(&rejected_root)
            .expect("second draft catalog"),
        before,
        "a rejected install leaves the draft untouched"
    );
    engine
        .discard_draft(&rejected)
        .expect("discard the rejected draft");

    // 3. 应用到 main：定义与实体一起落地，目录与详情仍说同一份事实。
    assert_eq!(
        engine.apply_draft(&draft, true).expect("apply draft"),
        DraftApply::Applied
    );
    let catalog = engine.catalog().expect("main catalog");
    assert_eq!(
        view_ids(&catalog),
        vec![CARD_VIEW.to_owned(), RATING_VIEW.to_owned()]
    );
    assert_eq!(
        engine
            .view_info_at(MAIN_ROOT, CARD_VIEW)
            .expect("main view detail"),
        engine.view_info(CARD_VIEW).expect("main view detail")
    );
    assert_brew_card_ast(&engine.view_info(CARD_VIEW).expect("main card"));
    assert_brew_rating_ast(&engine.view_info(RATING_VIEW).expect("main rating"));

    let main_rows = rows(&engine, MAIN_ROOT, "coffee/recent");
    assert_eq!(main_rows.len(), 1, "{main_rows:?}");
    assert_eq!(main_rows[0]["bean"], "耶加雪菲");
    assert_eq!(main_rows[0]["title"], "耶加雪菲 · 冲煮");

    let entity_json = engine.get_entity(entity).expect("entity on main");
    assert_eq!(entity_json["schema"], "coffee/brew@1");
    assert_eq!(trait_value(&entity_json, "coffee/Brew@1")["rating"], 0);
    assert_eq!(
        trait_value(&entity_json, "coffee/Brew@1")["curve"],
        serde_json::json!([1.0, 3.0, 2.0, 5.0, 4.0])
    );

    // 4. 点星写回：窄腰 set_rating 落盘，评分进入实体与投影。
    engine
        .write(
            entity,
            &trait_id("coffee/Brew@1"),
            "set_rating",
            &map(&[("rating", CanonicalValue::Int(4))]),
        )
        .expect("set_rating on main");
    let rated = engine.get_entity(entity).expect("rated entity");
    assert_eq!(trait_value(&rated, "coffee/Brew@1")["rating"], 4);
    assert_eq!(rows(&engine, MAIN_ROOT, "coffee/recent")[0]["rating"], 4);

    // 5. 撤下整卡 view：目录与详情立即消失，数据与另一条 view 原样保留。
    engine
        .remove_view(&name(CARD_VIEW))
        .expect("remove brew_card");
    let catalog = engine.catalog().expect("catalog after removal");
    assert_eq!(view_ids(&catalog), vec![RATING_VIEW.to_owned()]);
    let error = engine
        .view_info(CARD_VIEW)
        .expect_err("removed views are gone");
    assert!(error.to_string().contains(CARD_VIEW), "{error}");
    assert!(
        engine.view_info(RATING_VIEW).is_ok(),
        "removing one view must not touch its siblings"
    );

    let intact = engine.get_entity(entity).expect("entity after removal");
    assert_eq!(intact["schema"], "coffee/brew@1");
    assert_eq!(trait_value(&intact, "coffee/Brew@1")["bean"], "耶加雪菲");
    assert_eq!(trait_value(&intact, "coffee/Brew@1")["rating"], 4);
    let after_remove = rows(&engine, MAIN_ROOT, "coffee/recent");
    assert_eq!(after_remove.len(), 1, "projection remains readable");
    assert_eq!(after_remove[0]["ratio"], 16.5);
    assert!(after_remove[0]["body"]
        .as_str()
        .unwrap_or_default()
        .contains("蜜桃"));

    // 数据不仅可读还可写：编辑，以及同一 5 星控件背后的写方法。
    engine
        .write(
            entity,
            &trait_id("coffee/Brew@1"),
            "set_rating",
            &map(&[("rating", CanonicalValue::Int(5))]),
        )
        .expect("still writable after the view is removed");

    // 6. 重开：卸载不会被合成回来，评分持久化，实体与投影照常读写。
    drop(engine);
    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let engine = Engine::open(volume, &[STDLIB.as_bytes()], 7).expect("reopen engine");
    let catalog = engine.catalog().expect("catalog after reopen");
    assert_eq!(view_ids(&catalog), vec![RATING_VIEW.to_owned()]);
    assert!(engine.view_info(CARD_VIEW).is_err());
    assert_brew_rating_ast(&engine.view_info(RATING_VIEW).expect("rating after reopen"));

    let reopened = engine.get_entity(entity).expect("entity after reopen");
    assert_eq!(trait_value(&reopened, "coffee/Brew@1")["rating"], 5);
    assert_eq!(rows(&engine, MAIN_ROOT, "coffee/recent")[0]["rating"], 5);
}
