use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use synap_core::{CanonicalValue, Hlc, LocalSeq, TraitId};
use synap_runtime::{Engine, VersionedName, STDLIB};
use synap_store::{KeyWindow, MasterCustody, ProjChange, ScanDir, Volume};

const TODO: &str = r#"
plugin "vilinko.todo" { api = 1 }

schema "vilinko.todo/item" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
    due   = "std/Time@1?",
    note  = "std/Text@1?",
  },
  fields = { priority = "u8", status = "text" },
  merge = { priority = "lww", status = "lww" },
  args = {
    title = "text",
    priority = "u8?",
    status = "text?",
    due = "time?",
    note = "bool?",
    text = "text?",
  },
  construct = function(args, ctx)
    local record = {
      title = args.title,
      done = false,
      priority = args.priority or 0,
      status = args.status or "open",
    }
    if args.due then record.due = args.due end
    if args.note then record.body = args.text end
    return record
  end,
}

impl("std/Checkable@1", "vilinko.todo/item@1", {
  extract = function(r) return { done = r.status == "done" } end,
  set_done = function(r, a) r.status = a.done and "done" or "open"; return r end,
})

projection "vilinko.todo/open_by_due" {
  from("std/Checkable@1")
    :filter(function(t) return not t.Checkable.done end)
    :map(function(t)
      local due = t.Temporal and t.Temporal.due
      local title = t.Titled and t.Titled.title or ""
      return { due and due.physical_ms or 0, title },
             { id = t.id, title = title, due = due and due.physical_ms or nil }
    end)
    :index()
}
"#;

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-engine-{}-{}",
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

fn open_engine(path: &Path) -> Engine {
    open_engine_workers(path, 1)
}

fn open_engine_workers(path: &Path, workers: usize) -> Engine {
    let created = Volume::create(path, MasterCustody::Embedded).expect("create volume");
    Engine::open_with_workers(
        created.volume,
        &[STDLIB.as_bytes(), TODO.as_bytes()],
        7,
        workers,
    )
    .expect("open engine")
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

fn at(ms: u64) -> CanonicalValue {
    CanonicalValue::Hlc(Hlc {
        physical_ms: ms,
        logical: 0,
        node_id: 7,
    })
}

fn args(title: &str, due_ms: u64, status: &str) -> CanonicalValue {
    map(&[
        ("title", text(title)),
        ("due", at(due_ms)),
        ("status", text(status)),
    ])
}

fn rows(engine: &Engine, namespace: &synap_core::ProjNamespace) -> Vec<CanonicalValue> {
    let snapshot = engine.volume().snapshot().expect("snapshot");
    snapshot
        .projection_range(namespace, &KeyWindow::All, ScanDir::Forward, None, 16)
        .expect("range")
        .rows
        .into_iter()
        .map(|row| CanonicalValue::decode(&row.value).expect("value decodes"))
        .collect()
}

fn drain(watch: &synap_store::Watch) -> Vec<ProjChange> {
    let mut changes = Vec::new();
    while let Some(event) = watch.try_recv() {
        changes.extend(event.changes);
    }
    changes
}

fn block_count(volume: &Volume) -> usize {
    volume
        .snapshot()
        .expect("snapshot")
        .since(LocalSeq::ZERO)
        .expect("since")
        .count()
}

#[test]
fn create_inserts_and_projects_rows() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let todo = name("vilinko.todo/item@1");
    let namespace = engine
        .projection_namespace("vilinko.todo/open_by_due")
        .expect("projection exists");
    let watch = engine
        .volume()
        .watch(namespace.clone(), KeyWindow::All)
        .expect("watch");

    let first = engine
        .create(&todo, &args("写投影", 200, "open"))
        .expect("create first");
    let second = engine
        .create(&todo, &args("已完成的", 100, "done"))
        .expect("create second");
    assert_ne!(first, second);

    let projected = rows(&engine, &namespace);
    assert_eq!(projected.len(), 1, "done row must be filtered out");
    assert_eq!(projected[0].get("title"), Some(&text("写投影")));
    assert_eq!(projected[0].get("due"), Some(&CanonicalValue::Int(200)));

    let changes = drain(&watch);
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, ProjChange::Put { .. })),
        "watch should see the insert: {changes:?}"
    );

    engine
        .write(
            first,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .expect("finish");
    assert!(
        rows(&engine, &namespace).is_empty(),
        "finished row must leave"
    );
    let changes = drain(&watch);
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, ProjChange::Delete { .. })),
        "watch should see the delete: {changes:?}"
    );
}

