//! 工作稿在真实库里的边界：写作过程不进 main，正式保存只留下最后一版，
//! 重试、放弃、重开和别处的改动都不会丢字、也不会多出记录。

use std::path::Path;

use serde_json::{json, Value};
use synap_engine::{open_session, with_engine, EngineLibrary, MainWatcher};
use synap_store::{export_blocks, WritingEdit};
use synap_surface::{ErrorCode, Library, LibraryError, VaultFacts, WritingCommand};

const RECORD: &str = "std/record@1";
const TEXT: &str = "std/HasText@1";

fn send(library: &EngineLibrary, command: Value) -> Result<Value, LibraryError> {
    library.writing(WritingCommand::parse(command)?)
}

fn put(library: &EngineLibrary, id: &str, expected: u64, body: &str) -> Result<u64, LibraryError> {
    send(
        library,
        json!({"op": "put", "owner": "local", "id": id, "expected": expected, "body": body,
               "target": {"place": "today"}}),
    )
    .map(|out| out["revision"].as_u64().unwrap())
}

fn publish(
    library: &EngineLibrary,
    id: &str,
    revision: u64,
    write: Value,
) -> Result<Value, LibraryError> {
    send(
        library,
        json!({"op": "publish", "owner": "local", "id": id, "revision": revision, "write": write}),
    )
}

fn create(body: &str, context: Option<&str>) -> Value {
    json!({"kind": "create", "schema": RECORD, "args": {"body": body}, "context": context})
}

fn edit(entity: &str, base: &Value) -> Value {
    json!({"kind": "edit", "entity": entity, "base": base})
}

