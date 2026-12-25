//! 打开、读、写、草稿各建了多少个插件解释状态。
//!
//! 数的是次数，不是时间，所以每次跑都一样。这个文件只放一个测试：计数是进程级的，
//! 同进程的别的测试会混进来。每步的数字就是当前实现的代价，改动代价时要连同这里一起改。

use serde_json::json;
use synap_engine::{open_session, EngineLibrary};
use synap_runtime::measure::{lua_states, LuaStates};
use synap_surface::{DraftCommand, Library, DEFAULT_ROWS_LIMIT};

const NOTE: &str = "synap.workspace/note@1";
/// 每份库都自带的插件。一个插件一个解释状态。
const ALL: usize = 5;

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
fn every_step_has_a_known_interpreter_cost() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("vault");
    let mut steps = Steps(lua_states());

    let (session, created) = steps.after("建空库", || open_session(&dir, "work").unwrap());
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
    // 主线程和一个 worker 各留一套，写不写都一样。
    assert_eq!(created, (20 * ALL, 2 * ALL));
    assert_eq!(reopened, (4 * ALL, 2 * ALL));
    assert_eq!(read, (0, 2 * ALL));
    assert_eq!(first_write, (0, 2 * ALL));
    assert_eq!(next_write, (0, 2 * ALL));
    assert_eq!(opened, (0, 2 * ALL));
    assert_eq!(draft_write, (3 * ALL, 2 * ALL));
    assert_eq!(draft_again, (3 * ALL, 2 * ALL));
    assert_eq!(reviewed, (0, 2 * ALL));
    assert_eq!(applied, (3 * ALL, 2 * ALL));
    assert_eq!(after_apply, (0, 2 * ALL));
    assert_eq!(installed, (19, 2 * ALL));
    assert_eq!(trial_write, (18, 2 * ALL));
    assert_eq!(trial_again, (18, 2 * ALL));
    assert_eq!(trial_read, (36, 2 * ALL));
    assert_eq!(published, (18, 2 * ALL + 2));
    assert_eq!(after_publish, (0, 2 * ALL + 2));
}
