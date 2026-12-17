use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use synap_core::{CanonicalValue, EntityId, Hlc, TraitId};
use synap_runtime::{Engine, VersionedName, STDLIB};
use synap_store::{DraftStep, KeyWindow, MasterCustody, ProjChange, ScanDir, Volume, MAIN_ROOT};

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

impl "std/Checkable@1" {
  schema = "vilinko.todo/item@1",
  extract = function(r) return { done = r.status == "done" } end,
  set_done = function(r, a) r.status = a.done and "done" or "open"; return r end,
}

projection "vilinko.todo/open_by_due" {
  from = "std/Checkable@1",
  filter = function(t) return not t.Checkable.done end,
  map = function(t)
    local due = t.Temporal and t.Temporal.due
    local title = t.Titled and t.Titled.title or ""
    return { due and due.physical_ms or 0, title },
           { id = t.id, title = title, due = due and due.physical_ms or nil }
  end,
  index = true,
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
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    view.projection_range(namespace, &KeyWindow::All, ScanDir::Forward, None, 16)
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
    // 从各实体的头出发，沿父块走完全部可达块。
    let view = volume.view(MAIN_ROOT).expect("view");
    let mut seen = std::collections::HashSet::new();
    let mut stack = Vec::new();
    for entity in view.entities().expect("entities") {
        stack.extend(view.heads(&entity).expect("heads"));
    }
    while let Some(hash) = stack.pop() {
        if !seen.insert(hash) {
            continue;
        }
        if let Some(block) = view.block(&hash).expect("block") {
            stack.extend(block.header.parents);
        }
    }
    seen.len()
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

    // 装之前先在临时草稿里试：一个能升，一个会失败，main 不动。
    let checked = v1
        .plugin_via_draft(MEMO_V2.as_bytes(), false)
        .expect("check");
    let migration = &checked["steps"][0]["migration"];
    assert_eq!(migration["migrated"], 1, "{checked}");
    assert_eq!(migration["failed"].as_array().unwrap().len(), 1);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen volume");
    let v2 = Engine::open(volume, &[STDLIB.as_bytes(), MEMO_V2.as_bytes()], 7).expect("open v2");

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
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { id = t.id } end,
  index = true,
}
projection "test.board/by_lane" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { id = t.id, lane = "a" } end,
  index = true,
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
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { id = t.id } end,
  index = true,
}
projection "test.board/by_lane" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { id = t.id, lane = "b" } end,
  index = true,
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
    let refused = v1.plugin_via_draft(broken.as_bytes(), false);
    assert!(refused.is_err(), "{refused:?}");
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let v2 = Engine::open(volume, &[STDLIB.as_bytes(), broken.as_bytes()], 7).expect("open");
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
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let heads = view.heads(&entity).expect("heads");
    assert_eq!(heads.len(), 1, "{heads:?}");
    view.block(&heads[0]).expect("block").expect("present")
}

fn migrate_copy(parent: &synap_core::Block, source: &str, node: u32) -> synap_core::Block {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    created
        .volume
        .commit(
            MAIN_ROOT,
            None,
            synap_store::CommitBatch::of_blocks(vec![parent.clone()]),
        )
        .expect("copy parent");
    let engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), source.as_bytes()],
        node,
    )
    .expect("open");
    head_block(&engine, parent.header.entity_id)
}

/// 实体最新块的物理时间。
fn head_ms(engine: &Engine, entity: synap_core::EntityId) -> u64 {
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let heads = view.heads(&entity).expect("heads");
    let block = view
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

const LISTED_V1: &str = r#"
plugin "test.listed" { api = 1 }
trait "test.listed/Named@1" {
  read = { name = "text" },
}
schema "test.listed/item" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
impl "test.listed/Named@1" {
  schema = "test.listed/item@1",
  extract = function(t) return { name = t.name } end,
}
projection "test.listed/by_name" {
  from = "test.listed/Named@1",
  map = function(t) return { t.name }, { name = t.name } end,
  index = true,
}
"#;

const LISTED_V2: &str = r#"
plugin "test.listed" { api = 1 }
schema "test.listed/item" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
"#;

fn reopen(path: &Path, sources: &[&str]) -> Engine {
    let volume = Volume::open(path, None).expect("reopen volume");
    let sources: Vec<&[u8]> = sources.iter().map(|source| source.as_bytes()).collect();
    Engine::open(volume, &sources, 7).expect("reopen engine")
}

/// 生效的是根上 `defs` 记的那一版，和块的到达顺序、实体 id 的大小都无关。
#[test]
fn the_installed_revision_survives_reopening_without_its_source() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let v1 =
        Engine::open(created.volume, &[STDLIB.as_bytes(), PAIR_V1.as_bytes()], 7).expect("open");
    let first = v1.plugin_version("test.pair").expect("v1");
    drop(v1);
    let v2 = reopen(&file.path, &[STDLIB, PAIR_V2]);
    let second = v2.plugin_version("test.pair").expect("v2");
    assert_ne!(first, second);
    drop(v2);

    // 不带插件源码重开：库里两个修订的定义块都在，生效的必须是后装的那个。
    for _ in 0..3 {
        let mut engine = reopen(&file.path, &[STDLIB]);
        assert_eq!(
            engine.plugin_version("test.pair"),
            Some(second),
            "{:?}",
            engine.issues()
        );
        let id = engine
            .create(&name("test.pair/left@1"), &map(&[("name", text("L"))]))
            .expect("create");
        let view = engine.volume().view(MAIN_ROOT).expect("view");
        let head = view
            .block(&view.heads(&id).expect("heads")[0])
            .expect("block")
            .expect("head");
        let payload = CanonicalValue::decode(&head.payload).expect("payload");
        assert!(format!("{payload:?}").contains("L!"), "{payload:?}");
    }
}

/// 新版本不再声明的定义从 `defs` 撤下：不带源码重开时不会被合成回来。
#[test]
fn a_definition_the_new_version_drops_stays_dropped() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let v1 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LISTED_V1.as_bytes()],
        7,
    )
    .expect("open");
    assert!(
        v1.projection_namespace("test.listed/by_name").is_some(),
        "{:?}",
        v1.issues()
    );
    drop(v1);
    let v2 = reopen(&file.path, &[STDLIB, LISTED_V2]);
    assert!(v2.projection_namespace("test.listed/by_name").is_none());
    drop(v2);
    let bare = reopen(&file.path, &[STDLIB]);
    assert!(bare.plugin_version("test.listed").is_some());
    assert!(bare.projection_namespace("test.listed/by_name").is_none());
}

