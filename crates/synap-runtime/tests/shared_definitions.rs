//! 几个根共用一份已加载的定义时，读写和投影与各自现建一份时相同。

use std::path::{Path, PathBuf};

use synap_core::{Block, BlockHash, CanonicalValue, EntityId, Hlc, SyncId};
use synap_runtime::{DraftApply, Engine, VersionedName};
use synap_store::{CommitBatch, KeyWindow, MasterCustody, ScanDir, Volume, MAIN_ROOT};

const STDLIB: &str = include_str!("../stdlib/std.lua");
const MEMO: &str = r#"
plugin "test.memo" { api = 1 }
trait "test.memo/Noted@1" { read = { note = "text" }, doc = "有备注" }
schema "test.memo/note" {
  fields = { note = "text" },
  args = { note = "text" },
  construct = function(a) return { note = a.note } end,
  doc = "备注",
}
impl "test.memo/Noted@1" {
  schema = "test.memo/note@1",
  extract = function(r) return { note = r.note } end,
}
projection "test.memo/all" {
  from = "test.memo/Noted@1",
  map = function(t) return { t.Noted.note }, { note = t.Noted.note } end,
  index = true,
}
"#;
/// 只改了投影，Schema 还是同一个修订。
const MEMO_EDITED: &str = r#"
plugin "test.memo" { api = 1 }
trait "test.memo/Noted@1" { read = { note = "text" }, doc = "有备注" }
schema "test.memo/note" {
  fields = { note = "text" },
  args = { note = "text" },
  construct = function(a) return { note = a.note } end,
  doc = "备注",
}
impl "test.memo/Noted@1" {
  schema = "test.memo/note@1",
  extract = function(r) return { note = r.note } end,
}
projection "test.memo/all" {
  from = "test.memo/Noted@1",
  map = function(t) return { t.Noted.note }, { note = "改：" .. t.Noted.note } end,
  index = true,
}
"#;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("synap-shared-defs-{}", EntityId::new()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn volume(&self, name: &str) -> synap_store::CreatedVolume {
        Volume::create(&self.0.join(name), MasterCustody::Embedded).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(volume: Volume, memo: &str) -> Engine {
    let engine = Engine::open(volume, &[STDLIB.as_bytes(), memo.as_bytes()], 1).unwrap();
    assert_eq!(engine.issues(), vec![]);
    engine
}

fn reopen(path: &Path) -> Engine {
    Engine::open(Volume::open(path, None).unwrap(), &[], 1).unwrap()
}

fn args(note: &str) -> CanonicalValue {
    CanonicalValue::Map([("note".to_owned(), CanonicalValue::String(note.to_owned()))].into())
}

fn schema() -> VersionedName {
    VersionedName::parse("test.memo/note@1").unwrap()
}

fn notes(engine: &Engine, root: &str) -> Vec<String> {
    let namespace = engine
        .projection_namespace_at(root, "test.memo/all")
        .expect("projection");
    let rows = engine
        .volume()
        .view(root)
        .unwrap()
        .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 64)
        .unwrap();
    let mut found: Vec<String> = rows
        .rows
        .iter()
        .map(|row| match CanonicalValue::decode(&row.value).unwrap() {
            CanonicalValue::Map(cover) => match &cover["note"] {
                CanonicalValue::String(note) => note.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        })
        .collect();
    found.sort();
    found
}

/// 增量算出来的行和整棵重建的行必须一样。
fn assert_same_as_rebuilt(engine: &Engine, root: &str, expected: &[&str]) {
    assert_eq!(notes(engine, root), expected, "增量结果");
    engine.rebuild_projections(root).unwrap();
    assert_eq!(notes(engine, root), expected, "重建结果");
}

fn apply(engine: &mut Engine, draft: &str) {
    assert_eq!(
        engine.apply_draft(draft, false).unwrap(),
        DraftApply::Applied
    );
}

/// 对端写在本机没有的 Schema 修订上的一条数据，以帧的形式交过来。
fn foreign_frames(peer: &Engine, like: EntityId, note: &str) -> Vec<(SyncId, Vec<u8>)> {
    let view = peer.volume().view(MAIN_ROOT).unwrap();
    let head = view.heads(&like).unwrap()[0];
    let mut block: Block = view.block(&head).unwrap().unwrap();
    drop(view);
    let CanonicalValue::Map(mut parts) = CanonicalValue::decode(&block.payload).unwrap() else {
        panic!("payload is a map");
    };
    for part in parts.values_mut() {
        if let CanonicalValue::Map(fields) = part {
            if fields.contains_key("note") {
                fields.insert("note".to_owned(), CanonicalValue::String(note.to_owned()));
            }
        }
    }
    block.payload = CanonicalValue::Map(parts).encode();
    block.header.entity_id = EntityId::new();
    block.header.schema_version = BlockHash::from_bytes([7; 32]);
    block.header.hlc = Hlc {
        physical_ms: block.header.hlc.physical_ms + 1,
        ..block.header.hlc
    };
    let before = peer.volume().blockset_ids().unwrap();
    peer.volume()
        .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block]))
        .unwrap();
    let fresh: Vec<SyncId> = peer
        .volume()
        .blockset_ids()
        .unwrap()
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(fresh.len(), 1);
    peer.volume().sync_frames(&fresh).unwrap()
}

