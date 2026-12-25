//! 同一项实体操作从哪个入口进来，含义都一样。
//!
//! 只比较读得到的结果：字段、能力、关系、投影、父链、草稿日志和错误原文。
//! 不同运行的 UUID 与时钟不同，比较前换成占位；同一份草稿重放前后的 ID 必须不变。

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use synap_core::{Block, BlockHash, CanonicalValue, EntityId, KeyScalar, TraitId};
use synap_runtime::{
    from_json, parse_trait, BatchOp, DraftApply, Engine, EngineError, VersionedName,
    BATCH_OP_LIMIT, STDLIB,
};
use synap_store::{CommitBatch, DraftStep, MasterCustody, StoreError, Volume, MAIN_ROOT};

const STORY: &str = r#"
plugin "test.story" { api = 1 }
trait "test.story/Edited@1" {
  read = { edits = "i64", touched_ms = "i64" },
  write = { edit = { args = { title = "text" } } },
}
schema "test.story/source" {
  compose = { body = "std/Text@1" },
  fields = { touched_ms = "i64" },
  args = { text = "text" },
  construct = function(a, ctx) return { body = a.text, touched_ms = ctx.now.physical_ms } end,
}
schema "test.story/mark" {
  compose = { title = "std/Title@1", check = "std/Check@1", target = "std/Attachment@1" },
  fields = { edits = "i64", touched_ms = "i64" },
  args = { source = "ref", title = "text" },
  entry = { label = "Mark", subject = "source", requires = "std/HasText@1", provides = "std/Checkable@1" },
  construct = function(a, ctx)
    return { title = a.title, done = false, subject = a.source, edits = 0, touched_ms = ctx.now.physical_ms }
  end,
}
impl "test.story/Edited@1" {
  schema = "test.story/mark@1",
  extract = function(r) return { edits = r.edits, touched_ms = r.touched_ms } end,
  edit = function(r, a, ctx)
    r.title = a.title
    r.edits = r.edits + 1
    r.touched_ms = ctx.now.physical_ms
    return r
  end,
}
projection "test.story/titles" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { id = t.id, title = t.Titled.title } end,
  index = true,
}
"#;

const SOURCE: &str = "test.story/source@1";
const MARK: &str = "test.story/mark@1";
const EDITED: &str = "test.story/Edited@1";
const CHECKABLE: &str = "std/Checkable@1";

struct Vault(PathBuf);

impl Vault {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-writes-{}.redb", EntityId::new())))
    }

    fn create(&self, plugin: &str) -> Engine {
        let volume = Volume::create(&self.0, MasterCustody::Embedded)
            .expect("create volume")
            .volume;
        Self::open(volume, plugin)
    }

    fn reopen(&self, plugin: &str) -> Engine {
        Self::open(Volume::open(&self.0, None).expect("reopen volume"), plugin)
    }

    fn open(volume: Volume, plugin: &str) -> Engine {
        Engine::open_with_workers(volume, &[STDLIB.as_bytes(), plugin.as_bytes()], 7, 1)
            .expect("open engine")
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("redb.lock"));
    }
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}

fn trait_id(text: &str) -> TraitId {
    parse_trait(text).expect("trait id")
}

fn canon(value: Value) -> CanonicalValue {
    from_json(&value).expect("canonical value")
}

fn rid(id: EntityId) -> Value {
    json!({ "$ref": id.to_string() })
}

fn ops(value: Value) -> Vec<BatchOp> {
    serde_json::from_value(value).expect("batch ops")
}

fn result_id(report: &Value, index: usize) -> EntityId {
    report["results"][index]["entity"]
        .as_str()
        .expect("entity")
        .parse()
        .expect("entity id")
}

fn source(engine: &mut Engine, text: &str) -> EntityId {
    engine
        .create(&name(SOURCE), &canon(json!({ "text": text })))
        .expect("create source")
}

/// main 上一次与草稿无关的写入。隔几毫秒，重放取到的时间一定比草稿里的晚。
fn move_main(engine: &mut Engine) -> EntityId {
    std::thread::sleep(Duration::from_millis(3));
    source(engine, "无关")
}

/// 从头块沿父块走到创世块，新的在前。
fn chain(engine: &Engine, root: &str, entity: EntityId) -> Vec<Block> {
    let view = engine.volume().view(root).expect("view");
    let heads = view.heads(&entity).expect("heads");
    assert!(heads.len() <= 1, "{entity} forked: {heads:?}");
    let mut out: Vec<Block> = Vec::new();
    let mut next = heads.first().copied();
    while let Some(hash) = next {
        let block = view.block(&hash).expect("read").expect("present");
        assert!(block.header.parents.len() <= 1);
        next = block.header.parents.first().copied();
        out.push(block);
    }
    out
}

fn head_hash(engine: &Engine, root: &str, entity: EntityId) -> BlockHash {
    chain(engine, root, entity)[0].hash().expect("hash")
}

fn steps(engine: &Engine, draft: &str) -> Vec<DraftStep> {
    engine.volume().draft_steps(draft).expect("steps")
}

fn replay_root(engine: &Engine, draft: &str) -> Option<synap_store::RootHash> {
    let name = format!(
        "{}{}/{draft}",
        synap_store::REPLAY_ROOT_PREFIX,
        std::process::id()
    );
    engine.volume().root(&name).expect("replay root")
}

/// 重放失败或只是提醒：main 不动、草稿原样、临时根不留。
fn assert_not_published(engine: &Engine, draft: &str, main: BlockSnapshot) {
    assert_eq!(BlockSnapshot::of(engine, draft), main);
    assert_eq!(replay_root(engine, draft), None, "临时根必须回收");
}

#[derive(Debug, PartialEq)]
struct BlockSnapshot {
    main: Option<synap_store::RootHash>,
    draft: String,
    steps: usize,
}

impl BlockSnapshot {
    fn of(engine: &Engine, draft: &str) -> Self {
        Self {
            main: engine.volume().root(MAIN_ROOT).expect("main root"),
            draft: engine.volume().draft_root_hex(draft).expect("draft root"),
            steps: steps(engine, draft).len(),
        }
    }
}

