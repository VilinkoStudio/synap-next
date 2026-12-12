//! Public CLI regression: install the plugin supplied by discovery into a draft,
//! inspect it through the App and Agent surfaces, and publish only on apply.

#[path = "../src/client.rs"]
mod client;

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const NODE: &str = env!("CARGO_BIN_EXE_synap-node");

struct Server {
    dir: PathBuf,
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn plugin_installed_from_cli_is_discoverable_only_in_its_draft_until_apply() {
    let dir = std::env::temp_dir().join(format!("synap-bootstrap-{}", synap_core::EntityId::new()));
    let child = Command::new(NODE)
        .args(["serve", "--data-dir"])
        .arg(&dir)
        .args(["--listen", "127.0.0.1:0", "--mcp-listen", "127.0.0.1:0"])
        .env_remove("SYNAP_NODE_RELAY")
        .env("TOKIO_WORKER_THREADS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = Server { dir, child };
    let mut lines = BufReader::new(server.child.stdout.take().unwrap()).lines();
    let addr = lines
        .by_ref()
        .map(Result::unwrap)
        .find_map(|line| line.strip_prefix("synap-node app on ").map(str::to_owned))
        .expect("node reports its ephemeral App address");
    let url = format!("http://{addr}");
    let cli = |args: &[&str]| {
        let out = Command::new(NODE)
            .args(args)
            .env("SYNAP_NODE_URL", &url)
            .env("TOKIO_WORKER_THREADS", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let cli_err = |args: &[&str]| {
        let out = Command::new(NODE)
            .args(args)
            .env("SYNAP_NODE_URL", &url)
            .env("TOKIO_WORKER_THREADS", "1")
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{args:?} unexpectedly succeeded: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    };

    let before = cli(&["describe"]);
    let plugin = server.dir.join("example.lua");
    std::fs::write(&plugin, before["authoring_guide"].as_str().unwrap()).unwrap();
    let source = plugin.to_str().unwrap();
    let draft = cli(&["draft", "open"]);
    let id = draft["id"].as_str().unwrap();
    let preview = cli(&["plugin", "--draft", id, "--file", source]);
    assert_eq!(preview.get("draft"), Some(&Value::Null));
    assert_eq!(
        cli(&["describe", "--draft", id])["schemas"],
        before["schemas"]
    );

    let staged = cli(&["plugin", "--draft", id, "--install", "--file", source]);
    assert_eq!(staged["draft"], id);
    let discover = cli(&["describe", "--draft", id]);
    let schema = discover["schemas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|schema| schema["id"] == "me.course/grade@1")
        .expect("draft-only schema");
    let detail = client::get_json(
        &url,
        &format!("/v1/schemas?id=me.course%2Fgrade%401&draft={id}"),
    )
    .unwrap();
    assert_eq!(&detail, schema);
    assert_eq!(detail["construct"]["args"]["score"], "float");
    assert_eq!(cli(&["describe"])["schemas"], before["schemas"]);
    // `limit=0` 的兼容空页只对 main 有效；显式草稿仍要鉴权。
    // 有效草稿走库，返回空页；空串与已不存在的 id 都是错误。
    let empty = client::get_json(
        &url,
        &format!("/v1/rows?projection=me.course%2Ffailing&draft={id}&limit=0"),
    )
    .unwrap();
    assert_eq!(empty["rows"], Value::Array(Vec::new()));
    assert!(client::get_json(
        &url,
        "/v1/rows?projection=me.course%2Ffailing&draft=&limit=0"
    )
    .is_err());

    // Node carries the same target, limit and error contract as HTTP/FFI:
    // errors are errors, never an empty page.
    let over = cli_err(&[
        "rows",
        "--projection",
        "me.course/failing",
        "--limit",
        "1001",
    ]);
    assert!(over.contains("limit must be at most 1000"), "{over}");
    let unknown = cli_err(&["rows", "--projection", "me.course/absent"]);
    assert!(unknown.contains("unknown_projection"), "{unknown}");
    let blank = cli_err(&[
        "rows",
        "--projection",
        "me.course/failing",
        "--draft",
        " ",
    ]);
    assert!(blank.contains("draft id must not be empty"), "{blank}");
    let missing_draft = cli_err(&[
        "rows",
        "--projection",
        "me.course/failing",
        "--draft",
        "no-such-draft",
    ]);
    assert!(missing_draft.contains("draft_missing"), "{missing_draft}");

    // `draft apply` reads the review root and publishes exactly that root.
    assert_eq!(cli(&["draft", "apply", "--id", id])["applied"], true);
    assert_eq!(
        client::get_json(&url, "/v1/schemas?id=me.course%2Fgrade%401").unwrap(),
        detail
    );
    assert!(client::get_json(&url, &format!("/v1/catalog?draft={id}")).is_err());
    assert!(client::get_json(
        &url,
        &format!("/v1/rows?projection=me.course%2Ffailing&draft={id}&limit=0")
    )
    .is_err());
}