#[test]
fn draft_stays_off_main_until_apply_and_replays_when_main_moves() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let todo = name("vilinko.todo/item@1");
    let existing = engine.create(&todo, &args("原来的", 1, "open")).unwrap();

    let draft = engine.open_draft().unwrap();
    let created = engine
        .create_in_draft(&draft, &todo, &args("草稿里的", 2, "open"))
        .unwrap();
    assert!(engine
        .volume()
        .view(MAIN_ROOT)
        .unwrap()
        .heads(&created)
        .unwrap()
        .is_empty());
    let draft_root = synap_store::Volume::draft_root_name(&draft);
    assert_eq!(
        engine
            .volume()
            .view(&draft_root)
            .unwrap()
            .heads(&created)
            .unwrap()
            .len(),
        1
    );

    engine.undo_draft(&draft, 1).unwrap();
    assert!(engine
        .volume()
        .view(&draft_root)
        .unwrap()
        .heads(&created)
        .unwrap()
        .is_empty());

    let created = engine
        .create_in_draft(&draft, &todo, &args("草稿里的", 2, "open"))
        .unwrap();
    // main 在草稿开着时新建了别的实体：重放应当干净，id 不变。
    let other = engine.create(&todo, &args("旁边的", 3, "open")).unwrap();
    assert!(matches!(
        engine.apply_draft(&draft, true).unwrap(),
        synap_runtime::DraftApply::Applied
    ));
    assert_eq!(
        engine
            .volume()
            .view(MAIN_ROOT)
            .unwrap()
            .heads(&created)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        engine
            .volume()
            .view(MAIN_ROOT)
            .unwrap()
            .heads(&other)
            .unwrap()
            .len(),
        1
    );

    let draft = engine.open_draft().unwrap();
    engine
        .write_in_draft(
            &draft,
            existing,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .unwrap();
    engine
        .write(
            existing,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .unwrap();
    match engine.apply_draft(&draft, true).unwrap() {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(entities, vec![existing.to_string()]);
        }
        synap_runtime::DraftApply::Applied => panic!("should warn"),
    }
    assert_eq!(engine.list_drafts().unwrap(), vec![draft]);
}

#[test]
fn undo_then_read_sees_that_step() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let id = engine
        .create_in_draft(
            &draft,
            &name("vilinko.todo/item@1"),
            &args("草稿", 1, "open"),
        )
        .unwrap();
    engine
        .write_in_draft(
            &draft,
            id,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .unwrap();
    engine.undo_draft(&draft, 1).unwrap();
    let root = synap_store::Volume::draft_root_name(&draft);
    let doc = engine.get_entity_at(&root, id).unwrap();
    assert_eq!(doc["fields"]["status"], "open", "{doc}");
}

#[test]
fn a_draft_write_stays_out_of_the_main_blockset() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let before = engine.volume().blockset_root().unwrap();
    let draft = engine.open_draft().unwrap();
    let id = engine
        .create_in_draft(
            &draft,
            &name("vilinko.todo/item@1"),
            &args("只在草稿", 1, "open"),
        )
        .unwrap();
    assert_eq!(engine.volume().blockset_root().unwrap(), before);
    assert!(engine
        .volume()
        .view(MAIN_ROOT)
        .unwrap()
        .heads(&id)
        .unwrap()
        .is_empty());
    let report = engine.changeset(&draft, 5).unwrap();
    let projections = report["projections"].as_array().unwrap();
    assert!(
        projections.iter().any(|row| {
            row["name"] == "vilinko.todo/open_by_due" && row["added"].as_u64().unwrap_or(0) >= 1
        }),
        "{report}"
    );
    assert!(report["definitions"].is_array());
    assert_eq!(report["migration"]["migrated"], 0);
}

#[test]
fn replay_errors_when_main_deletes_the_entity_and_keeps_the_draft() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let id = engine
        .create(&name("vilinko.todo/item@1"), &args("会被删", 1, "open"))
        .unwrap();
    let draft = engine.open_draft().unwrap();
    engine
        .write_in_draft(
            &draft,
            id,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .unwrap();
    tombstone(&engine, id);
    let err = engine.apply_draft(&draft, true);
    assert!(err.is_err(), "{err:?}");
    assert_eq!(engine.list_drafts().unwrap(), vec![draft.clone()]);
    let root = synap_store::Volume::draft_root_name(&draft);
    let doc = engine.get_entity_at(&root, id).unwrap();
    assert_eq!(doc["fields"]["status"], "done", "{doc}");
}

#[test]
fn a_queried_projection_that_main_changes_is_a_warning() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let id = engine
        .create(&name("vilinko.todo/item@1"), &args("还开着", 1, "open"))
        .unwrap();
    let draft = engine.open_draft().unwrap();
    engine
        .note_query(&draft, "vilinko.todo/open_by_due")
        .unwrap();
    engine
        .write(
            id,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .unwrap();
    match engine.apply_draft(&draft, true).unwrap() {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(
                entities,
                vec!["projection:vilinko.todo/open_by_due".to_owned()]
            );
        }
        synap_runtime::DraftApply::Applied => panic!("a changed projection must warn"),
    }
}

#[test]
fn a_rows_read_refuses_replay_when_main_changes_its_window() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let first = engine
        .create(&name("vilinko.todo/item@1"), &args("先来的", 10, "open"))
        .expect("first");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let rows = engine
        .rows_at(&draft_root, "vilinko.todo/open_by_due", None, 50)
        .expect("draft rows");
    assert_eq!(rows.len(), 1, "{rows:?}");
    engine
        .note_rows(&draft, "vilinko.todo/open_by_due", None, 50, &rows)
        .expect("record the read");

    // main 在同一个窗口里新增一条：草稿看过的那一页变了，重放必须拒绝。
    let second = engine
        .create(&name("vilinko.todo/item@1"), &args("后来的", 20, "open"))
        .expect("second");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(
                entities,
                vec!["projection:vilinko.todo/open_by_due".to_owned()]
            );
        }
        synap_runtime::DraftApply::Applied => {
            panic!("a new row in the read window must refuse the replay")
        }
    }
    // main 没动，草稿还在，重读草稿仍是它看过的那一页。
    assert_eq!(engine.list_drafts().expect("drafts"), vec![draft.clone()]);
    let main = engine.volume().view(MAIN_ROOT).expect("main view");
    assert_eq!(main.heads(&first).expect("heads").len(), 1);
    assert_eq!(main.heads(&second).expect("heads").len(), 1);
    let draft_rows = engine
        .rows_at(&draft_root, "vilinko.todo/open_by_due", None, 50)
        .expect("draft rows again");
    assert_eq!(draft_rows, rows);
}