// ---- 同一条用户操作链 -----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Entry {
    Direct,
    Steps,
    Batch,
}

/// 创建 A，挂 B，连续改 B。返回两个新实体。
fn tell(engine: &mut Engine, entry: Entry, draft: Option<&str>) -> (EntityId, EntityId) {
    let text = json!({ "text": "原文" });
    let title = json!({ "title": "初稿" });
    let calls = [
        (EDITED, "edit", json!({ "title": "二稿" })),
        (EDITED, "edit", json!({ "title": "三稿" })),
        (CHECKABLE, "set_done", json!({ "done": true })),
    ];
    if entry == Entry::Batch {
        let mut plan = vec![
            json!({ "op": "construct", "schema": SOURCE, "args": text, "bind": "a" }),
            json!({ "op": "attach", "entity": "a", "trait": CHECKABLE, "schema": MARK, "args": title, "bind": "b" }),
        ];
        for (trait_id, method, args) in calls {
            plan.push(
                json!({ "op": "call", "entity": "b", "trait": trait_id, "method": method, "args": args }),
            );
        }
        let report = engine
            .batch_in_draft(draft.expect("a batch needs a draft"), ops(json!(plan)))
            .expect("batch");
        return (result_id(&report, 0), result_id(&report, 1));
    }
    let schema = name(SOURCE);
    let a = match draft {
        Some(draft) => engine.create_in_draft(draft, &schema, &canon(text)),
        None => engine.create(&schema, &canon(text)),
    }
    .expect("construct");
    let b = engine
        .attach_in(
            a,
            &trait_id(CHECKABLE),
            Some(&name(MARK)),
            canon(title),
            draft,
        )
        .expect("attach");
    for (trait_name, method, args) in calls {
        let (trait_name, args) = (trait_id(trait_name), canon(args));
        match draft {
            Some(draft) => engine.write_in_draft(draft, b, &trait_name, method, &args),
            None => engine.write(b, &trait_name, method, &args),
        }
        .expect("call");
    }
    (a, b)
}

fn erase(engine: &mut Engine, entry: Entry, draft: Option<&str>, entity: EntityId) {
    match (entry, draft) {
        (Entry::Batch, Some(draft)) => engine
            .batch_in_draft(
                draft,
                ops(json!([{ "op": "delete", "entity": entity.to_string() }])),
            )
            .map(|_| ()),
        (_, Some(draft)) => engine.delete_in_draft(draft, entity),
        (_, None) => engine.delete(entity),
    }
    .expect("delete");
}

/// 一个根上能看到的 A、B：实体、投影行和父链的形状。
fn observe(engine: &Engine, root: &str, a: EntityId, b: EntityId) -> Value {
    fn scrub(value: Value, a: &str, b: &str) -> Value {
        match value {
            Value::String(text) if text == a => json!("A"),
            Value::String(text) if text == b => json!("B"),
            Value::Array(items) => items.into_iter().map(|item| scrub(item, a, b)).collect(),
            Value::Object(map) => map
                .into_iter()
                .filter(|(key, _)| key != "block")
                .map(|(key, value)| match key.as_str() {
                    "at_ms" | "touched_ms" | "done_at" => (key, json!("<time>")),
                    _ => (key, scrub(value, a, b)),
                })
                .collect(),
            other => other,
        }
    }
    let (a_text, b_text) = (a.to_string(), b.to_string());
    let rows = |projection: &str, key: Option<&[KeyScalar]>| -> Vec<Value> {
        engine
            .rows_at(root, projection, key, 100)
            .expect("rows")
            .into_iter()
            .filter(|row| {
                let text = row.to_string();
                text.contains(&a_text) || text.contains(&b_text)
            })
            .collect()
    };
    let lineage = |entity: EntityId| -> Vec<Value> {
        let blocks = chain(engine, root, entity);
        for pair in blocks.windows(2) {
            assert!(
                pair[0].header.hlc > pair[1].header.hlc,
                "后继块必须比父块新"
            );
        }
        blocks
            .iter()
            .map(|block| {
                json!({
                    "schema": block.header.schema_id.to_string(),
                    "tombstone": block.header.is_tombstone,
                    "authored": block.header.author.is_some(),
                    "payload": !block.payload.is_empty(),
                })
            })
            .collect()
    };
    let seen = json!({
        "a": engine.get_entity_at(root, a).expect("a"),
        "b": engine.get_entity_at(root, b).expect("b"),
        "attachments": rows("std/attachments", Some(&[KeyScalar::Ref(a)])),
        "backlinks": rows("sys/backlinks", Some(&[KeyScalar::Ref(a)])),
        "titles": rows("test.story/titles", None),
        "timeline": rows("sys/timeline", None),
        "a_chain": lineage(a),
        "b_chain": lineage(b),
    });
    scrub(seen, &a_text, &b_text)
}

fn touched_ms(engine: &Engine, root: &str, entity: EntityId) -> i64 {
    engine.get_entity_at(root, entity).expect("entity")["fields"]["touched_ms"]
        .as_i64()
        .expect("touched_ms")
}

