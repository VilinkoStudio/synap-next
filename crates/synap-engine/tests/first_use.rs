//! 解释状态推迟到第一次执行时才建以后，第一批请求、换库和重开照常工作。

use std::sync::Arc;

use serde_json::json;
use synap_engine::{open_session, EngineLibrary};
use synap_surface::Library;

const NOTE: &str = "synap.workspace/note@1";

fn note(library: &EngineLibrary, title: &str) -> String {
    library
        .create_entity(NOTE, json!({ "title": title, "text": "正文" }))
        .unwrap()
}

/// 自带的预设行也有标题，只看这里写的。
fn titles(library: &EngineLibrary) -> Vec<String> {
    let mut found: Vec<String> = library
        .rows("synap.workspace/previews", None, 200)
        .unwrap()
        .iter()
        .filter(|row| row["schema"] == json!(NOTE))
        .map(|row| {
            row["traits"]["std/Titled@1"]["title"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    found.sort();
    found
}

#[test]
fn the_first_requests_after_reopening_may_arrive_together() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    drop(open_session(&dir, "first-use").unwrap());

    let library = open_session(&dir, "first-use").unwrap().library;
    let writers: Vec<_> = (0..8)
        .map(|index| {
            let library = Arc::clone(&library);
            std::thread::spawn(move || {
                let title = format!("并发 {index}");
                let id = note(&library, &title);
                // 写完立刻读得到自己：第一次建解释状态没有漏掉投影。
                assert!(titles(&library).contains(&title));
                library
                    .call_entity(
                        &id,
                        "std/Titled@1",
                        "set_title",
                        json!({ "title": format!("改 {index}") }),
                    )
                    .unwrap();
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    let expected: Vec<String> = (0..8).map(|index| format!("改 {index}")).collect();
    assert_eq!(titles(&library), expected);
}

#[test]
fn switching_vaults_and_back_keeps_each_vaults_own_records() {
    let temp = tempfile::tempdir().unwrap();
    let (one, two) = (temp.path().join("one"), temp.path().join("two"));
    let open = |dir| open_session(dir, "switch").unwrap().library;

    let library = open(&one);
    note(&library, "甲");
    drop(library);
    let library = open(&two);
    note(&library, "乙");
    drop(library);

    // 回来以后先读后写：读不需要解释状态，写要现建。
    let library = open(&one);
    assert_eq!(titles(&library), ["甲"]);
    note(&library, "丙");
    assert_eq!(titles(&library), ["丙", "甲"]);
    drop(library);
    assert_eq!(titles(&open(&two)), ["乙"]);
    assert_eq!(titles(&open(&one)), ["丙", "甲"]);
}