#[test]
fn a_rows_read_refuses_replay_after_its_window_is_updated_or_emptied() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let first = engine
        .create(&name("vilinko.todo/item@1"), &args("先来的", 10, "open"))
        .expect("first");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let rows = engine
        .rows_at(&draft_root, "vilinko.todo/open_by_due", None, 50)
        .expect("draft rows");
    assert_eq!(rows.len(), 1);
    engine
        .note_rows(&draft, "vilinko.todo/open_by_due", None, 50, &rows)
        .expect("record the read");

    // 更新：这条记录不再落在窗口里。
    engine
        .write(
            first,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .expect("main update");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(
                entities,
                vec!["projection:vilinko.todo/open_by_due".to_owned()]
            );
        }
        synap_runtime::DraftApply::Applied => {
            panic!("an updated row in the read window must refuse the replay")
        }
    }

    // 删除：窗口空了，同样不能当成干净的重放。
    engine.delete(first).expect("main delete");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(
                entities,
                vec!["projection:vilinko.todo/open_by_due".to_owned()]
            );
        }
        synap_runtime::DraftApply::Applied => {
            panic!("a deleted row in the read window must refuse the replay")
        }
    }
    assert_eq!(engine.list_drafts().expect("drafts"), vec![draft]);
}

#[test]
fn a_rows_read_lets_an_unrelated_main_change_replay() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    engine
        .create(&name("vilinko.todo/item@1"), &args("先来的", 10, "open"))
        .expect("first");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let rows = engine
        .rows_at(&draft_root, "vilinko.todo/open_by_due", None, 50)
        .expect("draft rows");
    engine
        .note_rows(&draft, "vilinko.todo/open_by_due", None, 50, &rows)
        .expect("record the read");

    // 窗口外的另一个 Schema 改变不影响这一页：重放照常干净。
    let aside = engine
        .create(&name("std/context@1"), &map(&[("title", text("旁边"))]))
        .expect("unrelated main write");
    assert!(matches!(
        engine.apply_draft(&draft, true).expect("apply"),
        synap_runtime::DraftApply::Applied
    ));
    assert_eq!(
        engine
            .volume()
            .view(MAIN_ROOT)
            .expect("main view")
            .heads(&aside)
            .expect("heads")
            .len(),
        1,
        "the unrelated main write survives the replay"
    );
}

#[test]
fn a_replaced_definition_refuses_a_draft_recorded_under_the_old_one() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(created.volume, &[STDLIB.as_bytes(), BOARD_V1.as_bytes()], 7)
        .expect("open v1");
    let card = v1
        .create(
            &name("test.board/card@1"),
            &map(&[("title", text("卡片")), ("lane", text("a"))]),
        )
        .expect("card");
    let draft = v1.open_draft().expect("draft");
    v1.write_in_draft(
        &draft,
        card,
        &trait_id("std/Titled@1"),
        "set_title",
        &map(&[("title", text("改过"))]),
    )
    .expect("draft write under v1");
    drop(v1);

    // 重开时换了投影定义：main 的 `defs` 变了，草稿依赖的是旧定义。
    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v2 =
        Engine::open(volume, &[STDLIB.as_bytes(), BOARD_V2.as_bytes()], 7).expect("open v2");
    match v2.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert!(
                entities.contains(&"definitions".to_owned()),
                "a replaced definition must be reported: {entities:?}"
            );
        }
        synap_runtime::DraftApply::Applied => {
            panic!("a draft recorded under the old definitions must not replay")
        }
    }
    assert_eq!(v2.list_drafts().expect("drafts"), vec![draft.clone()]);
    assert_eq!(
        v2.get_entity(card).expect("card")["fields"]["title"],
        "卡片",
        "a refused replay does not touch main"
    );
    let draft_root = Volume::draft_root_name(&draft);
    assert_eq!(
        v2.get_entity_at(&draft_root, card).expect("draft card")["fields"]["title"],
        "改过"
    );
}

#[test]
fn a_search_read_is_a_replay_dependency() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(
        created.volume,
        &[
            STDLIB.as_bytes(),
            TODO.as_bytes(),
            synap_runtime::SEARCH_PLUGIN.as_bytes(),
        ],
        7,
    )
    .expect("open");
    engine
        .create(&name("vilinko.todo/item@1"), &args("咖啡", 10, "open"))
        .expect("first");
    let draft = engine.open_draft().expect("draft");
    let draft_root = Volume::draft_root_name(&draft);
    let hits = engine
        .search_at(&draft_root, "咖啡", 20)
        .expect("draft search");
    assert_eq!(hits.len(), 1, "{hits:?}");
    engine
        .note_search(&draft, "咖啡", 20, &hits)
        .expect("record the search");

    // main 新增一条同样命中的实体：草稿看到的搜索结果变了。
    engine
        .create(&name("vilinko.todo/item@1"), &args("咖啡豆", 20, "open"))
        .expect("second");
    match engine.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(entities, vec!["search:咖啡".to_owned()]);
        }
        synap_runtime::DraftApply::Applied => {
            panic!("a new search hit must refuse the replay")
        }
    }
    assert_eq!(engine.list_drafts().expect("drafts"), vec![draft]);
}

#[test]
fn a_legacy_step_without_recorded_dependencies_needs_unchanged_definitions() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(created.volume, &[STDLIB.as_bytes(), BOARD_V1.as_bytes()], 7)
        .expect("open v1");
    let card = v1
        .create(
            &name("test.board/card@1"),
            &map(&[("title", text("卡片")), ("lane", text("a"))]),
        )
        .expect("card");
    let draft = v1.open_draft().expect("draft");
    // 旧引擎写下的日志：没有 `deps`。缺字段不能解释成“没有依赖”。
    v1.volume()
        .push_draft_step(
            &draft,
            DraftStep {
                tool: "get".to_owned(),
                args: serde_json::json!({ "entity": card.to_string() }),
                ok: true,
                error: None,
                created: Vec::new(),
                reads: vec![card.to_string()],
                writes: Vec::new(),
                queries: Vec::new(),
                root_after: None,
                deps: Vec::new(),
            },
            wall_ms(),
        )
        .expect("legacy step");
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v2 =
        Engine::open(volume, &[STDLIB.as_bytes(), BOARD_V2.as_bytes()], 7).expect("open v2");
    match v2.apply_draft(&draft, true).expect("apply") {
        synap_runtime::DraftApply::Warning { entities } => {
            assert_eq!(entities, vec!["definitions".to_owned()]);
        }
        synap_runtime::DraftApply::Applied => {
            panic!("a legacy draft must not replay over changed definitions")
        }
    }
    assert_eq!(v2.list_drafts().expect("drafts"), vec![draft]);
}

#[test]
fn a_missing_draft_is_never_an_empty_root() {
    let file = TempFile::new();
    let engine = open_engine(&file.path);
    let bogus = "draft/00000000000000000000000000000000";
    assert!(engine
        .rows_at(bogus, "vilinko.todo/open_by_due", None, 10)
        .is_err());
    assert!(engine.search_at(bogus, "咖啡", 10).is_err());
    assert!(engine.get_entity_at(bogus, EntityId::new()).is_err());
}