fn open_ids(library: &EngineLibrary) -> Vec<(String, String)> {
    let out = send(library, json!({"op": "list", "owner": "local"})).unwrap();
    out["writings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["id"].as_str().unwrap().into(),
                w["body"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn body(library: &EngineLibrary, entity: &str) -> String {
    library.get_entity(entity).unwrap()["traits"][TEXT]["body"]
        .as_str()
        .unwrap()
        .into()
}

fn history(library: &EngineLibrary, entity: &str) -> Vec<Value> {
    library.get_entity(entity).unwrap()["history"]
        .as_array()
        .unwrap()
        .clone()
}

fn records(library: &EngineLibrary) -> usize {
    library
        .rows("synap.workspace/previews", None, 200)
        .unwrap()
        .iter()
        .filter(|row| row["schema"] == json!(RECORD))
        .count()
}

fn details(error: LibraryError) -> Value {
    assert_eq!(error.code, ErrorCode::WritingConflict, "{error:?}");
    assert_eq!(error.status, 409);
    error.details.unwrap()
}

fn reason(error: LibraryError) -> String {
    details(error)["reason"].as_str().unwrap().into()
}

fn stored_key(id: &str) -> Vec<u8> {
    [b"local".as_slice(), b"\0", id.as_bytes()].concat()
}

/// main 拥有的全部块的明文里有没有这段文字。这正是会被同步出去的那一批。
fn in_syncable_blocks(dir: &Path, needle: &str) -> bool {
    let out = tempfile::tempdir().unwrap();
    with_engine(dir, |engine| {
        export_blocks(engine.volume(), out.path()).map_err(|err| err.to_string())
    })
    .unwrap();
    let mut pending = vec![out.path().to_path_buf()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(path)
                    .unwrap()
                    .map(|item| item.unwrap().path()),
            );
        } else if contains(&std::fs::read(path).unwrap(), needle) {
            return true;
        }
    }
    false
}

fn contains(bytes: &[u8], needle: &str) -> bool {
    bytes
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
fn text_deleted_before_saving_never_reaches_main() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    let passing = "PASSING-THOUGHT-7f3a";
    let last = "FINAL-DIARY-91bc";
    let entity;
    {
        let library = open_session(&dir, "writing").unwrap().library;
        let context = library
            .create_entity("std/context@1", json!({"title": "日记"}))
            .unwrap();
        let before = library.root().unwrap();
        let watcher = library.subscribe_main();
        let mut revision = put(&library, "w1", 0, "今天").unwrap();
        for step in 0..20 {
            revision = put(&library, "w1", revision, &format!("今天 {passing} {step}")).unwrap();
        }
        assert_eq!(library.root().unwrap(), before, "自动保存不动 main");
        assert!(!watcher.has_changed().unwrap(), "自动保存不唤醒 main 订阅");
        assert!(library.search(passing, 10, None).unwrap().is_empty());
        assert_eq!(records(&library), 0);
        revision = put(&library, "w1", revision, last).unwrap();
        let receipt = publish(&library, "w1", revision, create(last, Some(&context))).unwrap();
        entity = receipt["entity"].as_str().unwrap().to_owned();

        let steps = history(&library, &entity);
        assert_eq!(steps.len(), 1, "一条记录只有创世块：{steps:?}");
        assert_eq!(steps[0]["block"], receipt["head"]);
        assert_eq!(body(&library, &entity), last);
        assert_eq!(
            library.get_entity(&context).unwrap()["traits"]["std/Context@1"]["members"],
            json!([{"$ref": entity}])
        );
        assert_eq!(history(&library, &context).len(), 2, "情景只多一次收录");
        assert!(library.search(passing, 10, None).unwrap().is_empty());
        assert_eq!(library.search(last, 10, None).unwrap().len(), 1);
        assert!(open_ids(&library).is_empty());
    }
    assert!(in_syncable_blocks(&dir, last), "对照：最终正文确实在块里");
    assert!(!in_syncable_blocks(&dir, passing));

    // 接着改这一条，同样只留下最后一版。
    {
        let library = open_session(&dir, "writing").unwrap().library;
        let base = history(&library, &entity)[0]["block"].clone();
        let mut revision = put(&library, "w2", 0, passing).unwrap();
        revision = put(&library, "w2", revision, "改完了").unwrap();
        publish(&library, "w2", revision, edit(&entity, &base)).unwrap();
        assert_eq!(history(&library, &entity).len(), 2);
        assert_eq!(body(&library, &entity), "改完了");
    }
    assert!(!in_syncable_blocks(&dir, passing));
}

#[test]
fn unsaved_text_is_encrypted_on_disk_and_survives_reopening() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    let secret = "NOT-SAVED-YET-55d0";
    {
        let library = open_session(&dir, "writing").unwrap().library;
        put(&library, "w1", 0, secret).unwrap();
        put(&library, "w2", 0, "另一篇").unwrap();
    }
    for file in std::fs::read_dir(&dir).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            assert!(
                !contains(&std::fs::read(&path).unwrap(), secret),
                "{path:?}"
            );
        }
    }
    let library = open_session(&dir, "writing").unwrap().library;
    let mut open = open_ids(&library);
    open.sort();
    assert_eq!(
        open,
        [("w1".into(), secret.into()), ("w2".into(), "另一篇".into())]
    );
    // 别的归属看不到它；另一个库里也没有。
    let other = send(&library, json!({"op": "list", "owner": "phone"})).unwrap();
    assert_eq!(other["writings"], json!([]));
    drop(library);
    let library = open_session(&temp.path().join("other"), "writing")
        .unwrap()
        .library;
    assert!(open_ids(&library).is_empty());
}

#[test]
fn repeating_a_save_returns_the_same_record() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    let first;
    {
        let library = open_session(&dir, "writing").unwrap().library;
        let revision = put(&library, "w1", 0, "一条").unwrap();
        first = publish(&library, "w1", revision, create("一条", None)).unwrap();
        assert_eq!(
            publish(&library, "w1", revision, create("一条", None)).unwrap(),
            first
        );
        // 存过之后接着打的字不能当成同一次保存，也不能悄悄没了。
        let error = put(&library, "w1", revision, "一条，还有").unwrap_err();
        assert_eq!(error.details.as_ref().unwrap()["receipt"], first);
        assert_eq!(reason(error), "settled");
        assert_eq!(records(&library), 1);
    }
    // 没收到回复、程序也退了：重开后重试仍是同一条，草稿列表里也没有它。
    let library = open_session(&dir, "writing").unwrap().library;
    assert!(open_ids(&library).is_empty());
    assert_eq!(
        publish(&library, "w1", 1, create("一条", None)).unwrap(),
        first
    );
    assert_eq!(records(&library), 1);
}