#[test]
fn key_changes_delete_the_old_row_and_order_by_key() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let todo = name("vilinko.todo/item@1");
    let namespace = engine
        .projection_namespace("vilinko.todo/open_by_due")
        .expect("projection exists");

    let early = engine
        .create(&todo, &args("先做", 100, "open"))
        .expect("early");
    engine
        .create(&todo, &args("后做", 200, "open"))
        .expect("late");

    let projected = rows(&engine, &namespace);
    assert_eq!(projected.len(), 2);
    assert_eq!(projected[0].get("title"), Some(&text("先做")));
    assert_eq!(projected[1].get("title"), Some(&text("后做")));

    // 改标题会改 key：旧 key 删除，新 key 写入。
    engine
        .write(
            early,
            &trait_id("std/Titled@1"),
            "set_title",
            &map(&[("title", text("最早"))]),
        )
        .expect("retitle");
    let projected = rows(&engine, &namespace);
    assert_eq!(projected.len(), 2);
    assert_eq!(projected[0].get("title"), Some(&text("最早")));

    // 改 due 会换位置。
    engine
        .write(
            early,
            &trait_id("std/Temporal@1"),
            "set_time",
            &map(&[("due", at(300))]),
        )
        .expect("reschedule");
    let projected = rows(&engine, &namespace);
    assert_eq!(projected[0].get("title"), Some(&text("后做")));
    assert_eq!(projected[1].get("title"), Some(&text("最早")));
}

#[test]
fn reopening_reuses_plugin_blocks_and_projection_checkpoint() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let todo = name("vilinko.todo/item@1");
    let namespace = engine
        .projection_namespace("vilinko.todo/open_by_due")
        .expect("projection exists");
    engine
        .create(&todo, &args("保留", 50, "open"))
        .expect("create");
    let before = block_count(engine.volume());
    let version = engine
        .plugin_version("vilinko.todo")
        .expect("plugin version");
    drop(engine);

    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let engine =
        Engine::open(volume, &[STDLIB.as_bytes(), TODO.as_bytes()], 7).expect("reopen engine");
    assert_eq!(
        block_count(engine.volume()),
        before,
        "reopen must not write plugin blocks"
    );
    assert_eq!(engine.plugin_version("vilinko.todo"), Some(version));
    assert_eq!(rows(&engine, &namespace).len(), 1);
}

#[test]
fn projection_rows_run_on_the_worker_pool() {
    let file = TempFile::new();
    let mut engine = open_engine_workers(&file.path, 2);
    assert_eq!(engine.worker_count(), 2);
    let todo = name("vilinko.todo/item@1");
    for (index, due) in [400_u64, 100, 300, 200].into_iter().enumerate() {
        engine
            .create(&todo, &args(&format!("T{index}"), due, "open"))
            .expect("create");
    }
    let namespace = engine
        .projection_namespace("vilinko.todo/open_by_due")
        .expect("projection exists");
    let projected = rows(&engine, &namespace);
    assert_eq!(projected.len(), 4);
    let titles: Vec<_> = projected
        .iter()
        .map(|row| row.get("title").expect("title"))
        .collect();
    assert_eq!(
        titles,
        vec![&text("T1"), &text("T3"), &text("T2"), &text("T0")]
    );
}

const MEMO_V1: &str = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" {
  fields = { note = "text" },
}
"#;

const MEMO_V2: &str = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note@2" {
  fields = { title = "text", body = "text?" },
  upgrade = function(r)
    if r.note == "skip" then return nil end
    return { title = r.note, body = "upgraded" }
  end,
}
"#;

#[test]
fn a_new_plugin_version_migrates_every_entity_and_keeps_failures_in_place() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), MEMO_V1.as_bytes()], 7).expect("open v1");
    let note = name("test.memo/note@1");
    let good = v1
        .create(&note, &map(&[("note", text("hello"))]))
        .expect("create good");
    let bad = v1
        .create(&note, &map(&[("note", text("skip"))]))
        .expect("create bad");

    // 装之前先预演：一个能升，一个会失败。
    let checked = v1.check_plugin(MEMO_V2.as_bytes()).expect("check");
    assert_eq!(checked["migration"]["would_migrate"], 1, "{checked}");
    assert_eq!(checked["migration"]["failed"].as_array().unwrap().len(), 1);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let v2 = Engine::open(volume, &[STDLIB.as_bytes(), MEMO_V2.as_bytes()], 7).expect("open v2");
    assert_eq!(v2.migration()["migrated"], 1, "{}", v2.migration());
    assert_eq!(v2.migration()["failed"].as_array().unwrap().len(), 1);

    let upgraded = v2.get_entity(good).expect("get good");
    assert_eq!(upgraded["fields"]["title"], "hello");
    assert_eq!(upgraded["fields"]["body"], "upgraded");
    assert!(upgraded["fields"].get("note").is_none());

    // 迁移失败的实体留在旧版本上。当前代码读不了它的旧字段，
    // 这是已知缺口（docs 006 §6.6 要求退回原始字段展示）。
    let error = v2
        .get_entity(bad)
        .expect_err("old payload is not readable as new schema");
    assert!(error.to_string().contains("note"), "{error}");

    let facts = v2.version_facts().expect("version facts");
    let current = facts
        .iter()
        .find(|fact| fact["current"] == true)
        .expect("current version");
    assert_eq!(current["entities"], 1);
    let deprecated = facts
        .iter()
        .find(|fact| fact["deprecated"] == true)
        .expect("deprecated version");
    assert_eq!(deprecated["entities"], 1);
}

