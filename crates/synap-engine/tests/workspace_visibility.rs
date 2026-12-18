//! 系统对象保护与业务可见性的边界。
//!
//! 工作区页面是导航用的系统对象：它声明空的 `std/Searchable@1`（不参与搜索），
//! 但侧栏里的业务可见性仍由页面自己的 `listed` 决定。这两件事不能互相顶替。

use serde_json::json;
use synap_engine::open_session;
use synap_surface::Library;

#[test]
fn a_workspace_page_is_listed_in_the_sidebar_but_absent_from_search() {
    let temp = tempfile::tempdir().unwrap();
    let session = open_session(&temp.path().join("vault"), "t22").unwrap();
    let page = session
        .library
        .create_entity(
            "synap.workspace/page@2",
            json!({ "title": "咖啡页面", "projection": "sys/timeline" }),
        )
        .unwrap();
    let note = session
        .library
        .create_entity(
            "synap.workspace/note@1",
            json!({ "title": "咖啡笔记", "text": "耶加雪菲" }),
        )
        .unwrap();

    // 侧栏看得到：页面投影照常带着这条新页。
    let pages = session
        .library
        .rows("synap.workspace/pages", None, 50)
        .unwrap();
    assert!(
        pages.iter().any(|row| row["id"] == json!({ "$ref": page })),
        "{pages:?}"
    );

    // 搜索语料里没有：同一条查询只召回笔记。
    let hits = session.library.search("咖啡", 20, None).unwrap();
    assert_eq!(
        hits.iter().map(|row| row["id"].clone()).collect::<Vec<_>>(),
        vec![json!(note)],
        "{hits:?}"
    );
    assert!(session
        .library
        .search("耶加", 20, None)
        .unwrap()
        .iter()
        .all(|row| row["id"] != json!(page)));
}