#[test]
fn settled_receipts_match_only_the_submitted_revision() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    let first_revision;
    let second_revision;
    let receipt;
    {
        let library = open_session(&dir, "writing").unwrap().library;
        first_revision = put(&library, "w1", 0, "一").unwrap();
        second_revision = put(&library, "w1", first_revision, "一二").unwrap();
        receipt = publish(&library, "w1", second_revision, create("一二", None)).unwrap();
        assert_eq!(
            publish(&library, "w1", second_revision, create("一二", None)).unwrap(),
            receipt,
            "同一版重试必须拿回同一份回执"
        );

        // 别的版本不能把这份回执当成自己的保存结果。
        let error = publish(&library, "w1", first_revision, create("一二", None)).unwrap_err();
        let conflict = details(error);
        assert_eq!(conflict["reason"], "settled");
        assert!(conflict["receipt"].is_null(), "{conflict}");

        let error = put(&library, "w1", first_revision, "另一个窗口").unwrap_err();
        let conflict = details(error);
        assert_eq!(conflict["reason"], "settled");
        assert!(conflict["receipt"].is_null(), "{conflict}");

        // 客户端只认自己提交过的那一版；这一版仍带回执，但不含正文。
        let error = put(&library, "w1", second_revision, "接着写").unwrap_err();
        let conflict = details(error);
        assert_eq!(conflict["reason"], "settled");
        assert_eq!(conflict["receipt"], receipt);
        let object = conflict["receipt"].as_object().unwrap();
        assert_eq!(object.len(), 2, "{conflict}");
        assert!(object.contains_key("entity") && object.contains_key("head"));
        assert!(!conflict.to_string().contains("一二"), "{conflict}");
        assert!(open_ids(&library).is_empty());
        assert_eq!(records(&library), 1);
    }
    // 落盘的收尾记录也不留正文或宿主目标。
    with_engine(&dir, |engine| {
        let raw = engine
            .volume()
            .writing(&stored_key("w1"))
            .map_err(|err| err.to_string())?
            .unwrap();
        let stored: Value = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
        assert_eq!(stored["body"], "");
        assert_eq!(stored["target"], Value::Null);
        assert_eq!(stored["settled"]["revision"], second_revision);
        assert_eq!(stored["settled"]["receipt"], receipt);
        assert!(!String::from_utf8(raw).unwrap().contains("一二"));
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_stale_discard_cannot_remove_newer_work() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    let discard = |id: &str, expected: u64| {
        send(
            &library,
            json!({"op": "discard", "owner": "local", "id": id, "expected": expected}),
        )
    };
    let first = put(&library, "w1", 0, "一").unwrap();
    let second = put(&library, "w1", first, "一二").unwrap();
    let error = discard("w1", first).unwrap_err();
    let conflict = details(error);
    assert_eq!(conflict["reason"], "moved");
    assert_eq!(conflict["revision"], second);
    assert_eq!(open_ids(&library), [("w1".into(), "一二".into())]);
    discard("w1", second).unwrap();
    assert!(open_ids(&library).is_empty());
}

#[test]
fn revision_overflow_is_a_conflict_not_a_panic() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    let revision = put(&library, "w1", 0, "一").unwrap();
    // 同样内容带着最大版本重发：旧检查里的 expected + 1 会溢出 panic。
    let error = put(&library, "w1", u64::MAX, "一").unwrap_err();
    let conflict = details(error);
    assert_eq!(conflict["reason"], "moved");
    assert_eq!(conflict["revision"], revision);

    let error = put(&library, "w1", u64::MAX, "另一").unwrap_err();
    assert_eq!(reason(error), "moved");
    let error = publish(&library, "w1", u64::MAX, create("一", None)).unwrap_err();
    assert_eq!(reason(error), "moved");
    let error = send(
        &library,
        json!({"op": "discard", "owner": "local", "id": "w1", "expected": u64::MAX}),
    )
    .unwrap_err();
    let conflict = details(error);
    assert_eq!(conflict["reason"], "moved");
    assert_eq!(conflict["revision"], revision);

    // 还没有记录时非零版本是 moved，不是新的一份。
    let error = send(
        &library,
        json!({"op": "discard", "owner": "local", "id": "w2", "expected": u64::MAX}),
    )
    .unwrap_err();
    let conflict = details(error);
    assert_eq!(conflict["reason"], "moved");
    assert_eq!(conflict["revision"], 0);
    assert_eq!(open_ids(&library), [("w1".into(), "一".into())]);
}