/// 走完整条链，返回写完和删掉之后各看到什么。`replay` 时先关库重开，再让 main 动一次。
fn live(entry: Entry, replay: bool) -> Value {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    if entry == Entry::Direct {
        let (a, b) = tell(&mut engine, entry, None);
        let written = observe(&engine, MAIN_ROOT, a, b);
        erase(&mut engine, entry, None, b);
        return json!({ "written": written, "deleted": observe(&engine, MAIN_ROOT, a, b) });
    }
    let publish = |mut engine: Engine, draft: &str, ids: [EntityId; 2]| -> Engine {
        let root = Volume::draft_root_name(draft);
        let before = ids.map(|id| head_hash(&engine, &root, id));
        let review = observe(&engine, &root, ids[0], ids[1]);
        let written_at = touched_ms(&engine, &root, ids[0]);
        if replay {
            drop(engine);
            engine = vault.reopen(STORY);
            move_main(&mut engine);
        }
        assert_eq!(
            engine.apply_draft(draft, replay).expect("apply"),
            DraftApply::Applied
        );
        assert_eq!(
            observe(&engine, MAIN_ROOT, ids[0], ids[1]),
            review,
            "审阅的样子就是应用后的样子"
        );
        assert_eq!(replay_root(&engine, draft), None);
        let after = ids.map(|id| head_hash(&engine, MAIN_ROOT, id));
        if replay {
            assert_ne!(after[1], before[1], "重放重新取时间，不复制草稿里的业务块");
        } else {
            assert_eq!(after, before, "快进直接沿用草稿的块");
        }
        assert!(touched_ms(&engine, MAIN_ROOT, ids[0]) >= written_at);
        engine
    };
    let draft = engine.open_draft().expect("draft");
    let (a, b) = tell(&mut engine, entry, Some(&draft));
    assert!(engine.get_entity(a).is_err(), "草稿不进 main");
    let drafted_at = touched_ms(&engine, &Volume::draft_root_name(&draft), a);
    let mut engine = publish(engine, &draft, [a, b]);
    if replay {
        assert!(
            touched_ms(&engine, MAIN_ROOT, a) > drafted_at,
            "构造函数在重放时看到新的时间"
        );
    }
    let written = observe(&engine, MAIN_ROOT, a, b);

    let draft = engine.open_draft().expect("draft");
    let root = Volume::draft_root_name(&draft);
    erase(&mut engine, entry, Some(&draft), b);
    engine.undo_draft(&draft, 1).expect("undo");
    assert_eq!(observe(&engine, &root, a, b), written, "撤销回到删除之前");
    erase(&mut engine, entry, Some(&draft), b);
    assert_eq!(
        engine.changeset(&draft, 1).expect("changeset")["entities"]["deleted"],
        1
    );
    let engine = publish(engine, &draft, [a, b]);
    json!({ "written": written, "deleted": observe(&engine, MAIN_ROOT, a, b) })
}

#[test]
fn one_story_reads_the_same_through_every_entry() {
    let direct = live(Entry::Direct, false);
    // 先确认基准本身看到了东西，再拿它去比别的入口。
    assert_eq!(direct["written"]["b"]["fields"]["title"], "三稿");
    assert_eq!(direct["written"]["b"]["fields"]["edits"], 2);
    assert_eq!(direct["written"]["b"]["traits"][CHECKABLE]["done"], true);
    assert_eq!(direct["written"]["attachments"][0]["subject"]["$ref"], "A");
    assert_eq!(direct["written"]["b_chain"].as_array().unwrap().len(), 4);
    assert_eq!(direct["written"]["a_chain"].as_array().unwrap().len(), 1);
    assert_eq!(direct["deleted"]["b_chain"].as_array().unwrap().len(), 5);
    assert_eq!(direct["deleted"]["b"]["deleted"], true);
    assert_eq!(direct["deleted"]["attachments"], json!([]));
    assert_eq!(direct["deleted"]["a"], direct["written"]["a"]);
    for entry in [Entry::Steps, Entry::Batch] {
        for replay in [false, true] {
            assert_eq!(live(entry, replay), direct, "{entry:?}, replay = {replay}");
        }
    }
}

// ---- 草稿日志 ------------------------------------------------------------

// 规范参数的十六进制，取自重构前的二进制，不由测试现算。
const TEXT_HEX: &str = "01080104746578740506e58e9fe69687";
const TITLE_HEX: &str = "010801057469746c650506e5889de7a8bf";
const EDIT_HEX: &str = "010801057469746c650506e4ba8ce7a8bf";

fn logged(step: &DraftStep) -> Value {
    json!({
        "tool": step.tool, "args": step.args, "ok": step.ok, "error": step.error,
        "created": step.created, "reads": step.reads, "writes": step.writes,
        "queries": step.queries, "deps": step.deps.len(),
    })
}

#[test]
fn successful_steps_log_what_ran_in_the_established_format() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let old = source(&mut engine, "旧的");
    let draft = engine.open_draft().unwrap();
    let a = engine
        .create_in_draft(&draft, &name(SOURCE), &canon(json!({ "text": "原文" })))
        .unwrap();
    let mark = engine
        .attach_in(
            a,
            &trait_id(CHECKABLE),
            Some(&name(MARK)),
            canon(json!({ "title": "初稿" })),
            Some(&draft),
        )
        .unwrap();
    // 不指定提供者：`requires` 只留下 std/check 时由运行时选，日志记下选中的那个。
    let auto = engine
        .attach_in(
            mark,
            &trait_id(CHECKABLE),
            None,
            CanonicalValue::Null,
            Some(&draft),
        )
        .unwrap();
    engine
        .write_in_draft(
            &draft,
            mark,
            &trait_id(EDITED),
            "edit",
            &canon(json!({ "title": "二稿" })),
        )
        .unwrap();
    engine.delete_in_draft(&draft, old).unwrap();
    let report = engine
        .batch_in_draft(
            &draft,
            ops(json!([
                { "op": "construct", "schema": SOURCE, "args": { "text": "原文" }, "bind": "s" },
                { "op": "attach", "entity": "s", "trait": CHECKABLE, "schema": MARK, "args": { "title": "初稿" }, "bind": "m" },
                { "op": "call", "entity": "m", "trait": EDITED, "method": "edit", "args": { "title": "二稿" } },
                { "op": "delete", "entity": "m" },
            ])),
        )
        .unwrap();
    let (s, m) = (result_id(&report, 0), result_id(&report, 1));
    assert_eq!(
        report,
        json!({ "results": [
            { "index": 0, "entity": s.to_string() }, { "index": 1, "entity": m.to_string() },
            { "index": 2, "entity": m.to_string() }, { "index": 3, "entity": m.to_string() },
        ] })
    );
    let log: Vec<Value> = steps(&engine, &draft).iter().map(logged).collect();
    let empty_hex = log[2]["args"]["args_hex"].clone();
    let (a, mark, auto, old, s, m) = (
        a.to_string(),
        mark.to_string(),
        auto.to_string(),
        old.to_string(),
        s.to_string(),
        m.to_string(),
    );
    assert_eq!(
        json!(log),
        json!([
            {
                "tool": "construct", "ok": true, "error": null,
                "args": { "schema": SOURCE, "args": TEXT_HEX, "entity": a },
                "created": [a], "reads": [], "writes": [a], "queries": [], "deps": 1,
            },
            {
                "tool": "attach", "ok": true, "error": null,
                "args": { "subject": a, "entity": mark, "trait_id": CHECKABLE, "schema": MARK, "args_hex": TITLE_HEX },
                "created": [mark], "reads": [a], "writes": [mark], "queries": [], "deps": 1,
            },
            {
                "tool": "attach", "ok": true, "error": null,
                "args": { "subject": mark, "entity": auto, "trait_id": CHECKABLE, "schema": "std/check@1", "args_hex": empty_hex },
                "created": [auto], "reads": [mark], "writes": [auto], "queries": [], "deps": 1,
            },
            {
                "tool": "call", "ok": true, "error": null,
                "args": { "entity": mark, "trait": EDITED, "method": "edit", "args": EDIT_HEX },
                "created": [], "reads": [mark], "writes": [mark], "queries": [], "deps": 1,
            },
            {
                "tool": "delete", "ok": true, "error": null, "args": { "entity": old },
                "created": [], "reads": [old], "writes": [old], "queries": [], "deps": 1,
            },
            {
                "tool": "batch", "ok": true, "error": null,
                "args": { "ops": [
                    { "tool": "construct", "schema": SOURCE, "entity": s, "args_hex": TEXT_HEX },
                    { "tool": "attach", "subject": s, "entity": m, "trait_id": CHECKABLE, "schema": MARK, "args_hex": TITLE_HEX },
                    { "tool": "call", "entity": m, "trait_id": EDITED, "method": "edit", "args_hex": EDIT_HEX },
                    { "tool": "delete", "entity": m },
                ] },
                "created": [s, m], "reads": [s, m, m], "writes": [s, m, m, m], "queries": [], "deps": 1,
            },
        ])
    );
    // 先建后删净变化为零，审阅时仍要看得到这次删除。
    let changes = engine.changeset(&draft, 10).unwrap();
    assert_eq!(changes["steps"][5]["contains_delete"], true);
}