#[test]
fn every_ok_step_logs_the_root_committed_with_it() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let id = engine
        .create_in_draft(
            &draft,
            &name("vilinko.todo/item@1"),
            &args("日志", 1, "open"),
        )
        .unwrap();
    assert_last_step_root(&engine, &draft);
    engine
        .write_in_draft(
            &draft,
            id,
            &trait_id("std/Checkable@1"),
            "set_done",
            &map(&[("done", CanonicalValue::Bool(true))]),
        )
        .unwrap();
    assert_last_step_root(&engine, &draft);
    let source = TODO.replace(
        "priority = args.priority or 0",
        "priority = args.priority or 1",
    );
    engine.stage_plugin(&draft, source.as_bytes()).unwrap();
    assert_last_step_root(&engine, &draft);

    // 失败的一步只进日志：`root_after` 为空，草稿根不动。
    let before = engine.volume().draft_root_hex(&draft).unwrap();
    let missing = synap_core::EntityId::new();
    let err = engine.write_in_draft(
        &draft,
        missing,
        &trait_id("std/Checkable@1"),
        "set_done",
        &map(&[("done", CanonicalValue::Bool(true))]),
    );
    assert!(err.is_err(), "{err:?}");
    let steps = engine.volume().draft_steps(&draft).unwrap();
    let last = steps.last().expect("a logged step");
    assert!(!last.ok);
    assert_eq!(last.root_after, None);
    assert_eq!(engine.volume().draft_root_hex(&draft).unwrap(), before);
}

fn assert_last_step_root(engine: &Engine, draft: &str) {
    let steps = engine.volume().draft_steps(draft).unwrap();
    let last = steps.last().expect("a logged step");
    assert!(last.ok, "{last:?}");
    let root = engine.volume().draft_root_hex(draft).unwrap();
    assert_eq!(last.root_after.as_deref(), Some(root.as_str()), "{last:?}");
}

#[test]
fn apply_without_rebase_refuses_a_stale_draft_and_keeps_it() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let todo = name("vilinko.todo/item@1");
    let draft = engine.open_draft().unwrap();
    engine
        .create_in_draft(&draft, &todo, &args("草稿", 1, "open"))
        .unwrap();
    engine.create(&todo, &args("main 动了", 2, "open")).unwrap();
    let err = engine.apply_draft(&draft, false).unwrap_err();
    assert!(
        matches!(
            err,
            synap_runtime::EngineError::Store(synap_store::StoreError::DraftStale)
        ),
        "{err:?}"
    );
    assert_eq!(engine.list_drafts().unwrap(), vec![draft.clone()]);
    assert_eq!(engine.volume().draft_steps(&draft).unwrap().len(), 1);
    assert_last_step_root(&engine, &draft);
}

#[test]
fn a_function_body_change_shows_up_as_a_definition() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let source = TODO.replace(
        "priority = args.priority or 0",
        "priority = args.priority or 1",
    );
    let draft = engine.open_draft().unwrap();
    engine.stage_plugin(&draft, source.as_bytes()).unwrap();
    let report = engine.changeset(&draft, 5).unwrap();
    let definitions = report["definitions"].as_array().unwrap();
    assert!(
        definitions.iter().any(|row| row["kind"] == "revision"),
        "{report}"
    );
}

#[test]
fn a_failing_install_leaves_the_draft_untouched() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let id = engine
        .create_in_draft(
            &draft,
            &name("vilinko.todo/item@1"),
            &args("先存着", 1, "open"),
        )
        .unwrap();
    let root = Volume::draft_root_name(&draft);
    let before = engine.volume().draft_record(&draft).unwrap();
    let defs_before = engine.volume().view(&root).unwrap().defs().unwrap();

    // 加载得动，但引用了一个不存在的 Schema：注册表建不起来。
    let broken = r#"
plugin "test.broken" { api = 1 }
trait "test.broken/Broken@1" { read = { name = "text" } }
impl "test.broken/Broken@1" {
  schema = "test.broken/missing@1",
  extract = function(r) return { name = r.name } end,
}
"#;
    let error = engine
        .stage_plugin(&draft, broken.as_bytes())
        .expect_err("the install must fail");
    assert!(error.to_string().contains("missing"), "{error}");

    let after = engine.volume().draft_record(&draft).unwrap();
    assert_eq!(
        before, after,
        "a failed install must not move the draft root"
    );
    let view = engine.volume().view(&root).unwrap();
    assert_eq!(
        defs_before,
        view.defs().unwrap(),
        "definitions must not change"
    );
    assert_eq!(view.heads(&id).unwrap().len(), 1);
}

