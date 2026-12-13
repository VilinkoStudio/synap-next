//! `synap-node gc` is an offline, exclusive maintenance command. These tests
//! cover the report-only default, lock/creation guards, protected vaults, and
//! that compaction keeps the root and data while shrinking a fragmented file.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use synap_core::{Block, BlockHash, BlockHeader, EntityId, Hlc, SchemaId};
use synap_store::{CommitBatch, MasterCustody, Volume, MAIN_ROOT};

const NODE: &str = env!("CARGO_BIN_EXE_synap-node");

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "synap-gc-cli-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn volume_path(dir: &Path) -> PathBuf {
    dir.join("volume")
}

fn create_volume(dir: &Path) -> Volume {
    Volume::create(&volume_path(dir), MasterCustody::Embedded)
        .unwrap()
        .volume
}

fn block(payload: Vec<u8>) -> Block {
    Block {
        header: BlockHeader {
            entity_id: EntityId::new(),
            parents: Vec::new(),
            schema_id: SchemaId::parse("notes/item").unwrap(),
            schema_version: BlockHash::ZERO,
            hlc: Hlc {
                physical_ms: 1,
                logical: 0,
                node_id: 1,
            },
            author: None,
            is_tombstone: false,
        },
        payload,
    }
}

fn run_gc(dir: &Path, extra: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(NODE);
    command
        .arg("gc")
        .arg("--data-dir")
        .arg(dir)
        .args(extra)
        .env_remove("SYNAP_NODE_MASTER_KEY");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn successful(output: Output) -> Value {
    assert!(
        output.status.success(),
        "gc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn default_report_is_json_only_and_preserves_the_live_root() {
    let dir = TempDir::new("report");
    let volume = create_volume(&dir.path);
    let block = block(vec![7; 64]);
    let hash = block.hash().unwrap();
    volume
        .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block]))
        .unwrap();
    let root = volume.root(MAIN_ROOT).unwrap().expect("main root");
    drop(volume);

    let output = run_gc(&dir.path, &[], &[]);
    assert!(
        output.stderr.is_empty(),
        "default gc wrote to stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body = successful(output);
    assert!(body.is_object(), "expected a SpaceUsage object: {body}");
    assert!(body["volume_bytes"].as_u64().unwrap() > 0, "{body}");
    assert!(body.get("gc").is_none(), "default must not collect: {body}");
    assert!(body.get("compacted").is_none(), "{body}");

    // The key is only parsed for protected vaults; an embedded vault ignores it.
    successful(run_gc(
        &dir.path,
        &[],
        &[("SYNAP_NODE_MASTER_KEY", "not-hex")],
    ));

    let reopened = Volume::open(&volume_path(&dir.path), None).unwrap();
    assert_eq!(reopened.root(MAIN_ROOT).unwrap(), Some(root));
    let view = reopened.view(MAIN_ROOT).unwrap();
    assert_eq!(view.block(&hash).unwrap().unwrap().hash().unwrap(), hash);
}

#[test]
fn collect_reports_the_gc_and_both_space_samples() {
    let dir = TempDir::new("collect");
    let volume = create_volume(&dir.path);
    let main = block(vec![3; 32]);
    let main_hash = main.hash().unwrap();
    volume
        .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![main]))
        .unwrap();
    let root = volume.root(MAIN_ROOT).unwrap().expect("main root");
    let draft = volume.open_draft(1).unwrap();
    let draft_root = Volume::draft_root_name(&draft);
    for byte in 0..3u8 {
        volume
            .commit(
                &draft_root,
                None,
                CommitBatch::of_blocks(vec![block(vec![byte; 1024])]),
            )
            .unwrap();
    }
    volume.discard_draft(&draft).unwrap();
    drop(volume);

    let body = successful(run_gc(&dir.path, &["--collect"], &[]));
    assert!(body["before"].is_object(), "{body}");
    assert!(body["after"].is_object(), "{body}");
    assert_eq!(body["gc"]["blocks_removed"].as_u64().unwrap(), 3, "{body}");
    assert!(body.get("compacted").is_none(), "{body}");

    let reopened = Volume::open(&volume_path(&dir.path), None).unwrap();
    assert_eq!(reopened.root(MAIN_ROOT).unwrap(), Some(root));
    assert_eq!(
        reopened
            .view(MAIN_ROOT)
            .unwrap()
            .block(&main_hash)
            .unwrap()
            .unwrap()
            .hash()
            .unwrap(),
        main_hash
    );
}