fn old_step(
    tool: &str,
    args: Value,
    created: &[&str],
    reads: &[&str],
    writes: &[&str],
) -> DraftStep {
    let own = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    DraftStep {
        tool: tool.to_owned(),
        args,
        ok: true,
        error: None,
        created: own(created),
        reads: own(reads),
        writes: own(writes),
        queries: Vec::new(),
        root_after: None,
        deps: Vec::new(),
    }
}

fn push(engine: &Engine, draft: &str, step: DraftStep) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    engine.volume().push_draft_step(draft, step, now).unwrap();
}

#[test]
fn logs_written_by_an_earlier_build_still_replay() {
    const A: &str = "01900000-0000-7000-8000-00000000000a";
    const B: &str = "01900000-0000-7000-8000-00000000000b";
    const C: &str = "01900000-0000-7000-8000-00000000000c";
    const D: &str = "01900000-0000-7000-8000-00000000000d";
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let old = source(&mut engine, "旧的").to_string();
    let draft = engine.open_draft().unwrap();
    for step in [
        old_step(
            "construct",
            json!({ "schema": SOURCE, "args": TEXT_HEX, "entity": A }),
            &[A],
            &[],
            &[A],
        ),
        old_step(
            "attach",
            json!({ "subject": A, "entity": B, "trait_id": CHECKABLE, "schema": MARK, "args_hex": TITLE_HEX }),
            &[B],
            &[A],
            &[B],
        ),
        old_step(
            "call",
            json!({ "entity": B, "trait": EDITED, "method": "edit", "args": EDIT_HEX }),
            &[],
            &[B],
            &[B],
        ),
        // 失败的一步只是记录，重放跳过它，不看参数。
        DraftStep {
            ok: false,
            error: Some("entity does not exist".into()),
            ..old_step(
                "attach",
                json!({ "subject": A, "trait_id": CHECKABLE }),
                &[],
                &[],
                &[],
            )
        },
        old_step("delete", json!({ "entity": old }), &[], &[&old], &[&old]),
        old_step(
            "batch",
            json!({ "ops": [
                { "tool": "construct", "schema": SOURCE, "entity": C, "args_hex": TEXT_HEX },
                { "tool": "attach", "subject": C, "entity": D, "trait_id": CHECKABLE, "schema": MARK, "args_hex": TITLE_HEX },
                { "tool": "call", "entity": D, "trait_id": EDITED, "method": "edit", "args_hex": EDIT_HEX },
                { "tool": "delete", "entity": C },
            ] }),
            &[C, D],
            &[C, D, C],
            &[C, D, D, C],
        ),
    ] {
        push(&engine, &draft, step);
    }
    drop(engine);
    let mut engine = vault.reopen(STORY);
    move_main(&mut engine);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    let get = |id: &str| engine.get_entity(id.parse().unwrap()).unwrap();
    assert_eq!(get(A)["fields"]["body"], "原文");
    assert_eq!(get(&old)["deleted"], true);
    assert_eq!(get(C)["deleted"], true);
    for (mark, subject) in [(B, A), (D, C)] {
        assert_eq!(get(mark)["schema"], MARK);
        assert_eq!(get(mark)["fields"]["title"], "二稿");
        assert_eq!(get(mark)["fields"]["edits"], 1);
        assert_eq!(get(mark)["fields"]["subject"]["$ref"], subject);
    }
}