#[test]
fn discard_requires_an_expected_revision() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    let error = send(
        &library,
        json!({"op": "discard", "owner": "local", "id": "w1"}),
    )
    .unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(error.code, ErrorCode::InvalidQuery);
    assert!(error.message.contains("expected"), "{}", error.message);
}

#[test]
fn expired_receipts_are_cleaned_and_ids_can_be_reused() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    {
        let library = open_session(&dir, "writing").unwrap().library;
        let revision = put(&library, "w1", 0, "旧").unwrap();
        publish(&library, "w1", revision, create("旧", None)).unwrap();
        let revision = put(&library, "w2", 0, "另一份").unwrap();
        send(
            &library,
            json!({"op": "discard", "owner": "local", "id": "w2", "expected": revision}),
        )
        .unwrap();
    }
    // 把两份收尾记录的时间拨到 30 天前。
    with_engine(&dir, |engine| {
        for id in ["w1", "w2"] {
            let key = stored_key(id);
            let raw = engine
                .volume()
                .writing(&key)
                .map_err(|err| err.to_string())?
                .unwrap();
            let mut stored: Value = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
            stored["updated_ms"] = json!(0);
            let encoded = serde_json::to_vec(&stored).map_err(|err| err.to_string())?;
            engine
                .volume()
                .edit_writings(&[WritingEdit {
                    key,
                    value: Some(encoded),
                }])
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    })
    .unwrap();
    {
        let library = open_session(&dir, "writing").unwrap().library;
        assert!(open_ids(&library).is_empty());
    }
    with_engine(&dir, |engine| {
        assert!(engine
            .volume()
            .writing(&stored_key("w1"))
            .map_err(|err| err.to_string())?
            .is_none());
        assert!(engine
            .volume()
            .writing(&stored_key("w2"))
            .map_err(|err| err.to_string())?
            .is_none());
        Ok(())
    })
    .unwrap();
    let library = open_session(&dir, "writing").unwrap().library;
    assert_eq!(put(&library, "w1", 0, "新").unwrap(), 1);
    assert_eq!(put(&library, "w2", 0, "也新").unwrap(), 1);
}

#[test]
fn a_discarded_writing_stays_discarded() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    let discard = |id: &str, expected: u64| {
        send(
            &library,
            json!({"op": "discard", "owner": "local", "id": id, "expected": expected}),
        )
    };
    let revision = put(&library, "w1", 0, "不要了").unwrap();
    discard("w1", 0).unwrap_err();
    discard("w1", revision).unwrap();
    discard("w1", revision).unwrap();
    discard("w1", revision + 99).unwrap();
    let error = put(&library, "w1", revision, "晚到的").unwrap_err();
    let conflict = details(error);
    assert_eq!(conflict["reason"], "settled");
    assert!(conflict["receipt"].is_null());
    assert_eq!(
        reason(publish(&library, "w1", revision, create("不要了", None)).unwrap_err()),
        "settled"
    );
    // 第一次自动保存还没到，就先放弃了。
    discard("w2", 0).unwrap();
    assert_eq!(
        reason(put(&library, "w2", 0, "晚到的第一次").unwrap_err()),
        "settled"
    );
    // 没有记录的非零版本不是新的一份。
    let error = discard("w3", 1).unwrap_err();
    let conflict = details(error);
    assert_eq!(conflict["reason"], "moved");
    assert_eq!(conflict["revision"], 0);
    assert!(open_ids(&library).is_empty());
    assert_eq!(records(&library), 0);
}

#[test]
fn autosaves_keep_their_order() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    assert_eq!(put(&library, "w1", 0, "一").unwrap(), 1);
    assert_eq!(
        put(&library, "w1", 0, "一").unwrap(),
        1,
        "同样内容重发是同一次"
    );
    assert_eq!(put(&library, "w1", 1, "一二").unwrap(), 2);
    assert_eq!(
        reason(put(&library, "w1", 1, "另一个窗口").unwrap_err()),
        "moved"
    );
    assert_eq!(
        reason(publish(&library, "w1", 1, create("一", None)).unwrap_err()),
        "moved",
        "只能提交已经存好的那一版"
    );
    assert_eq!(open_ids(&library), [("w1".into(), "一二".into())]);
}

