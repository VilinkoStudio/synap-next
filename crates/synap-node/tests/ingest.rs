//! Public CLI regression: lossless ZIP/JSON ingest, draft preview, and stable editions.

use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

const NODE: &str = env!("CARGO_BIN_EXE_synap-node");
const PARENT: &str = "20240301010000-abcdefg";
const LEAF: &str = "20240302010000-hijklmn";
const BLOCK: &str = "20240302010100-opqrstu";

struct Server {
    dir: tempfile::TempDir,
    vault: PathBuf,
    url: String,
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start() -> Self {
        let dir = tempfile::TempDir::new().unwrap();
        let vault = dir.path().join("vault");
        let mut child = Command::new(NODE)
            .args(["serve", "--data-dir"])
            .arg(&vault)
            .args(["--listen", "127.0.0.1:0", "--mcp-listen", "127.0.0.1:0"])
            .env_remove("SYNAP_NODE_RELAY")
            .env("TOKIO_WORKER_THREADS", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // 节点还会打印 MCP 地址；只借用读端，让 Child 持有它直到节点退出。
        let addr = BufReader::new(child.stdout.as_mut().unwrap())
            .lines()
            .map(Result::unwrap)
            .find_map(|line| line.strip_prefix("synap-node app on ").map(str::to_owned))
            .expect("ephemeral App address");
        Self {
            dir,
            vault,
            url: format!("http://{addr}"),
            child,
        }
    }

    fn cli(&self, args: &[&str]) -> Value {
        let out = Command::new(NODE)
            .args(args)
            .args(["--url", &self.url])
            .env("TOKIO_WORKER_THREADS", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn ingest(
        &self,
        from: &Path,
        source: &str,
        id_field: Option<&str>,
        flag: Option<&str>,
    ) -> Output {
        let mut cmd = Command::new(NODE);
        cmd.args(["ingest", "--from"])
            .arg(from)
            .arg("--data-dir")
            .arg(&self.vault)
            .args(["--source", source, "--url", &self.url])
            .env("TOKIO_WORKER_THREADS", "1");
        if let Some(field) = id_field {
            cmd.args(["--id-field", field]);
        }
        if let Some(flag) = flag {
            cmd.arg(flag);
        }
        cmd.output().unwrap()
    }

    fn ingest_ok(
        &self,
        from: &Path,
        source: &str,
        id_field: Option<&str>,
        flag: Option<&str>,
    ) -> Value {
        let out = self.ingest(from, source, id_field, flag);
        assert!(
            out.status.success(),
            "ingest {}: {}",
            from.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn counts(report: &Value, documents: u64, editions: u64, unchanged: u64) {
    assert_eq!(report["documents"], documents, "{report}");
    assert_eq!(report["editions"], editions, "{report}");
    assert_eq!(report["unchanged"], unchanged, "{report}");
}

fn row_id(row: &Value) -> &str {
    row["id"]["$ref"].as_str().expect("projection id")
}

fn editions(server: &Server, source: &str, id: &str, draft: Option<&str>) -> Vec<Value> {
    let key = format!(r#"["{source}","{id}"]"#);
    let mut args = vec!["rows", "--projection", "archive/by_source", "--key", &key];
    if let Some(draft) = draft {
        args.extend(["--draft", draft]);
    }
    server.cli(&args).as_array().unwrap().clone()
}

fn assert_row(row: &Value, source: &str, external_id: &str, schema: &str) {
    assert_eq!(row["source"], source, "{row}");
    assert_eq!(row["external_id"], external_id, "{row}");
    assert_eq!(row["schema"], schema, "{row}");
    assert!(
        row["fingerprint"].as_str().is_some_and(|s| !s.is_empty()),
        "{row}"
    );
    assert!(row.get("day").is_none(), "{row}");
}

fn assert_raw_tree(got: &Value, schema: &str, raw: &str, tree: &Value) {
    assert_eq!(got["schema"], schema, "{got}");
    assert_eq!(got["fields"]["raw"], raw, "{got}");
    assert_eq!(&got["fields"]["tree"], tree, "{got}");
    for gone in ["title", "body", "day", "corpus"] {
        assert!(got["fields"].get(gone).is_none(), "{got}");
    }
}

fn leaf_doc(text: &str, scroll: Option<&str>, updated: &str) -> Value {
    let mut properties = json!({"title":"2024-3-2","id":LEAF,"updated":updated});
    if let Some(scroll) = scroll {
        properties["scroll"] = json!(scroll);
    }
    json!({"Spec":"2","ID":LEAF,"Type":"NodeDocument","Properties":properties,"Children":[{
    "Type":"NodeParagraph","ID":BLOCK,"Children":[
        {"Type":"NodeText","Data":text},
        {"Type":"NodeTextMark","TextMarkType":"block-ref","TextMarkTextContent":"引用","TextMarkBlockRefID":PARENT},
        {"Type":"NodeTextMark","TextMarkType":"a","TextMarkTextContent":"原文","TextMarkAHref":"assets/a.pdf"}
    ]}]})
}

fn pack(path: &Path, root: &str, parent: &Value, leaf: Option<&Value>, asset: bool, pretty: bool) {
    let encode = |v: &Value| {
        if pretty {
            serde_json::to_vec_pretty(v).unwrap()
        } else {
            serde_json::to_vec(v).unwrap()
        }
    };
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    let opt = SimpleFileOptions::default();
    zip.start_file(format!("{root}/{PARENT}.sy"), opt).unwrap();
    zip.write_all(&encode(parent)).unwrap();
    if let Some(leaf) = leaf {
        zip.start_file(format!("{root}/{PARENT}/{LEAF}.sy"), opt)
            .unwrap();
        zip.write_all(&encode(leaf)).unwrap();
    }
    if asset {
        zip.start_file(format!("{root}/assets/a.pdf"), opt).unwrap();
        zip.write_all(b"%PDF-synthetic").unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn install_reading_after_ingest_without_rewriting_the_document() {
    let server = Server::start();
    let path = server.dir.path().join("original.sy.zip");
    let doc = json!({"Spec":"2","ID":PARENT,"Type":"NodeDocument","Properties":{"title":"2024-02-29","custom-dailynote-20240301":""},
        "Children":[{"Type":"NodeParagraph","Children":[{"Type":"NodeText","Data":"初稿"}]}]});
    pack(&path, "original", &doc, None, false, false);
    let staged = server.ingest_ok(&path, "archive", None, Some("--raw-only"));
    counts(&staged, 1, 0, 0);
    let raw = server.cli(&[
        "ingest",
        "--from",
        path.to_str().unwrap(),
        "--data-dir",
        server.vault.to_str().unwrap(),
        "--source",
        "archive",
        "--raw-only",
        "--apply",
    ]);
    counts(&raw, 1, 0, 0);
    let id = row_id(&editions(&server, "archive", PARENT, None)[0]).to_owned();
    let before = server.cli(&["get", &id]);
    assert!(before["traits"].get("std/Searchable@1").is_none());
    counts(
        &server.ingest_ok(&path, "archive", None, Some("--apply")),
        0,
        0,
        1,
    );
    let after = server.cli(&["get", &id]);
    assert_eq!(before["history"], after["history"]);
    assert_eq!(before["fields"], after["fields"]);
    assert_eq!(after["traits"]["std/Searchable@1"]["corpus"], "初稿");
    let days = server.cli(&["rows", "--projection", "siyuan/diaries"]);
    assert_eq!(row_id(&days[0]), id);
    assert_eq!(days[0]["day"], "2024-02-29");
    assert_eq!(days[0]["date_conflict"], true);
}

#[test]
fn ingest_zip_and_json_preview_apply_and_editions() {
    let server = Server::start();
    let parent = json!({"Spec":"2","ID":PARENT,"Type":"NodeDocument","Properties":{"title":"笔记本","id":PARENT,"updated":"20240301010000"},"Children":[]});
    let leaf = leaf_doc("甲", None, "20240302010000");
    let first_raw = serde_json::to_string(&leaf).unwrap();
    let original = server.dir.path().join("original.sy.zip");
    pack(&original, "notebook", &parent, Some(&leaf), true, false);
    let before = server.cli(&["describe"]);

    counts(&server.ingest_ok(&original, "diary", None, None), 2, 0, 0);
    assert_eq!(server.cli(&["describe"])["schemas"], before["schemas"]);
    assert_eq!(server.cli(&["draft", "list"])["drafts"], json!([]));
    let staged = server.ingest_ok(&original, "diary", None, Some("--stage"));
    counts(&staged, 2, 0, 0);
    let draft = staged["draft"].as_str().expect("staged draft id");
    assert_eq!(editions(&server, "diary", LEAF, Some(draft)).len(), 1);
    assert_eq!(server.cli(&["draft", "discard", "--id", draft])["ok"], true);
    assert_eq!(server.cli(&["describe"])["schemas"], before["schemas"]);
    let applied = server.ingest_ok(&original, "diary", None, Some("--apply"));
    counts(&applied, 2, 0, 0);
    assert_eq!(applied["applied"], true, "{applied}");
    let parent_rows = editions(&server, "diary", PARENT, None);
    let leaf_rows = editions(&server, "diary", LEAF, None);
    assert_row(&parent_rows[0], "diary", PARENT, "siyuan/document@1");
    assert_row(&leaf_rows[0], "diary", LEAF, "siyuan/document@1");
    assert_eq!(leaf_rows[0]["edition"], 1);
    assert_eq!(leaf_rows[0]["previous"], Value::Null);
    let parent_id = row_id(&parent_rows[0]).to_owned();
    let leaf_id = row_id(&leaf_rows[0]).to_owned();
    assert_eq!(leaf_rows[0]["parent"]["$ref"], parent_id);
    let diaries = server.cli(&[
        "rows",
        "--projection",
        "siyuan/diaries",
        "--key",
        r#"["diary"]"#,
    ]);
    let diaries = diaries.as_array().unwrap();
    assert_eq!(diaries.len(), 1, "{diaries:?}");
    assert_eq!(row_id(&diaries[0]), leaf_id);
    assert_eq!(diaries[0]["day"], "2024-03-02");
    assert_eq!(diaries[0]["source"], "diary");
    assert_eq!(diaries[0]["edition"], 1);
    assert_eq!(diaries[0]["date_conflict"], false);

    let leaf_got = server.cli(&["get", &leaf_id]);
    assert_raw_tree(
        &server.cli(&["get", &parent_id]),
        "siyuan/document@1",
        &serde_json::to_string(&parent).unwrap(),
        &parent,
    );
    assert_raw_tree(&leaf_got, "siyuan/document@1", &first_raw, &leaf);
    assert_eq!(leaf_got["fields"]["parent"]["$ref"], parent_id);
    assert_eq!(
        leaf_got["traits"]["std/Searchable@1"]["corpus"],
        "甲引用原文"
    );
    let body = leaf_got["traits"]["siyuan/Reading@1"]["body"]
        .as_str()
        .unwrap();
    assert!(
        body.contains(&format!("[引用](siyuan://blocks/{PARENT})")),
        "{body}"
    );
    assert!(body.contains("[原文](assets/a.pdf)"), "{body}");

    let links = server.cli(&["rows", "--projection", "siyuan/links"]);
    let links = links.as_array().unwrap();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(row_id(&links[0]), leaf_id);
    assert_eq!(links[0]["block"], BLOCK);
    assert_eq!(links[0]["anchor"], PARENT);

    let skipped = server.dir.path().join("skipped.sy.zip");
    pack(
        &skipped,
        "renamed",
        &parent,
        Some(&leaf_doc("甲", Some("12"), "20241001000000")),
        false,
        true,
    );
    counts(
        &server.ingest_ok(&skipped, "diary", None, Some("--apply")),
        0,
        0,
        2,
    );
    assert_raw_tree(
        &server.cli(&["get", &leaf_id]),
        "siyuan/document@1",
        &first_raw,
        &leaf,
    );

    let changed_leaf = leaf_doc("乙", None, "20240302010000");
    let changed_raw = serde_json::to_string(&changed_leaf).unwrap();
    let changed = server.dir.path().join("changed.sy.zip");
    pack(
        &changed,
        "notebook",
        &parent,
        Some(&changed_leaf),
        true,
        false,
    );
    counts(
        &server.ingest_ok(&changed, "diary", None, Some("--apply")),
        0,
        1,
        1,
    );
    let leaf_editions = editions(&server, "diary", LEAF, None);
    assert_eq!(leaf_editions.len(), 2, "{leaf_editions:?}");
    assert_eq!(leaf_editions[1]["previous"]["$ref"], leaf_id);
    let second_id = row_id(&leaf_editions[1]).to_owned();
    let second_got = server.cli(&["get", &second_id]);
    assert_raw_tree(
        &second_got,
        "siyuan/document@1",
        &changed_raw,
        &changed_leaf,
    );
    assert_eq!(
        second_got["traits"]["std/Searchable@1"]["corpus"],
        "乙引用原文"
    );

    counts(
        &server.ingest_ok(&original, "diary", None, Some("--apply")),
        0,
        0,
        2,
    );
    assert_eq!(
        row_id(&editions(&server, "diary", LEAF, None)[1]),
        second_id
    );

    let parent_only = server.dir.path().join("parent-only.sy.zip");
    pack(&parent_only, "notebook", &parent, None, false, false);
    counts(
        &server.ingest_ok(&parent_only, "diary", None, Some("--apply")),
        0,
        0,
        1,
    );
    assert_eq!(editions(&server, "diary", LEAF, None).len(), 2);

    let alpha = r#"{ "key":"alpha", "n":{"x":1,"y":null},"o":{},"a":[],"r":{"$ref":"literal"},"b":{"$batch":"literal"}}"#;
    let beta = r#"{"key":"beta","n":{"x":2,"y":null},"o":{},"a":[],"r":{"$ref":"literal"}}"#;
    let catalog = server.dir.path().join("catalog.json");
    fs::write(&catalog, format!("[{alpha},{beta}]")).unwrap();
    counts(
        &server.ingest_ok(&catalog, "catalog", Some("key"), None),
        2,
        0,
        0,
    );
    assert!(editions(&server, "catalog", "alpha", None).is_empty());
    counts(
        &server.ingest_ok(&catalog, "catalog", Some("key"), Some("--apply")),
        2,
        0,
        0,
    );
    let alpha_rows = editions(&server, "catalog", "alpha", None);
    let beta_rows = editions(&server, "catalog", "beta", None);
    assert_row(&alpha_rows[0], "catalog", "alpha", "archive/json@1");
    assert_row(&beta_rows[0], "catalog", "beta", "archive/json@1");
    let got = server.cli(&["get", row_id(&alpha_rows[0])]);
    assert_raw_tree(
        &got,
        "archive/json@1",
        alpha,
        &json!({"key":"alpha","n":{"x":1,"y":null},"o":{},"a":[],"r":{"$map":{"$ref":"literal"}},"b":{"$batch":"literal"}}),
    );
    assert!(got["traits"].get("std/Searchable@1").is_none(), "{got}");

    counts(
        &server.ingest_ok(&catalog, "catalog", Some("key"), Some("--apply")),
        0,
        0,
        2,
    );
    let beta_changed =
        r#"{"key":"beta","n":{"x":3,"y":null},"o":{},"a":[],"r":{"$ref":"literal"}}"#;
    let rewritten = server.dir.path().join("catalog-changed.json");
    let reordered = r#"{"b":{"$batch":"literal"},"a":[],"o":{},"n":{"y":null,"x":1},"key":"alpha","r":{"$ref":"literal"}}"#;
    fs::write(&rewritten, format!("[{beta_changed},{reordered}]")).unwrap();
    counts(
        &server.ingest_ok(&rewritten, "catalog", Some("key"), Some("--apply")),
        0,
        1,
        1,
    );
    let beta_editions = editions(&server, "catalog", "beta", None);
    assert_eq!(beta_editions.len(), 2, "{beta_editions:?}");
    assert_eq!(beta_editions[1]["previous"]["$ref"], row_id(&beta_rows[0]));
    assert_eq!(
        server.cli(&["get", row_id(&beta_editions[1])])["fields"]["raw"],
        beta_changed
    );

    let dup = server.dir.path().join("dup.json");
    fs::write(&dup, r#"[{"key":"dup","n":1},{"key":"dup","n":2}]"#).unwrap();
    assert!(!server
        .ingest(&dup, "catalog", Some("key"), Some("--apply"))
        .status
        .success());
    assert_eq!(editions(&server, "catalog", "alpha", None).len(), 1);
    assert_eq!(editions(&server, "catalog", "beta", None).len(), 2);
    assert!(editions(&server, "catalog", "dup", None).is_empty());
}