#[test]
fn a_failed_step_logs_what_was_known_and_leaves_the_draft_usable() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let a = source(&mut engine, "原文");
    let draft = engine.open_draft().unwrap();
    engine
        .create_in_draft(&draft, &name(SOURCE), &canon(json!({ "text": "先前的" })))
        .unwrap();
    let root = engine.volume().draft_root_hex(&draft).unwrap();
    let missing = EntityId::new();
    let check = trait_id(CHECKABLE);

    let error = engine
        .create_in_draft(&draft, &name(SOURCE), &canon(json!({ "nope": 1 })))
        .unwrap_err();
    let step = steps(&engine, &draft).pop().unwrap();
    let id = step.created[0].clone();
    assert_eq!(
        logged(&step),
        json!({
            "tool": "construct", "ok": false, "error": error.to_string(),
            "args": { "schema": SOURCE, "args": step.args["args"], "entity": id },
            "created": [id], "reads": [], "writes": [id], "queries": [], "deps": 0,
        })
    );

    // 来源、提供者、参数各错一次：都只记来源和能力。
    for (subject, schema, args, want) in [
        (missing, None, json!({}), "does not exist"),
        (a, None, json!({}), "multiple attachment providers"),
        (
            a,
            Some(name(SOURCE)),
            json!({}),
            "no eligible attachment provider",
        ),
        (
            a,
            Some(name(MARK)),
            json!({ "title": "x", "source": rid(a) }),
            "omit it from args",
        ),
        (
            a,
            Some(name(MARK)),
            json!([1]),
            "attach args must be an object",
        ),
        (a, Some(name(MARK)), json!({}), "title"),
    ] {
        let error = engine
            .attach_in(subject, &check, schema.as_ref(), canon(args), Some(&draft))
            .unwrap_err()
            .to_string();
        assert!(error.contains(want), "want `{want}`, got `{error}`");
        assert_eq!(
            logged(&steps(&engine, &draft).pop().unwrap()),
            json!({
                "tool": "attach", "ok": false, "error": error,
                "args": { "subject": subject.to_string(), "trait_id": CHECKABLE },
                "created": [], "reads": [], "writes": [], "queries": [], "deps": 0,
            })
        );
    }

    let error = engine
        .write_in_draft(
            &draft,
            missing,
            &check,
            "set_done",
            &canon(json!({ "done": true })),
        )
        .unwrap_err();
    assert!(matches!(error, EngineError::EntityNotFound(id) if id == missing));
    let step = steps(&engine, &draft).pop().unwrap();
    let id = missing.to_string();
    assert_eq!(
        logged(&step),
        json!({
            "tool": "call", "ok": false, "error": error.to_string(),
            "args": { "entity": id, "trait": CHECKABLE, "method": "set_done", "args": step.args["args"] },
            "created": [], "reads": [id], "writes": [id], "queries": [], "deps": 0,
        })
    );

    let error = engine.delete_in_draft(&draft, missing).unwrap_err();
    assert!(matches!(error, EngineError::EntityNotFound(id) if id == missing));
    assert_eq!(
        logged(&steps(&engine, &draft).pop().unwrap()),
        json!({
            "tool": "delete", "ok": false, "error": error.to_string(), "args": { "entity": id },
            "created": [], "reads": [id], "writes": [id], "queries": [], "deps": 1,
        })
    );

    assert_eq!(engine.volume().draft_root_hex(&draft).unwrap(), root);
    let b = engine
        .attach_in(
            a,
            &check,
            Some(&name(MARK)),
            canon(json!({ "title": "好的" })),
            Some(&draft),
        )
        .unwrap();
    move_main(&mut engine);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    assert_eq!(engine.get_entity(b).unwrap()["fields"]["title"], "好的");
}

// ---- 批内边界 ------------------------------------------------------------

#[test]
fn batch_size_limits_are_checked_before_anything_is_recorded() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let draft = engine.open_draft().unwrap();
    let construct = |n: usize| -> Vec<BatchOp> {
        ops((0..n)
            .map(|i| json!({ "op": "construct", "schema": SOURCE, "args": { "text": i.to_string() } }))
            .collect())
    };
    let report = engine.batch_in_draft(&draft, construct(1)).unwrap();
    let kept = result_id(&report, 0);
    let root = Volume::draft_root_name(&draft);
    let before = BlockSnapshot::of(&engine, &draft);
    assert_eq!(before.steps, 1);
    for (count, want) in [
        (0, "draft: batch needs at least one op"),
        (BATCH_OP_LIMIT + 1, "draft: batch has 257 ops, limit is 256"),
    ] {
        let error = engine.batch_in_draft(&draft, construct(count)).unwrap_err();
        assert_eq!(error.to_string(), want);
        assert_eq!(
            BlockSnapshot::of(&engine, &draft),
            before,
            "预检拒绝不进日志"
        );
    }
    // 整批都写同一个实体，每一步都读到上一步。
    let mut plan = vec![
        json!({ "op": "attach", "entity": kept.to_string(), "trait": CHECKABLE, "schema": MARK, "args": { "title": "0" }, "bind": "m" }),
    ];
    for i in 1..BATCH_OP_LIMIT {
        plan.push(json!({ "op": "call", "entity": "m", "trait": EDITED, "method": "edit", "args": { "title": i.to_string() } }));
    }
    let report = engine.batch_in_draft(&draft, ops(json!(plan))).unwrap();
    let mark = result_id(&report, 0);
    assert_eq!(report["results"].as_array().unwrap().len(), BATCH_OP_LIMIT);
    assert_eq!(steps(&engine, &draft).len(), 2);
    move_main(&mut engine);
    let drafted = engine.get_entity_at(&root, mark).unwrap();
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    for doc in [drafted, engine.get_entity(mark).unwrap()] {
        assert_eq!(doc["fields"]["edits"], 255);
        assert_eq!(doc["fields"]["title"], "255");
    }
    assert_eq!(chain(&engine, MAIN_ROOT, mark).len(), BATCH_OP_LIMIT);
}