#[test]
fn an_additive_change_moves_heads_to_the_new_version_without_touching_payload() {
    let additive = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" {
  fields = { note = "text", extra = "text?" },
}
"#;
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), MEMO_V1.as_bytes()], 7).expect("open v1");
    let id = v1
        .create(&name("test.memo/note@1"), &map(&[("note", text("hello"))]))
        .expect("create");
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let v2 =
        Engine::open(volume, &[STDLIB.as_bytes(), additive.as_bytes()], 7).expect("open additive");
    assert_eq!(v2.migration()["migrated"], 1, "{}", v2.migration());
    let entity = v2.get_entity(id).expect("get");
    assert_eq!(entity["fields"]["note"], "hello");
    let facts = v2.version_facts().expect("facts");
    assert!(facts.iter().all(|fact| fact["deprecated"] != true));
}

const BOARD_V1: &str = r#"
plugin "test.board" { api = 1 }
schema "test.board/card" {
  compose = { title = "std/Title@1" },
  fields = { lane = "text" },
  args = { title = "text", lane = "text" },
  construct = function(args) return { title = args.title, lane = args.lane } end,
}
projection "test.board/by_title" {
  from("std/Titled@1")
    :map(function(t) return { t.Titled.title }, { id = t.id } end)
    :index()
}
projection "test.board/by_lane" {
  from("std/Titled@1")
    :map(function(t) return { t.Titled.title }, { id = t.id, lane = "a" } end)
    :index()
}
"#;

const BOARD_V2: &str = r#"
plugin "test.board" { api = 1 }
schema "test.board/card" {
  compose = { title = "std/Title@1" },
  fields = { lane = "text" },
  args = { title = "text", lane = "text" },
  construct = function(args) return { title = args.title, lane = args.lane } end,
}
projection "test.board/by_title" {
  from("std/Titled@1")
    :map(function(t) return { t.Titled.title }, { id = t.id } end)
    :index()
}
projection "test.board/by_lane" {
  from("std/Titled@1")
    :map(function(t) return { t.Titled.title }, { id = t.id, lane = "b" } end)
    :index()
}
"#;

#[test]
fn a_projection_edit_leaves_entities_and_other_projections_alone() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), BOARD_V1.as_bytes()], 7).expect("open");
    let card = name("test.board/card@1");
    let id = v1
        .create(&card, &map(&[("title", text("一")), ("lane", text("now"))]))
        .expect("create");
    let title_ns = v1
        .projection_namespace("test.board/by_title")
        .expect("title");
    let lane_ns = v1.projection_namespace("test.board/by_lane").expect("lane");
    let before = head_block(&v1, id);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let v2 = Engine::open(volume, &[STDLIB.as_bytes(), BOARD_V2.as_bytes()], 7).expect("open");
    assert!(v2.migration().is_null(), "{}", v2.migration());
    let after = head_block(&v2, id);
    assert_eq!(after.hash().unwrap(), before.hash().unwrap());
    assert_eq!(
        v2.projection_namespace("test.board/by_title")
            .expect("title"),
        title_ns
    );
    assert_ne!(
        v2.projection_namespace("test.board/by_lane").expect("lane"),
        lane_ns
    );
}

const PAIR_V1: &str = r#"
plugin "test.pair" { api = 1 }
schema "test.pair/left" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
schema "test.pair/right" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
"#;

const PAIR_V2: &str = r#"
plugin "test.pair" { api = 1 }
schema "test.pair/left" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name .. "!" } end,
}
schema "test.pair/right" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
"#;

#[test]
fn editing_one_schema_migrates_only_that_schema() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), PAIR_V1.as_bytes()], 7).expect("open");
    let left = v1
        .create(&name("test.pair/left@1"), &map(&[("name", text("L"))]))
        .expect("left");
    let right = v1
        .create(&name("test.pair/right@1"), &map(&[("name", text("R"))]))
        .expect("right");
    let right_head = head_block(&v1, right);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let v2 = Engine::open(volume, &[STDLIB.as_bytes(), PAIR_V2.as_bytes()], 7).expect("open");
    assert_eq!(v2.migration()["migrated"], 1, "{}", v2.migration());
    assert_ne!(
        head_block(&v2, left).header.schema_version,
        right_head.header.schema_version
    );
    assert_eq!(
        head_block(&v2, right).hash().unwrap(),
        right_head.hash().unwrap()
    );
}