#[test]
fn missing_and_locked_vaults_are_refused_without_creating_files() {
    let missing = TempDir::new("missing");
    let output = run_gc(&missing.path, &[], &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no volume"));
    assert!(!volume_path(&missing.path).exists());
    assert!(!missing.path.join("volume.lock").exists());

    let dir = TempDir::new("locked");
    let volume = create_volume(&dir.path);
    let output = run_gc(&dir.path, &[], &[]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("locked"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The in-process holder still owns a usable volume after the refusal.
    assert!(volume.root(MAIN_ROOT).unwrap().is_none());
}

#[test]
fn protected_vault_needs_a_key_and_never_echoes_it() {
    let dir = TempDir::new("protected");
    let created = Volume::create(&volume_path(&dir.path), MasterCustody::External).unwrap();
    let key = synap_store::recovery::encode_hex(created.master.as_bytes());
    drop(created.volume);

    // Raw key material is only accepted through the environment, never argv.
    let output = run_gc(&dir.path, &["--master-key", &key], &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--master-key"), "{stderr}");
    assert!(!stderr.contains(&key), "master key leaked: {stderr}");

    let output = run_gc(&dir.path, &[], &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("protected"), "{stderr}");
    assert!(!stderr.contains(&key), "master key leaked: {stderr}");

    let output = run_gc(&dir.path, &[], &[("SYNAP_NODE_MASTER_KEY", &key)]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(&key), "master key leaked: {stderr}");
    let body = successful(output);
    assert!(body.is_object(), "{body}");
}

#[test]
fn collect_and_compact_shrink_a_fragmented_file_and_keep_data() {
    let dir = TempDir::new("compact");
    let volume = create_volume(&dir.path);
    let main = block(vec![1; 32]);
    let main_hash = main.hash().unwrap();
    volume
        .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![main]))
        .unwrap();
    let root = volume.root(MAIN_ROOT).unwrap().expect("main root");

    // A discarded draft leaves a large, unreferenced set of blocks and nodes.
    let draft = volume.open_draft(1).unwrap();
    let draft_root = Volume::draft_root_name(&draft);
    for byte in 0..160u8 {
        let block = block(vec![byte; 2048]);
        volume
            .commit(&draft_root, None, CommitBatch::of_blocks(vec![block]))
            .unwrap();
    }
    volume.discard_draft(&draft).unwrap();
    drop(volume);

    let bytes_before = fs::metadata(volume_path(&dir.path)).unwrap().len();
    let output = run_gc(&dir.path, &["--collect", "--compact"], &[]);
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body = successful(output);
    assert!(
        body["before"]["volume_bytes"].as_u64().unwrap() > 0,
        "{body}"
    );
    assert!(body["gc"]["blocks_removed"].as_u64().unwrap() > 0, "{body}");
    assert!(body["compacted"].is_boolean(), "{body}");
    let reported_before = body["before"]["volume_bytes"].as_u64().unwrap();
    let reported_after = body["after"]["volume_bytes"].as_u64().unwrap();
    assert!(reported_after < reported_before, "{body}");

    let bytes_after = fs::metadata(volume_path(&dir.path)).unwrap().len();
    assert!(
        bytes_after < bytes_before,
        "expected compaction to shrink {bytes_before} bytes, got {bytes_after}"
    );

    let reopened = Volume::open(&volume_path(&dir.path), None).unwrap();
    assert_eq!(reopened.root(MAIN_ROOT).unwrap(), Some(root));
    let view = reopened.view(MAIN_ROOT).unwrap();
    assert_eq!(
        view.block(&main_hash).unwrap().unwrap().hash().unwrap(),
        main_hash
    );
    assert_eq!(view.entities().unwrap().len(), 1);
    assert!(reopened
        .root(&Volume::draft_root_name(&draft))
        .unwrap()
        .is_none());
}