#[test]
fn a_failing_op_is_named_and_nothing_of_its_batch_is_visible() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let on_main = source(&mut engine, "main 上的");
    let draft = engine.open_draft().unwrap();
    let report = engine
        .batch_in_draft(
            &draft,
            ops(json!([{ "op": "construct", "schema": SOURCE, "args": { "text": "先前的" }, "bind": "earlier" }])),
        )
        .unwrap();
    let kept = result_id(&report, 0);
    let main_id = on_main.to_string();
    let good =
        json!({ "op": "construct", "schema": SOURCE, "args": { "text": "半批" }, "bind": "n" });
    let edit = |entity: &str| json!({ "op": "call", "entity": entity, "trait": EDITED, "method": "edit", "args": { "title": "x" } });
    let missing = "01900000-0000-7000-8000-0000000000ff";
    let cases: Vec<(Value, String)> = vec![
        (good.clone(), "draft: duplicate bind name `n`".into()),
        (
            json!({ "op": "construct", "schema": SOURCE, "args": { "text": "x" }, "bind": "" }),
            "draft: empty bind name".into(),
        ),
        (
            edit("later"),
            "draft: `later` is neither a bound name nor an entity id".into(),
        ),
        // 名字只在本批有效。
        (
            edit("earlier"),
            "draft: `earlier` is neither a bound name nor an entity id".into(),
        ),
        (
            json!({ "op": "delete", "entity": "later" }),
            "draft: `later` is neither a bound name nor an entity id".into(),
        ),
        (
            json!({ "op": "construct", "schema": SOURCE, "args": { "text": { "$batch": "later" } } }),
            "draft: unknown batch name `later`".into(),
        ),
        (edit(missing), format!("entity `{missing}` does not exist")),
        // attach 先看来源，再解释能力和提供者；call 先解释能力，再看目标。
        (
            json!({ "op": "attach", "entity": missing, "trait": "bad", "schema": "bad" }),
            format!("entity `{missing}` does not exist"),
        ),
        (
            json!({ "op": "attach", "entity": "n", "trait": "bad", "schema": "bad" }),
            format!("draft: {}", parse_trait("bad").unwrap_err()),
        ),
        (
            json!({ "op": "attach", "entity": "n", "trait": CHECKABLE, "schema": "bad@x" }),
            format!("draft: {}", VersionedName::parse("bad@x").unwrap_err()),
        ),
        (
            json!({ "op": "call", "entity": missing, "trait": "bad", "method": "edit" }),
            format!("plugin: {}", parse_trait("bad").unwrap_err()),
        ),
        (
            json!({ "op": "construct", "schema": "bad@x" }),
            format!("draft: {}", VersionedName::parse("bad@x").unwrap_err()),
        ),
        (
            json!({ "op": "delete", "entity": "n", "bind": "z" }),
            "draft: only construct and attach can bind a name".into(),
        ),
    ];
    for (bad, want) in cases {
        let before = BlockSnapshot::of(&engine, &draft);
        let plan = json!([
            good,
            { "op": "delete", "entity": main_id },
            bad,
            { "op": "construct", "schema": "never/reached@1" },
        ]);
        let error = engine.batch_in_draft(&draft, ops(plan)).unwrap_err();
        assert_eq!(error.to_string(), format!("draft: batch op 2: {want}"));
        let after = BlockSnapshot::of(&engine, &draft);
        assert_eq!((&after.main, &after.draft), (&before.main, &before.draft));
        assert_eq!(after.steps, before.steps + 1, "失败的一批记一步");
        assert_eq!(
            logged(&steps(&engine, &draft).pop().unwrap()),
            json!({
                "tool": "batch", "ok": false, "error": error.to_string(),
                "args": { "ops": 4, "failed_op": 2 },
                "created": [], "reads": [], "writes": [], "queries": [], "deps": 0,
            })
        );
    }
    let root = Volume::draft_root_name(&draft);
    assert_eq!(
        engine.get_entity_at(&root, on_main).unwrap()["deleted"],
        false
    );
    assert_eq!(
        engine.get_entity_at(&root, kept).unwrap()["fields"]["body"],
        "先前的"
    );
    // 接着写一批有效的，重放也不受前面那些失败影响。
    let report = engine
        .batch_in_draft(&draft, ops(json!([{ "op": "delete", "entity": main_id }])))
        .unwrap();
    assert_eq!(result_id(&report, 0), on_main);
    move_main(&mut engine);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    assert_eq!(engine.get_entity(on_main).unwrap()["deleted"], true);
    assert_eq!(engine.get_entity(kept).unwrap()["fields"]["body"], "先前的");
}

#[test]
fn only_an_exact_batch_tag_is_replaced_inside_arguments() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let on_main = source(&mut engine, "main 上的");
    let draft = engine.open_draft().unwrap();
    let report = engine
        .batch_in_draft(
            &draft,
            ops(json!([
                { "op": "construct", "schema": SOURCE, "args": { "text": "a" }, "bind": "a" },
                { "op": "construct", "schema": "std/record@1", "args": { "attributes": {
                    "id": { "$batch": "a" },
                    "nested": [{ "deep": { "$batch": "a" } }],
                    "ref": rid(on_main),
                    "two_keys": { "$batch": "a", "note": 1 },
                    "not_a_name": { "$batch": 5 },
                    "text": "$batch",
                } } },
            ])),
        )
        .unwrap();
    let a = result_id(&report, 0).to_string();
    let record = result_id(&report, 1);
    let want = json!({
        "id": a,
        "nested": [{ "deep": a }],
        "ref": rid(on_main),
        "two_keys": { "$batch": "a", "note": 1 },
        "not_a_name": { "$batch": 5 },
        "text": "$batch",
    });
    let root = Volume::draft_root_name(&draft);
    assert_eq!(
        engine.get_entity_at(&root, record).unwrap()["fields"]["attributes"],
        want
    );
    move_main(&mut engine);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    assert_eq!(
        engine.get_entity(record).unwrap()["fields"]["attributes"],
        want
    );
}

// ---- 迁移 ----------------------------------------------------------------

const LEGACY_V1: &str = r#"
plugin "test.legacy" { api = 1 }
trait "test.legacy/Mark@1" {
  read = { note = "text" },
  write = { set_note = { args = { note = "text" } } },
}
schema "test.legacy/note" {
  fields = { note = "text" },
  args = { note = "text" },
  construct = function(args) return { note = args.note } end,
}
impl "test.legacy/Mark@1" {
  schema = "test.legacy/note@1",
  extract = function(r) return { note = r.note } end,
  set_note = function(r, a) r.note = a.note; return r end,
}
"#;

const LEGACY_V2: &str = r#"
plugin "test.legacy" { api = 1 }
trait "test.legacy/Mark@1" {
  read = { note = "text" },
  write = { set_note = { args = { note = "text" } } },
}
schema "test.legacy/note@2" {
  fields = { note = "text", extra = "text?" },
  args = { note = "text" },
  construct = function(args) return { note = args.note } end,
  upgrade = function(r)
    if r.note == "skip" then return nil end
    return { note = r.note, extra = "upgraded from " .. r.note }
  end,
}
impl "test.legacy/Mark@1" {
  schema = "test.legacy/note@2",
  extract = function(r) return { note = r.note } end,
  set_note = function(r, a) r.note = a.note; return r end,
}
"#;