#[test]
fn a_plugin_installed_only_in_a_draft_is_readable_there() {
    let file = TempFile::new();
    let mut engine = open_engine(&file.path);
    let draft = engine.open_draft().unwrap();
    let source = r#"
plugin "test.draftonly" { api = 1 }

schema "test.draftonly/note" {
  compose = { title = "std/Title@1" },
  fields = { body = "text" },
  args = { title = "text", body = "text" },
  construct = function(args, ctx)
    return { title = args.title, body = args.body }
  end,
}

projection "test.draftonly/by_title" {
  from = "std/Titled@1",
  map = function(t) return { t.Titled.title }, { id = t.id, title = t.Titled.title } end,
  index = true,
}
"#;
    engine.stage_plugin(&draft, source.as_bytes()).unwrap();
    let id = engine
        .create_in_draft(
            &draft,
            &name("test.draftonly/note@1"),
            &map(&[
                ("title", text("草稿里的笔记")),
                ("body", text("只有草稿能看到")),
            ]),
        )
        .unwrap();
    let root = Volume::draft_root_name(&draft);

    let got = engine.get_entity_at(&root, id).unwrap();
    assert_eq!(got["schema"], "test.draftonly/note@1", "{got}");
    assert_eq!(got["fields"]["body"], "只有草稿能看到", "{got}");

    let namespace = engine
        .projection_namespace_at(&root, "test.draftonly/by_title")
        .expect("draft namespace");
    let page = engine
        .volume()
        .view(&root)
        .unwrap()
        .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 16)
        .unwrap();
    assert_eq!(page.rows.len(), 1);

    let read = synap_runtime::read_group_at(
        &engine,
        &serde_json::json!({
            "queries": { "by_title": { "projection": "test.draftonly/by_title" } }
        }),
        &root,
    )
    .expect("draft query");
    assert_eq!(
        read["results"]["by_title"]["rows"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{read}"
    );

    // main 上既没有这个定义，也没有这棵树。
    assert!(engine
        .projection_namespace("test.draftonly/by_title")
        .is_none());
    let described = engine.describe().unwrap();
    assert!(
        !described["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["id"] == "test.draftonly/note@1"),
        "{described}"
    );
}

fn tombstone(engine: &Engine, entity: synap_core::EntityId) {
    let view = engine.volume().view(MAIN_ROOT).unwrap();
    let hash = view.heads(&entity).unwrap()[0];
    let block = view.block(&hash).unwrap().unwrap();
    let dead = synap_core::Block {
        header: synap_core::BlockHeader {
            entity_id: entity,
            parents: vec![hash],
            schema_id: block.header.schema_id.clone(),
            schema_version: block.header.schema_version,
            hlc: synap_core::Hlc {
                physical_ms: block.header.hlc.physical_ms.saturating_add(1),
                logical: 0,
                node_id: 7,
            },
            author: None,
            is_tombstone: true,
        },
        payload: Vec::new(),
    };
    drop(view);
    engine
        .volume()
        .commit(
            MAIN_ROOT,
            None,
            synap_store::CommitBatch::of_blocks(vec![dead]),
        )
        .unwrap();
}

// ---- 旧版本实体的可写检查（T12） ------------------------------------------
//
// 字段仍兼容、但插件 `upgrade` 会拒绝的旧记录，不能被一次写悄悄写成新版；
// 只落后组件分区的记录同样受保护。写被拒绝时旧 head 原样保留。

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

/// v2 与 v1 字段兼容（`note` 还在、`extra` 可选），但 `upgrade` 会拒绝 `skip`。
const LEGACY_V2: &str = r#"
plugin "test.legacy" { api = 1 }
trait "test.legacy/Mark@1" {
  read = { note = "text" },
  write = { set_note = { args = { note = "text" } } },
}
schema "test.legacy/note@2" {
  fields = { note = "text", extra = "text?" },
  upgrade = function(r)
    if r.note == "skip" then return nil end
    return { note = r.note, extra = "upgraded" }
  end,
}
impl "test.legacy/Mark@1" {
  schema = "test.legacy/note@2",
  extract = function(r) return { note = r.note } end,
  set_note = function(r, a) r.note = a.note; return r end,
}
"#;

const LEGACY_COMP_V1: &str = r#"
plugin "test.comp" { api = 1 }
trait "test.comp/Named@1" {
  read = { name = "text" },
  write = { rename = { args = { name = "text" } } },
}
component "test.comp/Box@1" {
  fields = { name = "text" },
  impl = { "test.comp/Named@1" },
  construct = function(args) return { name = args.name } end,
}
schema "test.comp/item" {
  compose = { box = "test.comp/Box@1" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
impl "test.comp/Named@1" {
  schema = "test.comp/item@1",
  extract = function(r) return { name = r.name } end,
  rename = function(r, a) r.name = a.name; return r end,
}
"#;

/// 只改组件：Schema 定义不变，旧记录只落后组件分区。`upgrade` 拒绝 `skip`。
const LEGACY_COMP_V2: &str = r#"
plugin "test.comp" { api = 1 }
trait "test.comp/Named@1" {
  read = { name = "text" },
  write = { rename = { args = { name = "text" } } },
}
component "test.comp/Box@1" {
  fields = { name = "text", extra = "text?" },
  impl = { "test.comp/Named@1" },
  upgrade = function(r)
    if r.name == "skip" then return nil end
    return { name = r.name, extra = "upgraded" }
  end,
  construct = function(args) return { name = args.name } end,
}
schema "test.comp/item" {
  compose = { box = "test.comp/Box@1" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
impl "test.comp/Named@1" {
  schema = "test.comp/item@1",
  extract = function(r) return { name = r.name } end,
  rename = function(r, a) r.name = a.name; return r end,
}
"#;

/// 修好组件 `upgrade` 之后的源码：同一份旧记录这次能升上去。
const LEGACY_COMP_V3: &str = r#"
plugin "test.comp" { api = 1 }
trait "test.comp/Named@1" {
  read = { name = "text" },
  write = { rename = { args = { name = "text" } } },
}
component "test.comp/Box@1" {
  fields = { name = "text", extra = "text?" },
  impl = { "test.comp/Named@1" },
  upgrade = function(r)
    return { name = r.name, extra = "upgraded" }
  end,
  construct = function(args) return { name = args.name } end,
}
schema "test.comp/item" {
  compose = { box = "test.comp/Box@1" },
  args = { name = "text" },
  construct = function(args) return { name = args.name } end,
}
impl "test.comp/Named@1" {
  schema = "test.comp/item@1",
  extract = function(r) return { name = r.name } end,
  rename = function(r, a) r.name = a.name; return r end,
}
"#;

/// 从 head 沿父块走到创世块的块数。
fn head_chain(engine: &Engine, entity: synap_core::EntityId) -> Vec<synap_core::Block> {
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let mut out = Vec::new();
    let mut next = view.heads(&entity).expect("heads").into_iter().next();
    while let Some(hash) = next {
        let block = view.block(&hash).expect("read").expect("present");
        next = block.header.parents.first().copied();
        out.push(block);
    }
    out
}

#[test]
fn a_refused_upgrade_blocks_writes_on_main_and_in_a_draft() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V1.as_bytes()],
        7,
    )
    .expect("open v1");
    let note = name("test.legacy/note@1");
    let good = v1
        .create(&note, &map(&[("note", text("keep"))]))
        .expect("good");
    let bad = v1
        .create(&note, &map(&[("note", text("skip"))]))
        .expect("bad");
    let bad_head = head_block(&v1, bad);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v2 =
        Engine::open(volume, &[STDLIB.as_bytes(), LEGACY_V2.as_bytes()], 7).expect("open v2");
    // 开库迁移：字段兼容的记录能升；被 `upgrade` 拒绝的留在旧修订上。
    assert_eq!(
        v2.get_entity(good).expect("good reads")["fields"]["extra"],
        "upgraded"
    );

    let mark = trait_id("test.legacy/Mark@1");
    let write = || map(&[("note", text("changed"))]);
    let error = v2
        .write(bad, &mark, "set_note", &write())
        .expect_err("a stale record must not be written as the new version");
    assert!(
        matches!(error, synap_runtime::EngineError::MigrationRequired { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("migration"), "{error}");
    assert_eq!(
        head_block(&v2, bad).hash().unwrap(),
        bad_head.hash().unwrap(),
        "拒绝写时旧 head 不能动"
    );
    assert_eq!(
        v2.get_entity(bad).expect("still readable")["fields"]["note"],
        "skip"
    );

    // 草稿：同一条闸门，草稿根上的 head 也不动。
    let draft = v2.open_draft().expect("draft");
    let error = v2
        .write_in_draft(&draft, bad, &mark, "set_note", &write())
        .expect_err("a draft write must be refused too");
    assert!(
        matches!(error, synap_runtime::EngineError::MigrationRequired { .. }),
        "{error:?}"
    );
    let root = Volume::draft_root_name(&draft);
    let view = v2.volume().view(&root).expect("draft view");
    assert_eq!(
        view.heads(&bad).expect("heads"),
        vec![bad_head.hash().unwrap()]
    );
}

#[test]
fn a_replayed_write_cannot_upgrade_a_refused_record() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V1.as_bytes()],
        7,
    )
    .expect("open v1");
    let note = name("test.legacy/note@1");
    let bad = v1
        .create(&note, &map(&[("note", text("skip"))]))
        .expect("bad");
    let bad_head = head_block(&v1, bad);
    let mark = trait_id("test.legacy/Mark@1");
    let draft = v1.open_draft().expect("draft");
    // 旧定义下这次写是合法的；main 升到 v2 之后重放它才暴露问题。
    v1.write_in_draft(
        &draft,
        bad,
        &mark,
        "set_note",
        &map(&[("note", text("skip"))]),
    )
    .expect("write under v1");
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v2 =
        Engine::open(volume, &[STDLIB.as_bytes(), LEGACY_V2.as_bytes()], 7).expect("open v2");
    let error = v2
        .apply_draft(&draft, true)
        .expect_err("replay must not write the record as the new version");
    assert!(
        matches!(error, synap_runtime::EngineError::MigrationRequired { .. }),
        "{error:?}"
    );
    assert_eq!(
        head_block(&v2, bad).hash().unwrap(),
        bad_head.hash().unwrap(),
        "重放失败不碰 main"
    );
    assert_eq!(v2.list_drafts().expect("drafts"), vec![draft]);
}

#[test]
fn a_record_that_lags_only_on_its_component_partition_is_protected() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_COMP_V1.as_bytes()],
        7,
    )
    .expect("open v1");
    let item = name("test.comp/item@1");
    let bad = v1
        .create(&item, &map(&[("name", text("skip"))]))
        .expect("bad");
    let good = v1
        .create(&item, &map(&[("name", text("keep"))]))
        .expect("good");
    let bad_head = head_block(&v1, bad);
    drop(v1);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v2 =
        Engine::open(volume, &[STDLIB.as_bytes(), LEGACY_COMP_V2.as_bytes()], 7).expect("open v2");
    // 组件变了、Schema 没变：两条记录的 schema 修订相同，只有组件分区不同。
    assert_eq!(
        head_block(&v2, bad).header.schema_version,
        head_block(&v2, good).header.schema_version
    );
    assert_eq!(
        v2.get_entity(good).expect("good reads")["fields"]["extra"],
        "upgraded"
    );
    assert!(
        v2.get_entity(bad).expect("bad reads")["fields"]
            .get("extra")
            .is_none(),
        "被拒绝的记录仍停在旧分区"
    );

    let rename = || map(&[("name", text("changed"))]);
    let error = v2
        .write(bad, &trait_id("test.comp/Named@1"), "rename", &rename())
        .expect_err("a stale component partition must not be written as current");
    assert!(
        matches!(error, synap_runtime::EngineError::MigrationRequired { .. }),
        "{error:?}"
    );
    assert_eq!(
        head_block(&v2, bad).hash().unwrap(),
        bad_head.hash().unwrap()
    );
    // 重试入口同样只给原因，不写块。
    assert!(v2.migrate_entity(bad).is_err());
    assert_eq!(
        head_block(&v2, bad).hash().unwrap(),
        bad_head.hash().unwrap()
    );
    drop(v2);

    // 修好 `upgrade` 再开库：只迁移一次，之后的重试是空操作。
    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut v3 =
        Engine::open(volume, &[STDLIB.as_bytes(), LEGACY_COMP_V3.as_bytes()], 7).expect("open v3");
    assert_eq!(
        v3.get_entity(bad).expect("migrated")["fields"]["extra"],
        "upgraded"
    );
    let chain = head_chain(&v3, bad);
    assert_eq!(chain.len(), 2, "创世块 + 一条迁移块");
    // `head_chain` 从新到旧：第一条是迁移块，它的父块就是旧 head。
    assert_eq!(chain[0].header.parents, vec![bad_head.hash().unwrap()]);
    assert_eq!(v3.migrate_entity(bad).expect("already current"), None);
    assert_eq!(v3.migrate_entity(bad).expect("already current"), None);
    assert_eq!(head_chain(&v3, bad).len(), 2, "重试不能再迁移一次");
}