/// 两个能互相读帧的引擎，各写了一条。
fn pair(dir: &Dir, peer_memo: &str) -> (Engine, Engine, EntityId) {
    let (mut left, mut right) = (dir.volume("left"), dir.volume("right"));
    let key = left
        .volume
        .export_content_key(&right.volume.device_id())
        .unwrap();
    right
        .volume
        .install_content_key(&right.master, &left.volume.device_id(), &key)
        .unwrap();
    let key = right
        .volume
        .export_content_key(&left.volume.device_id())
        .unwrap();
    left.volume
        .install_content_key(&left.master, &right.volume.device_id(), &key)
        .unwrap();
    let mut local = open(left.volume, MEMO);
    let mut peer = open(right.volume, peer_memo);
    local.create(&schema(), &args("本机")).unwrap();
    let theirs = peer.create(&schema(), &args("对端")).unwrap();
    (local, peer, theirs)
}

#[test]
fn a_draft_on_mains_definitions_projects_like_a_rebuild_and_survives_apply() {
    let dir = Dir::new();
    let path = dir.0.join("one");
    let mut engine = open(dir.volume("one").volume, MEMO);
    engine.create(&schema(), &args("甲")).unwrap();

    let draft = engine.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    engine
        .create_in_draft(&draft, &schema(), &args("乙"))
        .unwrap();
    // main 在草稿打开后继续写，两边共用同一套解释器也互不看见。
    engine.create(&schema(), &args("丙")).unwrap();
    assert_same_as_rebuilt(&engine, &root, &["乙", "甲"]);
    assert_same_as_rebuilt(&engine, MAIN_ROOT, &["丙", "甲"]);

    assert_eq!(
        engine.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    engine.create(&schema(), &args("丁")).unwrap();
    assert_same_as_rebuilt(&engine, MAIN_ROOT, &["丁", "丙", "乙", "甲"]);
    drop(engine);
    assert_eq!(notes(&reopen(&path), MAIN_ROOT), ["丁", "丙", "乙", "甲"]);
}

#[test]
fn two_drafts_with_different_definitions_never_share_a_projection() {
    let dir = Dir::new();
    let mut engine = open(dir.volume("one").volume, MEMO);
    engine.create(&schema(), &args("甲")).unwrap();

    let plain = engine.open_draft().unwrap();
    let edited = engine.open_draft().unwrap();
    engine
        .stage_plugin(&edited, MEMO_EDITED.as_bytes())
        .unwrap();
    for step in ["乙", "丙"] {
        // 交替写，最近一套定义来回换。
        engine
            .create_in_draft(&plain, &schema(), &args(step))
            .unwrap();
        engine
            .create_in_draft(&edited, &schema(), &args(step))
            .unwrap();
    }
    let (plain_root, edited_root) = (
        Volume::draft_root_name(&plain),
        Volume::draft_root_name(&edited),
    );
    assert_same_as_rebuilt(&engine, &plain_root, &["丙", "乙", "甲"]);
    assert_same_as_rebuilt(&engine, &edited_root, &["改：丙", "改：乙", "改：甲"]);

    // 丢掉一份草稿不影响另一份；应用以后 main 换成新定义。
    engine.discard_draft(&plain).unwrap();
    engine
        .create_in_draft(&edited, &schema(), &args("丁"))
        .unwrap();
    apply(&mut engine, &edited);
    engine.create(&schema(), &args("戊")).unwrap();
    assert_same_as_rebuilt(
        &engine,
        MAIN_ROOT,
        &["改：丁", "改：丙", "改：乙", "改：戊", "改：甲"],
    );
}

#[test]
fn a_revision_first_seen_through_sync_is_settled_by_the_next_apply() {
    let dir = Dir::new();
    let (mut local, peer, theirs) = pair(&dir, MEMO);
    local
        .ingest_sync_frames(&foreign_frames(&peer, theirs, "旧修订"))
        .unwrap();
    // 只来了数据，没有定义：main 暂时认不出，不猜。
    assert_eq!(notes(&local, MAIN_ROOT), ["本机"]);

    // 草稿的定义没变，应用时也要把头上的新修订认下来。
    let watch = local
        .volume()
        .watch(
            local.projection_namespace("test.memo/all").unwrap(),
            KeyWindow::All,
        )
        .unwrap();
    let draft = local.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    assert_eq!(notes(&local, &root), ["旧修订", "本机"]);
    local
        .create_in_draft(&draft, &schema(), &args("临时"))
        .unwrap();
    local.undo_draft(&draft, 1).unwrap();
    assert_eq!(notes(&local, &root), ["旧修订", "本机"]);
    local
        .create_in_draft(&draft, &schema(), &args("草稿"))
        .unwrap();
    assert_eq!(notes(&local, &root), ["旧修订", "本机", "草稿"]);
    assert_eq!(notes(&local, MAIN_ROOT), ["本机"]);
    assert!(watch.try_recv().is_none());
    apply(&mut local, &draft);
    assert_eq!(notes(&local, MAIN_ROOT), ["旧修订", "本机", "草稿"]);
    assert_eq!(watch.try_recv().unwrap().changes.len(), 2);
    assert!(watch.try_recv().is_none(), "补算和草稿要一起发布");
    local.create(&schema(), &args("之后")).unwrap();
    assert_same_as_rebuilt(&local, MAIN_ROOT, &["之后", "旧修订", "本机", "草稿"]);
    let settled = local.volume().root(MAIN_ROOT).unwrap();
    drop(local);
    let reopened = reopen(&dir.0.join("left"));
    assert_eq!(reopened.volume().root(MAIN_ROOT).unwrap(), settled);
    assert_same_as_rebuilt(&reopened, MAIN_ROOT, &["之后", "旧修订", "本机", "草稿"]);
}

#[test]
fn undo_uses_the_drafts_own_revision_state_after_another_draft_settles_main() {
    let dir = Dir::new();
    let (mut local, peer, theirs) = pair(&dir, MEMO);
    local
        .ingest_sync_frames(&foreign_frames(&peer, theirs, "旧修订"))
        .unwrap();
    let draft = local.open_draft().unwrap();
    let root = Volume::draft_root_name(&draft);
    local.note_query(&draft, "test.memo/all").unwrap();
    local
        .create_in_draft(&draft, &schema(), &args("临时"))
        .unwrap();
    let other = local.open_draft().unwrap();
    local
        .create_in_draft(&other, &schema(), &args("新主库"))
        .unwrap();
    apply(&mut local, &other);
    local.undo_draft(&draft, 1).unwrap();
    assert_same_as_rebuilt(&local, &root, &["旧修订", "本机"]);
    assert_eq!(notes(&local, MAIN_ROOT), ["新主库", "旧修订", "本机"]);
}

#[test]
fn a_replay_includes_newly_recognized_heads_without_an_extra_write() {
    let dir = Dir::new();
    let (mut local, peer, theirs) = pair(&dir, MEMO);
    let draft = local.open_draft().unwrap();
    local
        .create_in_draft(&draft, &schema(), &args("草稿"))
        .unwrap();
    local
        .ingest_sync_frames(&foreign_frames(&peer, theirs, "旧修订"))
        .unwrap();
    assert_eq!(
        local.apply_draft(&draft, true).unwrap(),
        DraftApply::Applied
    );
    assert_same_as_rebuilt(&local, MAIN_ROOT, &["旧修订", "本机", "草稿"]);
}

#[test]
fn reopening_recovers_a_revision_without_its_definition_block() {
    let dir = Dir::new();
    let (mut local, peer, theirs) = pair(&dir, MEMO);
    local
        .ingest_sync_frames(&foreign_frames(&peer, theirs, "旧修订"))
        .unwrap();
    drop(local);
    let reopened = reopen(&dir.0.join("left"));
    assert_same_as_rebuilt(&reopened, MAIN_ROOT, &["旧修订", "本机"]);
}

#[test]
fn a_later_definition_batch_repairs_an_unchanged_index_in_the_same_commit() {
    let dir = Dir::new();
    let (mut local, peer, theirs) = pair(&dir, MEMO);
    local
        .ingest_sync_frames(&foreign_frames(&peer, theirs, "旧修订"))
        .unwrap();
    let ns = local.projection_namespace("test.memo/all").unwrap();
    let watch = local.volume().watch(ns.clone(), KeyWindow::All).unwrap();
    let plugin = br#"plugin "test.other" { api = 1 }
        schema "test.other/item" { fields = { title = "text" } }"#;
    local.install_plugin_on(MAIN_ROOT, plugin).unwrap();
    assert_eq!(local.projection_namespace("test.memo/all"), Some(ns));
    assert_eq!(watch.try_recv().unwrap().changes.len(), 1);
    assert!(watch.try_recv().is_none());
    assert_same_as_rebuilt(&local, MAIN_ROOT, &["旧修订", "本机"]);
}

#[test]
fn definitions_and_old_data_in_one_sync_batch_project_like_a_rebuild() {
    let dir = Dir::new();
    let (mut local, peer, theirs) = pair(&dir, MEMO_EDITED);
    let mut frames = peer
        .volume()
        .sync_frames(&peer.volume().blockset_ids().unwrap())
        .unwrap();
    frames.extend(foreign_frames(&peer, theirs, "旧修订"));
    local.ingest_sync_frames(&frames).unwrap();
    assert_same_as_rebuilt(&local, MAIN_ROOT, &["改：对端", "改：旧修订", "改：本机"]);
}