const LEGACY_MARK: &str = "test.legacy/Mark@1";

fn legacy_head(note: &str) -> Block {
    let vault = Vault::new();
    let mut v1 = vault.create(LEGACY_V1);
    let id = v1
        .create(&name("test.legacy/note@1"), &canon(json!({ "note": note })))
        .unwrap();
    chain(&v1, MAIN_ROOT, id).remove(0)
}

/// 只装了 v2 的库，main 上直接放进一个 v1 头块。
fn vault_with_stale_head(vault: &Vault, head: &Block) -> Engine {
    let engine = vault.create(LEGACY_V2);
    engine
        .volume()
        .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![head.clone()]))
        .unwrap();
    engine
}

#[test]
fn a_stale_head_is_migrated_once_by_the_same_block_from_every_entry() {
    let stale = legacy_head("keep");
    let id = stale.header.entity_id;
    let set = |note: &str| canon(json!({ "note": note }));
    let mark = trait_id(LEGACY_MARK);
    let mut migrations = Vec::new();
    for (entry, replay) in [
        (Entry::Direct, false),
        (Entry::Steps, false),
        (Entry::Steps, true),
        (Entry::Batch, false),
        (Entry::Batch, true),
    ] {
        let vault = Vault::new();
        let mut engine = vault_with_stale_head(&vault, &stale);
        let attached = if entry == Entry::Direct {
            engine.write(id, &mark, "set_note", &set("one")).unwrap();
            let b = engine
                .attach_in(id, &trait_id(CHECKABLE), None, CanonicalValue::Null, None)
                .unwrap();
            engine.write(id, &mark, "set_note", &set("two")).unwrap();
            engine.delete(id).unwrap();
            b
        } else {
            let draft = engine.open_draft().unwrap();
            let b = if entry == Entry::Steps {
                engine
                    .write_in_draft(&draft, id, &mark, "set_note", &set("one"))
                    .unwrap();
                let b = engine
                    .attach_in(
                        id,
                        &trait_id(CHECKABLE),
                        None,
                        CanonicalValue::Null,
                        Some(&draft),
                    )
                    .unwrap();
                engine
                    .write_in_draft(&draft, id, &mark, "set_note", &set("two"))
                    .unwrap();
                engine.delete_in_draft(&draft, id).unwrap();
                b
            } else {
                let text = id.to_string();
                let report = engine
                    .batch_in_draft(
                        &draft,
                        ops(json!([
                            { "op": "call", "entity": text, "trait": LEGACY_MARK, "method": "set_note", "args": { "note": "one" } },
                            { "op": "attach", "entity": text, "trait": CHECKABLE },
                            { "op": "call", "entity": text, "trait": LEGACY_MARK, "method": "set_note", "args": { "note": "two" } },
                            { "op": "delete", "entity": text },
                        ])),
                    )
                    .unwrap();
                result_id(&report, 1)
            };
            if replay {
                std::thread::sleep(Duration::from_millis(3));
                engine
                    .create(&name("test.legacy/note@2"), &set("无关"))
                    .unwrap();
            }
            assert_eq!(
                engine.apply_draft(&draft, replay).unwrap(),
                DraftApply::Applied
            );
            b
        };
        // 新的在前：墓碑、two、one、迁移块、旧头块。
        let blocks = chain(&engine, MAIN_ROOT, id);
        assert_eq!(blocks.len(), 5, "{entry:?}, replay = {replay}");
        assert_eq!(blocks[4], stale);
        assert_eq!(blocks[3].header.hlc, stale.header.hlc, "迁移不读本机时钟");
        assert!(blocks[2].header.hlc > blocks[3].header.hlc);
        assert!(blocks[1].header.hlc > blocks[2].header.hlc);
        assert!(blocks[0].header.is_tombstone && blocks[0].header.hlc > blocks[1].header.hlc);
        for (block, note) in [
            (&blocks[3], "keep"),
            (&blocks[2], "one"),
            (&blocks[1], "two"),
        ] {
            let fields = engine
                .registry()
                .fields(
                    &name("test.legacy/note@2"),
                    &CanonicalValue::decode(&block.payload).unwrap(),
                )
                .unwrap();
            assert_eq!(fields["note"], canon(json!(note)));
            assert_eq!(fields["extra"], canon(json!("upgraded from keep")));
        }
        migrations.push(blocks[3].hash().unwrap());
        assert_eq!(
            engine.get_entity(attached).unwrap()["fields"]["subject"],
            rid(id)
        );
    }
    migrations.dedup();
    assert_eq!(migrations.len(), 1, "迁移块只由父块和目标定义决定");
}

#[test]
fn a_failure_after_a_migrating_write_keeps_the_stale_head() {
    let stale = legacy_head("keep");
    let id = stale.header.entity_id;
    let vault = Vault::new();
    let mut engine = vault_with_stale_head(&vault, &stale);
    let draft = engine.open_draft().unwrap();
    let before = BlockSnapshot::of(&engine, &draft);
    let set = |note: &str| json!({ "op": "call", "entity": id.to_string(), "trait": LEGACY_MARK, "method": "set_note", "args": { "note": note } });
    let mut wrong = set("two");
    wrong["method"] = json!("nope");
    let error = engine
        .batch_in_draft(&draft, ops(json!([set("one"), wrong])))
        .unwrap_err();
    assert!(
        error.to_string().starts_with("draft: batch op 1: plugin: "),
        "{error}"
    );
    let after = BlockSnapshot::of(&engine, &draft);
    assert_eq!((after.main, after.draft), (before.main, before.draft));
    for root in [MAIN_ROOT, &Volume::draft_root_name(&draft)] {
        assert_eq!(head_hash(&engine, root, id), stale.hash().unwrap());
    }
}

// ---- 重放边界 ------------------------------------------------------------