#[test]
fn two_clocks_write_the_same_migration_block() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), MEMO_V1.as_bytes()], 7).expect("open");
    let id = v1
        .create(&name("test.memo/note@1"), &map(&[("note", text("hello"))]))
        .expect("create");
    let parent = head_block(&v1, id);
    drop(v1);

    let additive = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" {
  fields = { note = "text", extra = "text?" },
}
"#;
    let left = migrate_copy(&parent, additive, 1);
    let right = migrate_copy(&parent, additive, 99);
    assert_eq!(left.header.schema_version, right.header.schema_version);
    assert_ne!(left.header.schema_version, parent.header.schema_version);
    assert_eq!(left.hash().unwrap(), right.hash().unwrap());
}

#[test]
fn an_incompatible_edit_at_the_same_major_is_refused() {
    let broken = r#"
plugin "test.memo" { api = 1 }
schema "test.memo/note" {
  fields = { title = "text" },
}
"#;
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), MEMO_V1.as_bytes()], 7).expect("open");
    let id = v1
        .create(&name("test.memo/note@1"), &map(&[("note", text("hello"))]))
        .expect("create");
    let checked = v1.check_plugin(broken.as_bytes()).expect("check");
    assert_eq!(checked["ok"], false, "{checked}");
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let v2 = Engine::open(volume, &[STDLIB.as_bytes(), broken.as_bytes()], 7).expect("open");
    assert!(v2.migration().is_null(), "{}", v2.migration());
    assert!(
        v2.issues()
            .iter()
            .any(|issue| issue.message.contains("incompatible")),
        "{:?}",
        v2.issues()
    );
    let entity = v2.get_entity(id).expect("still readable");
    assert_eq!(entity["fields"]["note"], "hello");
}

fn head_block(engine: &Engine, entity: synap_core::EntityId) -> synap_core::Block {
    let snapshot = engine.volume().snapshot().expect("snapshot");
    let heads = snapshot.heads(&entity).expect("heads");
    assert_eq!(heads.len(), 1, "{heads:?}");
    snapshot.block(&heads[0]).expect("block").expect("present")
}

fn migrate_copy(parent: &synap_core::Block, source: &str, node: u32) -> synap_core::Block {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    created.volume.ingest(parent).expect("copy parent");
    let engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), source.as_bytes()],
        node,
    )
    .expect("open");
    assert_eq!(engine.migration()["migrated"], 1, "{}", engine.migration());
    head_block(&engine, parent.header.entity_id)
}

/// 实体最新块的物理时间。
fn head_ms(engine: &Engine, entity: synap_core::EntityId) -> u64 {
    let snapshot = engine.volume().snapshot().expect("snapshot");
    let heads = snapshot.heads(&entity).expect("heads");
    let block = snapshot
        .block(&heads[0])
        .expect("read block")
        .expect("head block exists");
    block.header.hlc.physical_ms
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64
}

#[test]
fn definition_blocks_do_not_push_the_write_clock_into_the_future() {
    // 回归：定义块的时间戳曾由哈希派生，开库时把时钟追到远期，之后每次写入
    // 都停在同一个巨大的 physical_ms 上，`at_ms` 溢出 i64，实体被所有投影丢掉。
    let file = TempFile::new();
    let todo = name("vilinko.todo/item@1");
    let before = wall_ms();
    let mut engine = open_engine(&file.path);
    let first = engine
        .create(&todo, &args("开库之后", 10, "open"))
        .expect("create");
    let first_ms = head_ms(&engine, first);
    assert!(
        first_ms >= before && first_ms <= wall_ms(),
        "write clock must follow the wall clock, got {first_ms}"
    );
    drop(engine);

    // 重开时会遍历全部块，包括定义块；时钟仍然要贴着墙上时间。
    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let mut engine =
        Engine::open(volume, &[STDLIB.as_bytes(), TODO.as_bytes()], 7).expect("reopen engine");
    let second = engine
        .create(&todo, &args("重开之后", 20, "open"))
        .expect("create after reopen");
    let second_ms = head_ms(&engine, second);
    assert!(
        second_ms >= first_ms && second_ms <= wall_ms(),
        "write clock must follow the wall clock after reopen, got {second_ms}"
    );
    assert_eq!(
        rows(
            &engine,
            &engine
                .projection_namespace("vilinko.todo/open_by_due")
                .unwrap()
        )
        .len(),
        2
    );
}