#[test]
fn a_call_on_a_stale_head_writes_the_same_migration_block_under_any_clock() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V1.as_bytes()],
        7,
    )
    .expect("open v1");
    let note = name("test.legacy/note@1");
    let entity = v1
        .create(&note, &map(&[("note", text("keep"))]))
        .expect("keep");
    let parent = head_block(&v1, entity);
    drop(v1);

    assert_eq!(
        call_on_copied_head(&parent, "left", 1),
        call_on_copied_head(&parent, "right", 99),
        "迁移块只由父块和目标定义决定，与本地时钟或节点无关"
    );
}

/// 在只装了 v2 的新库里直接放进旧 head，再调写方法：先补迁移块，再写。
/// 返回迁移块的哈希。
fn call_on_copied_head(parent: &synap_core::Block, note: &str, node: u32) -> synap_core::BlockHash {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V2.as_bytes()],
        node,
    )
    .expect("open v2");
    engine
        .volume()
        .commit(
            MAIN_ROOT,
            None,
            synap_store::CommitBatch::of_blocks(vec![parent.clone()]),
        )
        .expect("seed the old head");
    engine
        .write(
            parent.header.entity_id,
            &trait_id("test.legacy/Mark@1"),
            "set_note",
            &map(&[("note", text(note))]),
        )
        .expect("a compatible upgrade is applied before the call");
    let view = engine.volume().view(MAIN_ROOT).expect("view");
    let heads = view.heads(&parent.header.entity_id).expect("heads");
    assert_eq!(heads.len(), 1);
    let head = view.block(&heads[0]).expect("block").expect("present");
    assert_eq!(head.header.parents.len(), 1);
    let migration = view
        .block(&head.header.parents[0])
        .expect("block")
        .expect("present");
    assert_eq!(migration.header.parents, vec![parent.hash().unwrap()]);
    head.header.parents[0]
}

