//! 工作区入口图标、改名，以及情景页目录的边界。
//!
//! `synap.workspace/context_pages` 只收录指向具备 `std/Context@1` 的页面，
//! 含隐藏页；普通投影页、指向非情景的页都不进入。判定走 Trait 连接，不看
//! Schema 名、图标或标题。

use serde_json::{json, Value};
use synap_engine::open_session;
use synap_surface::{Library, MetadataQuery};

fn rows(library: &dyn Library, projection: &str) -> Vec<Value> {
    library.rows(projection, None, 80).unwrap()
}

fn ids(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .map(|row| row["id"]["$ref"].as_str().unwrap().to_owned())
        .collect()
}

fn row_of<'a>(rows: &'a [Value], page: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["id"]["$ref"] == json!(page))
        .unwrap_or_else(|| panic!("missing page {page} in {rows:?}"))
}

fn field<'a>(entity: &'a Value, name: &str) -> &'a Value {
    &entity["fields"][name]
}

#[test]
fn context_pages_follow_context_trait_not_schema_icon_or_title() {
    let temp = tempfile::tempdir().unwrap();
    let session = open_session(&temp.path().join("vault"), "context-pages").unwrap();
    let library = &*session.library;

    let catalog = library.metadata(MetadataQuery::Describe, None).unwrap();
    let projections = catalog["projections"].as_array().unwrap();
    assert!(
        projections
            .iter()
            .any(|item| item["name"] == json!("synap.workspace/context_pages")),
        "{catalog}"
    );
    let page_trait = catalog["traits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!("synap.workspace/Page@2"))
        .unwrap();
    assert_eq!(page_trait["write"]["set_icon"]["args"]["icon"], "text");

    let travel = library
        .create_entity("std/context@1", json!({ "title": "旅行" }))
        .unwrap();
    let note = library
        .create_entity(
            "synap.workspace/note@1",
            json!({ "title": "便条", "text": "不是情景" }),
        )
        .unwrap();
    library
        .plugin(
            r#"
plugin "test.board" { api = 1 }
schema "test.board/board" {
  compose = { title = "std/Title@1", members = "std/Members@1" },
  args = { title = "text" },
  construct = function(a) return { title = a.title, members = {} } end,
}
"#,
            true,
            None,
        )
        .unwrap();
    let board = library
        .create_entity("test.board/board@1", json!({ "title": "看板" }))
        .unwrap();

    let pin = library
        .create_entity(
            "synap.workspace/page@2",
            json!({
                "title": "旅行",
                "projection": "synap.workspace/contexts",
                "icon": "context",
            }),
        )
        .unwrap();
    let note_page = library
        .create_entity(
            "synap.workspace/page@2",
            json!({
                "title": "便条入口",
                "entity": { "$ref": note },
                "icon": "context",
            }),
        )
        .unwrap();
    let travel_page = library
        .create_entity(
            "synap.workspace/page@2",
            json!({
                "title": "旅行入口",
                "entity": { "$ref": travel },
                "icon": "pin",
                "listed": false,
                "position": 30,
            }),
        )
        .unwrap();
    let travel_again = library
        .create_entity(
            "synap.workspace/page@2",
            json!({
                "title": "另一旅行入口",
                "entity": { "$ref": travel },
                "position": 40,
            }),
        )
        .unwrap();
    let board_page = library
        .create_entity(
            "synap.workspace/page@2",
            json!({
                "title": "看板入口",
                "entity": { "$ref": board },
                "icon": "board",
                "position": 50,
            }),
        )
        .unwrap();

    let pages = rows(library, "synap.workspace/pages");
    let all_pages = rows(library, "synap.workspace/all_pages");
    assert!(ids(&pages).contains(&pin), "{pages:?}");
    assert!(ids(&all_pages).contains(&travel_page), "{all_pages:?}");
    assert!(
        !ids(&pages).contains(&travel_page),
        "隐藏页仍只出现在 all_pages: {pages:?}"
    );

    let context_pages = rows(library, "synap.workspace/context_pages");
    let context_ids = ids(&context_pages);
    assert!(context_ids.contains(&travel_page), "{context_pages:?}");
    assert!(context_ids.contains(&travel_again), "{context_pages:?}");
    assert!(context_ids.contains(&board_page), "{context_pages:?}");
    assert!(!context_ids.contains(&pin), "{context_pages:?}");
    assert!(!context_ids.contains(&note_page), "{context_pages:?}");
    for row in &context_pages {
        assert!(row["id"]["$ref"].is_string(), "{row:?}");
        assert!(row["entity"]["$ref"].is_string(), "{row:?}");
        assert!(row.get("members").is_none(), "{row:?}");
        assert!(row.get("body").is_none(), "{row:?}");
        assert!(row.get("member_count").is_none(), "{row:?}");
    }
    assert_eq!(
        row_of(&context_pages, &travel_page)["entity"],
        json!({ "$ref": travel })
    );
    assert_eq!(
        row_of(&context_pages, &travel_again)["entity"],
        json!({ "$ref": travel })
    );
    assert_eq!(
        row_of(&context_pages, &board_page)["entity"],
        json!({ "$ref": board })
    );

    library
        .call_entity(
            &travel_page,
            "synap.workspace/Page@2",
            "set_icon",
            json!({ "icon": "star" }),
        )
        .unwrap();
    library
        .call_entity(
            &travel_page,
            "std/Titled@1",
            "set_title",
            json!({ "title": "改过的入口" }),
        )
        .unwrap();
    let stored = library.get_entity(&travel_page).unwrap();
    assert_eq!(field(&stored, "icon"), "star");
    assert_eq!(field(&stored, "title"), "改过的入口");
    assert_eq!(field(&stored, "entity"), &json!({ "$ref": travel }));
    let after_edit = rows(library, "synap.workspace/context_pages");
    let edited = row_of(&after_edit, &travel_page);
    assert_eq!(edited["title"], "改过的入口");
    assert_eq!(edited["context_title"], "旅行");
    assert_eq!(edited["entity"], json!({ "$ref": travel }));
    assert_eq!(
        library.get_entity(&travel).unwrap()["fields"]["title"],
        "旅行"
    );

    library
        .call_entity(
            &travel_page,
            "synap.workspace/Page@2",
            "set_icon",
            json!({ "icon": "" }),
        )
        .unwrap();
    let reset = library.get_entity(&travel_page).unwrap();
    assert!(
        reset["fields"].get("icon").is_none() || reset["fields"]["icon"].is_null(),
        "{reset}"
    );
    assert_eq!(field(&reset, "entity"), &json!({ "$ref": travel }));
    assert_eq!(field(&reset, "title"), "改过的入口");

    library.delete_entity(&travel).unwrap();
    let after_delete = rows(library, "synap.workspace/context_pages");
    let remaining = ids(&after_delete);
    assert!(!remaining.contains(&travel_page), "{after_delete:?}");
    assert!(!remaining.contains(&travel_again), "{after_delete:?}");
    assert!(remaining.contains(&board_page), "{after_delete:?}");
    assert!(
        ids(&rows(library, "synap.workspace/all_pages")).contains(&travel_page),
        "目标删除后页面本身仍可留在 all_pages"
    );
}

#[test]
fn workspace_plugin_reload_keeps_page_methods_and_context_pages() {
    let temp = tempfile::tempdir().unwrap();
    let vault = temp.path().join("vault");
    let page;
    let context;
    {
        let session = open_session(&vault, "reload").unwrap();
        context = session
            .library
            .create_entity("std/context@1", json!({ "title": "重开" }))
            .unwrap();
        page = session
            .library
            .create_entity(
                "synap.workspace/page@2",
                json!({
                    "title": "重开入口",
                    "entity": { "$ref": context },
                    "icon": "context",
                }),
            )
            .unwrap();
        session
            .library
            .call_entity(
                &page,
                "synap.workspace/Page@2",
                "set_icon",
                json!({ "icon": "flag" }),
            )
            .unwrap();
    }
    let session = open_session(&vault, "reload").unwrap();
    let stored = session.library.get_entity(&page).unwrap();
    assert_eq!(stored["fields"]["icon"], "flag");
    assert_eq!(stored["fields"]["entity"], json!({ "$ref": context }));
    let context_pages = rows(&*session.library, "synap.workspace/context_pages");
    assert!(ids(&context_pages).contains(&page), "{context_pages:?}");
    session
        .library
        .call_entity(
            &page,
            "std/Titled@1",
            "set_title",
            json!({ "title": "重开后改名" }),
        )
        .unwrap();
    assert_eq!(
        session.library.get_entity(&page).unwrap()["fields"]["title"],
        "重开后改名"
    );
}