#[test]
fn replaying_a_batch_reports_errors_before_conflicts_and_publishes_nothing() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let a = source(&mut engine, "来源");
    let id = a.to_string();
    let draft = engine.open_draft().unwrap();
    engine
        .batch_in_draft(
            &draft,
            ops(json!([
                { "op": "construct", "schema": SOURCE, "args": { "text": "半批" } },
                { "op": "attach", "entity": id, "trait": CHECKABLE, "schema": MARK, "args": { "title": "挂着" } },
            ])),
        )
        .unwrap();
    // main 改过来源：能重放，但要提醒。
    engine
        .write(
            a,
            &trait_id("std/HasText@1"),
            "set_body",
            &canon(json!({ "body": "改过" })),
        )
        .unwrap();
    let main = BlockSnapshot::of(&engine, &draft);
    assert!(matches!(
        engine.apply_draft(&draft, false),
        Err(EngineError::Store(StoreError::DraftStale))
    ));
    assert_not_published(&engine, &draft, BlockSnapshot { ..main });
    let main = BlockSnapshot::of(&engine, &draft);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Warning { entities: vec![id] }
    );
    assert_not_published(&engine, &draft, main);
    // 来源被删：同一个实体既冲突又报错，报错优先，且是原来的错误，不带批内下标。
    engine.delete(a).unwrap();
    drop(engine);
    let mut engine = vault.reopen(STORY);
    let main = BlockSnapshot::of(&engine, &draft);
    assert!(matches!(
        engine.apply_draft(&draft, true),
        Err(EngineError::Deleted(found)) if found == a
    ));
    assert_not_published(&engine, &draft, main);
}

#[test]
fn replaying_a_batch_checks_the_window_and_definitions_it_was_planned_on() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let a = source(&mut engine, "来源");
    let plan = |id: EntityId| {
        ops(json!([
            { "op": "attach", "entity": id.to_string(), "trait": CHECKABLE, "schema": MARK, "args": { "title": "挂着" } },
        ]))
    };
    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    let rows = engine
        .rows_at(&root, "test.story/titles", None, 10)
        .unwrap();
    engine
        .note_rows(&draft, "test.story/titles", None, 10, &rows)
        .unwrap();
    engine.batch_in_draft(&draft, plan(a)).unwrap();
    engine
        .attach_in(
            a,
            &trait_id(CHECKABLE),
            Some(&name(MARK)),
            canon(json!({ "title": "main 先挂" })),
            None,
        )
        .unwrap();
    let main = BlockSnapshot::of(&engine, &draft);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Warning {
            entities: vec!["projection:test.story/titles".into()]
        }
    );
    assert_not_published(&engine, &draft, main);

    let draft = engine.open_draft().unwrap();
    engine.batch_in_draft(&draft, plan(a)).unwrap();
    let changed = STORY.replace("r.edits = r.edits + 1", "r.edits = r.edits + 10");
    engine.plugin_via_draft(changed.as_bytes(), true).unwrap();
    let main = BlockSnapshot::of(&engine, &draft);
    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Warning {
            entities: vec!["definitions".into()]
        }
    );
    assert_not_published(&engine, &draft, main);
}

#[test]
fn replaying_a_batch_obeys_protection_and_migration_rules_added_later() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let a = source(&mut engine, "来源");
    let draft = engine.open_draft().unwrap();
    engine
        .batch_in_draft(
            &draft,
            ops(json!([
                { "op": "construct", "schema": SOURCE, "args": { "text": "半批" } },
                { "op": "delete", "entity": a.to_string() },
            ])),
        )
        .unwrap();
    engine.protect_pages([a]);
    move_main(&mut engine);
    let main = BlockSnapshot::of(&engine, &draft);
    assert!(matches!(
        engine.apply_draft(&draft, true),
        Err(EngineError::Protected(found)) if found == a
    ));
    assert_not_published(&engine, &draft, main);

    let vault = Vault::new();
    let mut v1 = vault.create(LEGACY_V1);
    let bad = v1
        .create(
            &name("test.legacy/note@1"),
            &canon(json!({ "note": "skip" })),
        )
        .unwrap();
    let draft = v1.open_draft().unwrap();
    v1.batch_in_draft(
        &draft,
        ops(json!([
            { "op": "call", "entity": bad.to_string(), "trait": LEGACY_MARK, "method": "set_note", "args": { "note": "skip" } },
        ])),
    )
    .unwrap();
    drop(v1);
    let mut v2 = vault.reopen(LEGACY_V2);
    let main = BlockSnapshot::of(&v2, &draft);
    assert!(matches!(
        v2.apply_draft(&draft, true),
        Err(EngineError::MigrationRequired { .. })
    ));
    assert_not_published(&v2, &draft, main);
}

/// 日志里的新 ID 已经在 main 上：重放构造会分叉，后面的操作必须看见两个头，
/// 不能只看本批刚写的那一块就继续。
#[test]
fn a_replayed_id_that_main_already_has_is_a_fork_not_a_fresh_entity() {
    let vault = Vault::new();
    let mut engine = vault.create(STORY);
    let id = source(&mut engine, "已有").to_string();
    let construct = json!({ "schema": SOURCE, "args": TEXT_HEX, "entity": id });
    let body = json!({ "entity": id });
    for batch in [false, true] {
        let draft = engine.open_draft().unwrap();
        if batch {
            push(
                &engine,
                &draft,
                old_step(
                    "batch",
                    json!({ "ops": [
                        { "tool": "construct", "schema": SOURCE, "entity": id, "args_hex": TEXT_HEX },
                        { "tool": "delete", "entity": id },
                    ] }),
                    &[&id],
                    &[&id],
                    &[&id, &id],
                ),
            );
        } else {
            push(
                &engine,
                &draft,
                old_step("construct", construct.clone(), &[&id], &[], &[&id]),
            );
            push(
                &engine,
                &draft,
                old_step("delete", body.clone(), &[], &[&id], &[&id]),
            );
        }
        move_main(&mut engine);
        let main = BlockSnapshot::of(&engine, &draft);
        let error = engine.apply_draft(&draft, true).unwrap_err();
        assert!(
            matches!(error, EngineError::MultipleHeads { heads: 2, .. }),
            "batch = {batch}: {error}"
        );
        assert_not_published(&engine, &draft, main);
    }
}