#[test]
fn migrate_entity_retries_a_stale_head_and_only_migrates_once() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut v1 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V1.as_bytes()],
        7,
    )
    .expect("open v1");
    let note = name("test.legacy/note@1");
    let entity = v1
        .create(&note, &map(&[("note", text("keep"))]))
        .expect("keep");
    let parent = head_block(&v1, entity);
    drop(v1);

    // 只装了 v2 的新库里直接放进旧 head：重试入口把它显式迁移一次。
    let file2 = TempFile::new();
    let created = Volume::create(&file2.path, MasterCustody::Embedded).expect("create");
    let mut v2 = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), LEGACY_V2.as_bytes()],
        7,
    )
    .expect("open v2");
    v2.volume()
        .commit(
            MAIN_ROOT,
            None,
            synap_store::CommitBatch::of_blocks(vec![parent.clone()]),
        )
        .expect("seed the old head");
    let migrated = v2
        .migrate_entity(entity)
        .expect("the retry succeeds")
        .expect("the head was stale");
    assert_eq!(
        migrated,
        call_on_copied_head(&parent, "left", 1),
        "重试入口写出的迁移块与写路径补的迁移块一致"
    );
    assert_eq!(
        v2.get_entity(entity).expect("migrated")["fields"]["extra"],
        "upgraded"
    );
    assert_eq!(head_chain(&v2, entity).len(), 2);
    assert_eq!(v2.migrate_entity(entity).expect("already current"), None);
    assert_eq!(head_chain(&v2, entity).len(), 2, "重复重试不能再迁移一次");
}

const PROVIDER: &str = r#"
plugin "zzz.provider" { api = 1 }

trait "zzz.provider/Labeled@1" {
  read = { label = "text" },
  write = { set_label = { args = { label = "text" } } },
}

component "zzz.provider/Label@1" {
  fields = { label = "text" },
  impl = { "zzz.provider/Labeled@1" },
  construct = function(a) return { label = a.label } end,
}

schema "zzz.provider/box" {
  compose = { label = "zzz.provider/Label@1" },
  args = { label = "text" },
  construct = function(a) return { label = a.label } end,
}

impl "zzz.provider/Labeled@1" {
  schema = "zzz.provider/box@1",
  extract = function(r) return { label = r.label } end,
  set_label = function(r, a) r.label = a.label; return r end,
}

projection "zzz.provider/boxes" {
  from = "zzz.provider/Labeled@1",
  map = function(t) return { t.Labeled.label }, { id = t.id, label = t.Labeled.label } end,
  index = true,
}
"#;

const CONSUMER: &str = r#"
plugin "aaa.consumer" { api = 1 }

schema "aaa.consumer/card" {
  compose = { label = "zzz.provider/Label@1" },
  fields = { note = "text" },
  args = { label = "text", note = "text?" },
  construct = function(a) return { label = a.label, note = a.note or "" } end,
}

impl "zzz.provider/Labeled@1" {
  schema = "aaa.consumer/card@1",
  extract = function(r) return { label = r.label } end,
  set_label = function(r, a) r.label = a.label; return r end,
}

projection "aaa.consumer/cards" {
  from = "zzz.provider/Labeled@1",
  map = function(t)
    local label = t.Labeled and t.Labeled.label or ""
    local note = t.Card and t.Card.note or ""
    return { label }, { id = t.id, label = label, note = note }
  end,
  index = true,
}
"#;

fn main_defs(engine: &Engine) -> Vec<(Vec<u8>, synap_core::BlockHash)> {
    engine
        .volume()
        .view(MAIN_ROOT)
        .expect("view")
        .defs()
        .expect("defs")
}

/// 收件箱是一个候选集：文件顺序（aaa 在 zzz 前）不是依赖顺序，结果与顺序无关。
#[test]
fn inbox_install_order_does_not_change_the_definition_set() {
    let forward_file = TempFile::new();
    let forward = Volume::create(&forward_file.path, MasterCustody::Embedded).expect("create");
    let forward = Engine::open(
        forward.volume,
        &[STDLIB.as_bytes(), PROVIDER.as_bytes(), CONSUMER.as_bytes()],
        7,
    )
    .expect("open forward");
    assert!(
        forward.plugin_version("zzz.provider").is_some(),
        "{:?}",
        forward.issues()
    );
    assert!(
        forward.plugin_version("aaa.consumer").is_some(),
        "{:?}",
        forward.issues()
    );

    let backward_file = TempFile::new();
    let backward = Volume::create(&backward_file.path, MasterCustody::Embedded).expect("create");
    let backward = Engine::open(
        backward.volume,
        &[STDLIB.as_bytes(), CONSUMER.as_bytes(), PROVIDER.as_bytes()],
        7,
    )
    .expect("open backward");
    assert!(
        backward.plugin_version("zzz.provider").is_some(),
        "{:?}",
        backward.issues()
    );
    assert!(
        backward.plugin_version("aaa.consumer").is_some(),
        "{:?}",
        backward.issues()
    );
    assert_eq!(
        main_defs(&forward),
        main_defs(&backward),
        "the definition set must not depend on inbox order"
    );
}

/// 逆序安装后移除收件箱重开：跨插件 impl、组件、投影都留在库里，读写照常。
#[test]
fn inbox_plugins_survive_reopening_without_the_inbox() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), CONSUMER.as_bytes(), PROVIDER.as_bytes()],
        7,
    )
    .expect("open");
    assert!(engine.issues().is_empty(), "{:?}", engine.issues());

    let box_args = map(&[("label", text("provider box"))]);
    let card_args = map(&[("label", text("consumer card")), ("note", text("hello"))]);
    let provider_box = engine
        .create(&name("zzz.provider/box@1"), &box_args)
        .expect("provider entity");
    let card = engine
        .create(&name("aaa.consumer/card@1"), &card_args)
        .expect("consumer entity");
    assert_eq!(
        engine.get_entity(card).expect("card")["fields"]["note"],
        "hello"
    );

    let boxes = engine
        .projection_namespace("zzz.provider/boxes")
        .expect("provider projection");
    let cards = engine
        .projection_namespace("aaa.consumer/cards")
        .expect("consumer projection");
    assert_eq!(rows(&engine, &boxes).len(), 2);
    assert_eq!(rows(&engine, &cards).len(), 2);
    drop(engine);

    // 收件箱移除（只剩 std）：定义从 defs 读回，两个插件都还在，写方法照常工作。
    let mut engine = reopen(&file.path, &[STDLIB]);
    assert!(
        engine.plugin_version("zzz.provider").is_some(),
        "{:?}",
        engine.issues()
    );
    assert!(
        engine.plugin_version("aaa.consumer").is_some(),
        "{:?}",
        engine.issues()
    );
    assert_eq!(
        engine.get_entity(provider_box).expect("box")["fields"]["label"],
        "provider box"
    );
    assert_eq!(
        engine.get_entity(card).expect("card")["fields"]["label"],
        "consumer card"
    );

    let labeled = trait_id("zzz.provider/Labeled@1");
    engine
        .write(
            card,
            &labeled,
            "set_label",
            &map(&[("label", text("relabelled"))]),
        )
        .expect("cross-plugin write method");
    assert_eq!(
        engine.get_entity(card).expect("card")["fields"]["label"],
        "relabelled"
    );
    let cards = engine
        .projection_namespace("aaa.consumer/cards")
        .expect("consumer projection");
    assert_eq!(rows(&engine, &cards).len(), 2);
    // 新实体也能建：定义与旧数据一起可用。
    engine
        .create(&name("aaa.consumer/card@1"), &card_args)
        .expect("new consumer entity");
}

