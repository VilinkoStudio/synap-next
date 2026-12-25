//! 打开、读、写、草稿各建了多少个插件解释状态。
//!
//! 数的是次数，不是时间，所以每次跑都一样。这个文件只放一个测试：计数是进程级的，
//! 同进程的别的测试会混进来。打印实际次数，只约束何时可以创建、复用、释放。

use serde_json::json;
use synap_engine::{open_session, EngineLibrary};
use synap_runtime::measure::{lua_states, LuaStates};
use synap_surface::{DraftCommand, Library, DEFAULT_ROWS_LIMIT};

const NOTE: &str = "synap.workspace/note@1";

const PLUGIN: &str = r#"
plugin "me.count" { api = 1 }
schema "me.count/item" {
  fields = { score = "i64" },
  args = { score = "i64" },
  construct = function(a) return { score = a.score } end,
  doc = "计数样本",
}
trait "me.count/Scored@1" { read = { score = "i64" }, doc = "有分数" }
impl "me.count/Scored@1" {
  schema = "me.count/item@1",
  extract = function(r) return { score = r.score } end,
}
projection "me.count/items" {
  from = "me.count/Scored@1",
  map = function(t) return { t.Scored.score }, { score = t.Scored.score } end,
  index = true,
}
"#;

struct Steps(LuaStates);

impl Steps {
    /// 跑完一步，返回 `(新建, 仍留着)`。
    fn after<T>(&mut self, name: &str, step: impl FnOnce() -> T) -> (T, (usize, usize)) {
        let value = step();
        let now = lua_states();
        let cost = (now.created - self.0.created, now.live);
        self.0 = now;
        eprintln!("{name}: 新建 {}，留着 {}", cost.0, cost.1);
        (value, cost)
    }
}

fn note(library: &EngineLibrary, title: &str, draft: Option<&str>) {
    library
        .create_in(NOTE, json!({ "title": title, "text": "正文" }), draft)
        .unwrap();
}

fn titles(library: &EngineLibrary) -> usize {
    library
        .rows("synap.workspace/previews", None, 200)
        .unwrap()
        .len()
}

#[test]
fn lazy_interpreters_follow_their_definitions_and_drop_with_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    let mut steps = Steps(lua_states());

    let (session, _) = steps.after("建空库", || open_session(&dir, "work").unwrap());
    let presets = titles(&session.library);
    note(&session.library, "旧", None);
    let ((), closed) = steps.after("写一条后关闭", || drop(session));
    assert_eq!(closed.1, 0, "关闭后不该留下解释状态");

    let (session, reopened) = steps.after("重开", || open_session(&dir, "work").unwrap());
    let library = &session.library;
    let (rows, read) = steps.after("读", || titles(library));
    assert_eq!(rows, presets + 1);
    let ((), first_write) = steps.after("第一次写", || note(library, "一", None));
    let ((), next_write) = steps.after("再写一次", || note(library, "二", None));

    let (draft, opened) = steps.after("开草稿", || {
        let draft = library.draft(DraftCommand::Open).unwrap();
        draft["id"].as_str().unwrap().to_owned()
    });
    let ((), draft_write) = steps.after("草稿里写", || note(library, "三", Some(&draft)));
    let ((), draft_again) = steps.after("草稿里再写", || note(library, "四", Some(&draft)));
    let (root, reviewed) = steps.after("看变更集", || {
        let review = library
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: DEFAULT_ROWS_LIMIT,
            })
            .unwrap();
        review["root"].as_str().unwrap().to_owned()
    });
    let (_, applied) = steps.after("应用", || {
        library
            .draft(DraftCommand::ApplyIfCurrent {
                id: draft,
                rebase: false,
                root,
            })
            .unwrap()
    });
    let ((), after_apply) = steps.after("应用后再写", || note(library, "五", None));
    assert_eq!(titles(library), presets + 6);

    let trial = steps
        .after("试装：开草稿", || {
            let draft = library.draft(DraftCommand::Open).unwrap();
            draft["id"].as_str().unwrap().to_owned()
        })
        .0;
    let item = |score: i64| {
        library
            .create_in("me.count/item@1", json!({ "score": score }), Some(&trial))
            .unwrap();
    };
    let scores = || {
        library
            .rows_in("me.count/items", None, 50, Some(&trial))
            .unwrap()
            .len()
    };
    let (_, installed) = steps.after("试装：装进草稿", || {
        library.plugin(PLUGIN, true, Some(&trial)).unwrap()
    });
    let ((), trial_write) = steps.after("试装：第一次写", || item(1));
    let ((), trial_again) = steps.after("试装：再写", || item(2));
    let (count, trial_read) = steps.after("试装：读", scores);
    assert_eq!(count, 2);
    assert!(library.rows("me.count/items", None, 50).is_err());
    let (_, published) = steps.after("试装：看变更集并应用", || {
        let review = library
            .draft(DraftCommand::Changeset {
                id: trial.clone(),
                limit: DEFAULT_ROWS_LIMIT,
            })
            .unwrap();
        library
            .draft(DraftCommand::ApplyIfCurrent {
                id: trial.clone(),
                rebase: false,
                root: review["root"].as_str().unwrap().to_owned(),
            })
            .unwrap()
    });
    let ((), after_publish) = steps.after("试装：应用后写 main", || {
        library
            .create_in("me.count/item@1", json!({ "score": 3 }), None)
            .unwrap();
    });
    assert_eq!(library.rows("me.count/items", None, 50).unwrap().len(), 3);
    let ((), released) = steps.after("关闭试装后的库", || drop(session));

    assert_eq!(reopened.1, 0, "读回定义不应常驻解释状态");
    assert_eq!(read, (0, 0));
    let warm = first_write.1;
    assert!(warm > 0, "第一次执行插件应建立解释状态");
    for cost in [
        next_write,
        opened,
        draft_write,
        draft_again,
        reviewed,
        applied,
        after_apply,
    ] {
        assert_eq!(cost, (0, warm), "相同定义的写入与快进必须复用");
    }
    assert_eq!(installed.1, warm, "解析候选定义不应留下临时状态");
    let combined = trial_write.1;
    assert!(combined > warm, "候选定义与 main 不能共用解释状态");
    assert_eq!(trial_again, (0, combined));
    assert_eq!(trial_read, (0, combined));
    let promoted = combined - warm;
    assert_eq!(published, (0, promoted), "应用只释放旧定义，不重建候选");
    assert_eq!(after_publish, (0, promoted));
    assert_eq!(released.1, 0, "关闭后也要释放转正的解释状态");
}