#[test]
fn an_edit_is_checked_against_the_body_it_began_from() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    let note = |title: &str| {
        library
            .create_entity(
                "synap.workspace/note@1",
                json!({"title": title, "text": "原文"}),
            )
            .unwrap()
    };
    let head = |entity: &str| history(&library, entity)[0]["block"].clone();

    // 别处改了标题，正文没动：照常保存，标题也留着。
    let entity = note("甲");
    let base = head(&entity);
    library
        .call_entity(&entity, "std/Titled@1", "set_title", json!({"title": "乙"}))
        .unwrap();
    let revision = put(&library, "w1", 0, "新正文").unwrap();
    publish(&library, "w1", revision, edit(&entity, &base)).unwrap();
    let saved = library.get_entity(&entity).unwrap();
    assert_eq!(saved["traits"]["std/Titled@1"]["title"], "乙");
    assert_eq!(saved["traits"][TEXT]["body"], "新正文");

    // 正文和现在的一样：收尾，但不产生新版本。
    let (base, versions) = (head(&entity), history(&library, &entity).len());
    let revision = put(&library, "w2", 0, "新正文").unwrap();
    let receipt = publish(&library, "w2", revision, edit(&entity, &base)).unwrap();
    assert_eq!(receipt["head"], base);
    assert_eq!(history(&library, &entity).len(), versions);
    assert!(open_ids(&library).is_empty());

    // 别处改了正文：不覆盖，我的文字还在；看过之后以那一版为起点就能保存。
    library
        .call_entity(&entity, TEXT, "set_body", json!({"body": "别处写的"}))
        .unwrap();
    let revision = put(&library, "w3", 0, "我写的").unwrap();
    let error = publish(&library, "w3", revision, edit(&entity, &base)).unwrap_err();
    let now = error.details.as_ref().unwrap()["head"].clone();
    assert_eq!(now, head(&entity));
    assert_eq!(reason(error), "changed");
    assert_eq!(body(&library, &entity), "别处写的");
    assert_eq!(open_ids(&library), [("w3".into(), "我写的".into())]);
    publish(&library, "w3", revision, edit(&entity, &now)).unwrap();
    assert_eq!(body(&library, &entity), "我写的");

    // 记录被删了：文字还在，可以改成新建一条。
    let base = head(&entity);
    library.delete_entity(&entity).unwrap();
    let revision = put(&library, "w4", 0, "还要留着").unwrap();
    assert_eq!(
        reason(publish(&library, "w4", revision, edit(&entity, &base)).unwrap_err()),
        "deleted"
    );
    let kept = publish(&library, "w4", revision, create("还要留着", None)).unwrap();
    assert_eq!(body(&library, kept["entity"].as_str().unwrap()), "还要留着");
}

#[test]
fn a_refused_save_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let library = open_session(temp.path().join("vault").as_path(), "writing")
        .unwrap()
        .library;
    // 情景已经不在：不能先建出一条没有归属的记录。
    let context = library
        .create_entity("std/context@1", json!({"title": "旧项目"}))
        .unwrap();
    library.delete_entity(&context).unwrap();
    // 没有正文能力的记录不因为有人写了字就变得可写。
    let check = library
        .create_entity("std/context@1", json!({"title": "来源"}))
        .unwrap();
    let mark = library
        .attach_in(&check, "std/Checkable@1", None, json!({}), None)
        .unwrap();
    let base = history(&library, &mark)[0]["block"].clone();
    let before = library.root().unwrap();
    let revision = put(&library, "w1", 0, "一段话").unwrap();
    for (write, why) in [
        (create("一段话", Some(&context)), "context"),
        (edit(&mark, &base), "refused"),
    ] {
        assert_eq!(
            reason(publish(&library, "w1", revision, write).unwrap_err()),
            why
        );
    }
    assert_eq!(library.root().unwrap(), before);
    assert_eq!(open_ids(&library), [("w1".into(), "一段话".into())]);
}