const ORPHAN: &str = r#"
plugin "mmm.orphan" { api = 1 }
trait "mmm.orphan/HasLabel@1" { read = { label = "text" } }
schema "mmm.orphan/item" {
  compose = { label = "zzz.provider/Label@1" },
  fields = { note = "text" },
  args = { label = "text" },
  construct = function(a) return { label = a.label, note = "" } end,
}
"#;

const DEPENDENT: &str = r#"
plugin "nnn.dependent" { api = 1 }
projection "nnn.dependent/labels" {
  from = "mmm.orphan/HasLabel@1",
  map = function(t) return { t.HasLabel.label }, { id = t.id } end,
  index = true,
}
"#;

/// 缺依赖只停用相关插件（包括依赖它的那层），无关插件照常安装与读写。
#[test]
fn a_missing_dependency_disables_only_its_own_plugin() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(
        created.volume,
        &[
            STDLIB.as_bytes(),
            TODO.as_bytes(),
            ORPHAN.as_bytes(),
            DEPENDENT.as_bytes(),
        ],
        7,
    )
    .expect("open");
    assert!(
        engine.plugin_version("vilinko.todo").is_some(),
        "{:?}",
        engine.issues()
    );
    assert!(engine.plugin_version("mmm.orphan").is_none());
    assert!(engine.plugin_version("nnn.dependent").is_none());
    assert!(
        engine
            .issues()
            .iter()
            .any(|issue| issue.subject == "plugin mmm.orphan"
                && issue.message.contains("missing dependency")
                && issue.message.contains("zzz.provider/Label@1")),
        "{:?}",
        engine.issues()
    );
    assert!(
        engine
            .issues()
            .iter()
            .any(|issue| issue.subject == "plugin nnn.dependent"
                && issue
                    .message
                    .contains("depends on disabled plugin `mmm.orphan`")),
        "{:?}",
        engine.issues()
    );
    engine
        .create(&name("vilinko.todo/item@1"), &args("无关插件", 1, "open"))
        .expect("unrelated plugin still works");
    let error = engine
        .create(&name("mmm.orphan/item@1"), &map(&[("label", text("x"))]))
        .expect_err("the orphan schema must not be installed");
    assert!(error.to_string().contains("mmm.orphan/item@1"), "{error}");
}

const PING: &str = r#"
plugin "test.ping" { api = 1 }
trait "test.ping/Mark@1" { read = { name = "text" } }
schema "test.ping/item" {
  compose = { base = "test.pong/Base@1" },
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(a) return { name = a.name } end,
}
"#;

const PONG: &str = r#"
plugin "test.pong" { api = 1 }
component "test.pong/Base@1" {
  fields = { extra = "text" },
  impl = { "test.ping/Mark@1" },
  construct = function(a) return { extra = "" } end,
}
"#;

/// 互相依赖的插件一起停用并报环，无关插件不受影响。
#[test]
fn a_dependency_cycle_disables_only_the_plugins_in_it() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(
        created.volume,
        &[
            STDLIB.as_bytes(),
            TODO.as_bytes(),
            PING.as_bytes(),
            PONG.as_bytes(),
        ],
        7,
    )
    .expect("open");
    assert!(
        engine.plugin_version("vilinko.todo").is_some(),
        "{:?}",
        engine.issues()
    );
    assert!(engine.plugin_version("test.ping").is_none());
    assert!(engine.plugin_version("test.pong").is_none());
    let cycle: Vec<_> = engine
        .issues()
        .into_iter()
        .filter(|issue| issue.message.contains("dependency cycle"))
        .collect();
    assert_eq!(cycle.len(), 2, "{cycle:?}");
    engine
        .create(&name("vilinko.todo/item@1"), &args("仍然可用", 1, "open"))
        .expect("unrelated plugin still works");
}

const BAD_UPGRADE_V1: &str = r#"
plugin "test.upgrade" { api = 1 }
schema "test.upgrade/item" {
  fields = { name = "text" },
  args = { name = "text" },
  construct = function(a) return { name = a.name } end,
}
"#;

const BAD_UPGRADE_V2: &str = r#"
plugin "test.upgrade" { api = 1 }
schema "test.upgrade/item" {
  fields = { title = "text" },
  args = { title = "text" },
  construct = function(a) return { title = a.title } end,
}
"#;

/// 坏升级被拒绝：已生效的旧版本定义、已有实体与写路径都不被替换。
#[test]
fn a_bad_upgrade_from_the_inbox_keeps_the_installed_version() {
    let file = TempFile::new();
    let created = Volume::create(&file.path, MasterCustody::Embedded).expect("create");
    let mut engine = Engine::open(
        created.volume,
        &[STDLIB.as_bytes(), BAD_UPGRADE_V1.as_bytes()],
        7,
    )
    .expect("open v1");
    let id = engine
        .create(
            &name("test.upgrade/item@1"),
            &map(&[("name", text("keep"))]),
        )
        .expect("create");
    let version = engine.plugin_version("test.upgrade").expect("v1");
    drop(engine);

    let volume = Volume::open(&file.path, None).expect("reopen");
    let mut engine = Engine::open(volume, &[STDLIB.as_bytes(), BAD_UPGRADE_V2.as_bytes()], 7)
        .expect("the vault still opens");
    assert_eq!(engine.plugin_version("test.upgrade"), Some(version));
    assert!(
        engine
            .issues()
            .iter()
            .any(|issue| issue.subject == "plugin test.upgrade"
                && issue.message.contains("incompatible change")),
        "{:?}",
        engine.issues()
    );
    assert_eq!(
        engine.get_entity(id).expect("entity")["fields"]["name"],
        "keep"
    );
    engine
        .create(
            &name("test.upgrade/item@1"),
            &map(&[("name", text("still v1"))]),
        )
        .expect("the v1 definition still writes");
    drop(engine);

    let bare = reopen(&file.path, &[STDLIB]);
    assert_eq!(bare.plugin_version("test.upgrade"), Some(version));
    assert_eq!(
        bare.get_entity(id).expect("entity")["fields"]["name"],
        "keep"
    );
}
