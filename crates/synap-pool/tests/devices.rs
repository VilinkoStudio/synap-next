//! Headless trust-pool devices: real Coordinator pairing, initial snapshot,
//! live edits, drafts, pause persistence and offline catch-up over iroh.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use synap_core::{NodeHash, SyncId};
use synap_engine::{open_session, EngineLibrary, Session};
use synap_pool::Coordinator;
use synap_surface::{DraftCommand, Library};
use tempfile::TempDir;
use tokio::time::timeout;

/// A single coordinator/network step may take a few seconds to bind or connect.
const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(50);

struct Node {
    session: Option<Session>,
    coord: Option<Coordinator>,
}

impl Node {
    fn open(dir: &Path, server_name: &str) -> Self {
        assert!(dir.is_absolute(), "vault path must be absolute");
        let session = open_session(dir, server_name).expect("open local vault");
        let coord = Coordinator::open(
            session.library.clone(),
            dir,
            session.device_id,
            tokio::runtime::Handle::current(),
        )
        .expect("open coordinator");
        Self {
            session: Some(session),
            coord: Some(coord),
        }
    }

    fn coord(&self) -> &Coordinator {
        self.coord.as_ref().expect("coordinator is open")
    }

    fn library(&self) -> &EngineLibrary {
        &self.session.as_ref().expect("session is open").library
    }

    fn device_id(&self) -> String {
        self.session
            .as_ref()
            .expect("session is open")
            .device_id
            .to_string()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // Stop the coordinator before the library closes underneath it.
        self.coord = None;
        self.library().close();
        self.session = None;
    }
}

fn next_deadline() -> Instant {
    Instant::now() + WAIT
}

async fn send(coord: &Coordinator, label: &str, request: Value) -> Result<Value, String> {
    let raw = coord
        .command(&request.to_string())
        .await
        .map_err(|err| format!("{label} failed: {err}"))?;
    serde_json::from_str(&raw).map_err(|err| format!("{label} returned invalid JSON: {err}"))
}

async fn join(
    coord: &Coordinator,
    invitation: &str,
    name: &str,
    directory: &Path,
) -> Result<Value, String> {
    let dir = directory
        .to_str()
        .expect("temporary vault path is UTF-8")
        .to_owned();
    let request = json!({
        "action": "join",
        "invitation": invitation,
        "name": name,
        "directory": dir,
    });
    // Do not decorate errors with the request: it carries the one-time invitation.
    let raw = coord.command(&request.to_string()).await;
    let raw = raw.map_err(|trouble| trouble.to_string())?;
    serde_json::from_str(&raw).map_err(|err| format!("join returned invalid JSON: {err}"))
}

async fn invite(coord: &Coordinator, allow_invite: bool) -> Result<String, String> {
    let raw = coord
        .command(&json!({"action": "invite", "allow_invite": allow_invite}).to_string())
        .await
        .map_err(|err| format!("invite failed: {err}"))?;
    let response: Value =
        serde_json::from_str(&raw).map_err(|err| format!("invite returned invalid JSON: {err}"))?;
    let pool = response
        .get("pool")
        .ok_or_else(|| "invite response missing pool".to_owned())?;
    if pool.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Err("invite response is not enabled".to_owned());
    }
    response
        .get("invitation")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "invite response missing invitation".to_owned())
}

async fn status(coord: &Coordinator) -> Value {
    send(coord, "status", json!({"action": "status"}))
        .await
        .expect("status command")
}

async fn wait_pool(
    coord: &Coordinator,
    label: &str,
    mut ready: impl FnMut(&Value) -> bool,
) -> Value {
    // Subscribe before reading state so a transition cannot slip between the read
    // and the wait. The loop is bounded both by the deadline and watch changes.
    let mut events = coord.subscribe();
    let end = next_deadline();
    loop {
        let state = status(coord).await;
        if ready(&state) {
            return state;
        }
        let now = Instant::now();
        if now >= end {
            panic!("timed out waiting for {label}: {state}");
        }
        let remaining = end - now;
        match timeout(remaining, events.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => panic!("coordinator subscription closed while waiting for {label}"),
            Err(_) => {
                let state = status(coord).await;
                if ready(&state) {
                    return state;
                }
                panic!("timed out waiting for {label}: {state}");
            }
        }
    }
}

async fn wait_until(label: &str, mut ready: impl FnMut() -> bool) {
    let end = next_deadline();
    loop {
        if ready() {
            return;
        }
        let now = Instant::now();
        if now >= end {
            panic!("timed out waiting for {label}");
        }
        tokio::time::sleep(POLL.min(end - now)).await;
    }
}

fn pairing(state: &Value) -> Option<&Value> {
    state
        .pointer("/pool/pairing")
        .filter(|pairing| !pairing.is_null())
}

fn pairing_state(state: &Value) -> Option<&str> {
    pairing(state)?.get("state")?.as_str()
}

fn pairing_code(state: &Value) -> Option<String> {
    pairing(state)?.get("code")?.as_str().map(str::to_owned)
}

fn device_field<'a>(state: &'a Value, id: &str, field: &str) -> Option<&'a str> {
    state
        .pointer("/pool/devices")?
        .as_array()?
        .iter()
        .find(|device| device.get("id").and_then(Value::as_str) == Some(id))?
        .get(field)?
        .as_str()
}

/// In contact right now, and both sides said they hold the same facts.
fn settled(state: &Value, id: &str) -> bool {
    device_field(state, id, "contact") == Some("present")
        && state["pool"]["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|device| device["id"] == id && device["exchange"]["stage"] == "settled")
}

fn body_of(library: &EngineLibrary, entity: &str) -> Option<String> {
    library.get_entity(entity).ok().and_then(|value| {
        value
            .pointer("/fields/body")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

fn blockset(library: &EngineLibrary) -> (Option<NodeHash>, Vec<SyncId>) {
    let root = library.sync_root().expect("read blockset root");
    let mut leaves = library.sync_leaves().expect("read blockset leaves");
    leaves.sort_unstable();
    (root, leaves)
}

async fn wait_blockset_equal(left: &Node, right: &Node, label: &str) {
    wait_until(label, || {
        let left_set = blockset(left.library());
        let right_set = blockset(right.library());
        left_set.0.is_some() && left_set == right_set
    })
    .await;
}

fn create_record(library: &EngineLibrary, body: &str) -> String {
    library
        .create_entity("std/record@1", json!({ "body": body }))
        .expect("create std/record@1")
}

fn edit_body(library: &EngineLibrary, id: &str, body: &str) {
    library
        .call_entity(id, "std/HasText@1", "set_body", json!({ "body": body }))
        .expect("edit record body");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paired_devices_join_sync_pause_reopen_and_catch_up_offline() {
    let root: TempDir = tempfile::tempdir().expect("temp root");
    let dir_a = root.path().join("vault-a");
    let dir_b_placeholder = root.path().join("vault-b-placeholder");
    let destination = root.path().join("vault-b-joined");
    let existing_dest = root.path().join("already-exists");
    std::fs::create_dir_all(&dir_a).expect("create vault A dir");
    std::fs::create_dir_all(&dir_b_placeholder).expect("create placeholder B dir");
    std::fs::create_dir_all(&existing_dest).expect("create occupied destination");
    std::fs::write(existing_dest.join("keep.txt"), b"keep").expect("marker in occupied dir");
    assert!(!destination.exists(), "join destination starts nonexistent");
    assert!(destination.is_absolute(), "join destination is absolute");

    let a = Node::open(&dir_a, "A");
    let b = Node::open(&dir_b_placeholder, "B-placeholder");
    let a_id = a.device_id();
    let b_placeholder_id = b.device_id();

    let initial = status(a.coord()).await;
    assert_eq!(initial["pool"]["enabled"], json!(false));
    assert!(initial["pool"]["pairing"].is_null());

    let enabled = send(
        a.coord(),
        "enable",
        json!({"action": "enable", "name": "A"}),
    )
    .await
    .expect("enable pool");
    assert_eq!(enabled["pool"]["enabled"], json!(true));
    assert_eq!(enabled["pool"]["paused"], json!(false));
    assert_eq!(enabled["pool"]["can_invite"], json!(true));
    let a_device = enabled["pool"]["device_id"]
        .as_str()
        .expect("enabled introducer device id")
        .to_owned();
    assert!(!a_device.is_empty(), "enabled introducer has a device id");
    let pool_id = enabled["pool"]["id"]
        .as_str()
        .expect("enabled pool id")
        .to_owned();
    assert!(!pool_id.is_empty(), "enabled pool has a stable id");
    let a_session_id = a_id.clone();

    let initial_body = "initial record text amber-7f3a";
    let initial_id = create_record(a.library(), initial_body);

    // An existing destination must be rejected without touching it.
    let rejected_invitation = invite(a.coord(), false)
        .await
        .expect("invite before bad join");
    let rejected = join(b.coord(), &rejected_invitation, "B", &existing_dest).await;
    let rejected = match rejected {
        Ok(_) => panic!("join into an existing destination was accepted"),
        Err(err) => err,
    };
    assert!(
        !rejected.contains(&rejected_invitation),
        "join error echoed the one-time invitation"
    );
    assert_eq!(
        std::fs::read(existing_dest.join("keep.txt")).expect("marker preserved"),
        b"keep"
    );
    assert!(
        !existing_dest.join("volume").exists(),
        "rejected join wrote a vault into the existing destination"
    );

    // Cancelling clears both the unused invitation and the failed joiner state.
    send(a.coord(), "cancel", json!({"action": "cancel"}))
        .await
        .expect("cancel inviter");
    send(b.coord(), "cancel", json!({"action": "cancel"}))
        .await
        .expect("cancel joiner");
    wait_pool(a.coord(), "inviter pairing cleared", |state| {
        state["pool"]["pairing"].is_null()
    })
    .await;
    wait_pool(b.coord(), "joiner pairing cleared", |state| {
        state["pool"]["pairing"].is_null()
    })
    .await;

    // Real pairing: A invites (without introduce rights), B joins into a fresh path.
    let invitation = invite(a.coord(), false)
        .await
        .expect("invite joiner without introduce rights");
    let inviting = wait_pool(a.coord(), "inviter waiting", |state| {
        pairing_state(state) == Some("inviting")
    })
    .await;
    assert_eq!(
        pairing(&inviting).expect("pairing")["outgoing"],
        json!(true)
    );

    join(b.coord(), &invitation, "B", &destination)
        .await
        .expect("joiner starts pairing");

    let inviter_confirm = wait_pool(a.coord(), "inviter shows a six-digit code", |state| {
        pairing_state(state) == Some("confirm")
            && pairing_code(state).is_some_and(|code| {
                code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
            })
    })
    .await;
    let joiner_confirm = wait_pool(b.coord(), "joiner shows a six-digit code", |state| {
        pairing_state(state) == Some("confirm")
            && pairing_code(state).is_some_and(|code| {
                code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
            })
    })
    .await;
    let inviter_pairing = pairing(&inviter_confirm).expect("inviter pairing");
    let joiner_pairing = pairing(&joiner_confirm).expect("joiner pairing");
    assert_eq!(inviter_pairing["outgoing"], json!(true));
    assert_eq!(joiner_pairing["outgoing"], json!(false));
    let code = pairing_code(&inviter_confirm).expect("inviter code");
    let joiner_code = pairing_code(&joiner_confirm).expect("joiner code");
    assert_eq!(code, joiner_code, "both devices show the same code");

    // Wrong code is refused and does not burn the invitation on either side.
    let wrong_code = if code == "000000" { "111111" } else { "000000" };
    let wrong_inviter = send(
        a.coord(),
        "confirm with wrong code",
        json!({"action": "confirm", "code": wrong_code}),
    )
    .await;
    assert!(wrong_inviter.is_err(), "wrong code accepted by inviter");
    let after_wrong_inviter = status(a.coord()).await;
    assert_eq!(
        pairing_state(&after_wrong_inviter),
        Some("confirm"),
        "wrong code burned the inviter pairing"
    );
    assert_eq!(
        pairing_code(&after_wrong_inviter).as_deref(),
        Some(code.as_str())
    );

    let wrong_joiner = send(
        b.coord(),
        "confirm with wrong code",
        json!({"action": "confirm", "code": wrong_code}),
    )
    .await;
    assert!(wrong_joiner.is_err(), "wrong code accepted by joiner");
    let after_wrong_joiner = status(b.coord()).await;
    assert_eq!(
        pairing_state(&after_wrong_joiner),
        Some("confirm"),
        "wrong code burned the joiner pairing"
    );
    assert_eq!(
        pairing_code(&after_wrong_joiner).as_deref(),
        Some(joiner_code.as_str())
    );

    let inviter_waiting = send(
        a.coord(),
        "confirm inviter",
        json!({"action": "confirm", "code": code}),
    )
    .await
    .expect("inviter confirms code");
    assert_eq!(
        pairing_state(&inviter_waiting),
        Some("waiting"),
        "inviter should wait for the joiner's approval"
    );
    assert!(pairing_code(&inviter_waiting).is_none());

    let joiner_waiting = send(
        b.coord(),
        "confirm joiner",
        json!({"action": "confirm", "code": code}),
    )
    .await
    .expect("joiner confirms code");
    assert_eq!(
        pairing_state(&joiner_waiting),
        Some("waiting"),
        "joiner should wait for the key grant and snapshot"
    );
    assert!(pairing_code(&joiner_waiting).is_none());

    let inviter_complete = wait_pool(a.coord(), "inviter pairing complete", |state| {
        pairing_state(state) == Some("complete")
    })
    .await;
    let joiner_complete = wait_pool(b.coord(), "joiner pairing complete", |state| {
        pairing_state(state) == Some("complete")
    })
    .await;
    assert_eq!(
        inviter_complete["pool"]["id"].as_str(),
        Some(pool_id.as_str())
    );
    // The old vault stays open until the user switches to the published copy.
    assert_eq!(joiner_complete["pool"]["enabled"], false);
    assert_eq!(
        pairing(&joiner_complete)
            .and_then(|pairing| pairing.get("directory"))
            .and_then(Value::as_str),
        destination.to_str(),
        "completed joiner reports the created vault directory"
    );

    send(
        a.coord(),
        "cancel completed pairing",
        json!({"action": "cancel"}),
    )
    .await
    .expect("cancel inviter completed pairing");
    send(
        b.coord(),
        "cancel completed pairing",
        json!({"action": "cancel"}),
    )
    .await
    .expect("cancel joiner completed pairing");

    // The placeholder local vault is discarded; the join created a third vault.
    drop(b);
    assert!(destination.exists(), "join created the destination vault");

    let c = Node::open(&destination, "B");
    let c_session_id = c.device_id();
    assert_ne!(
        c_session_id, a_session_id,
        "joined vault reused the introducer vault identity"
    );
    assert_ne!(
        c_session_id, b_placeholder_id,
        "joined vault cloned the placeholder vault identity"
    );
    let initial_child = status(c.coord()).await;
    let c_device = initial_child["pool"]["device_id"]
        .as_str()
        .expect("joined child device id")
        .to_owned();
    assert!(!c_device.is_empty(), "joined child has a device id");
    assert_ne!(
        c_device, a_device,
        "joined child reused the introducer device id"
    );

    // The first snapshot already contains the pre-join std/record@1 history.
    wait_until("child receives initial record", || {
        body_of(c.library(), &initial_id).as_deref() == Some(initial_body)
    })
    .await;
    wait_blockset_equal(&a, &c, "after initial join snapshot").await;

    let child_ready = wait_pool(
        c.coord(),
        "child coordinator ready and connected",
        |state| {
            state["pool"]["enabled"] == json!(true)
                && state["pool"]["paused"] == json!(false)
                && state["pool"]["can_invite"] == json!(false)
                && state["pool"]["id"].as_str() == Some(pool_id.as_str())
                && state["pool"]["device_id"].as_str() == Some(c_device.as_str())
                && settled(state, &a_device)
        },
    )
    .await;
    assert_eq!(device_field(&child_ready, &a_device, "name"), Some("A"));

    let introducer_sees_child =
        wait_pool(a.coord(), "introducer sees joined child live", |state| {
            settled(state, &c_device)
        })
        .await;
    assert_eq!(
        device_field(&introducer_sees_child, &c_device, "name"),
        Some("B")
    );

    // A replica (invited without allow_invite) cannot issue invitations.
    let introducer_status = status(a.coord()).await;
    assert_eq!(introducer_status["pool"]["can_invite"], json!(true));
    let non_introducer_status = status(c.coord()).await;
    assert_eq!(non_introducer_status["pool"]["can_invite"], json!(false));
    let denied = send(
        c.coord(),
        "non-introducer invite",
        json!({"action": "invite", "allow_invite": false}),
    )
    .await;
    assert!(denied.is_err(), "non-introducer issued an invitation");
    let denied_escalation = send(
        c.coord(),
        "non-introducer invite with allow_invite",
        json!({"action": "invite", "allow_invite": true}),
    )
    .await;
    assert!(
        denied_escalation.is_err(),
        "non-introducer granted introduce rights"
    );
    let after_denied = status(c.coord()).await;
    assert!(after_denied["pool"]["pairing"].is_null());

    // Live edits flow both ways: edit the initial record on A, create one on C.
    let edited_body = "later edit on introducer cobalt-91c2";
    edit_body(a.library(), &initial_id, edited_body);
    wait_until("child receives later edit", || {
        body_of(c.library(), &initial_id).as_deref() == Some(edited_body)
    })
    .await;

    let child_body = "record written on joined child copper-4e11";
    let child_id = create_record(c.library(), child_body);
    wait_until("introducer receives child record", || {
        body_of(a.library(), &child_id).as_deref() == Some(child_body)
    })
    .await;
    wait_blockset_equal(&a, &c, "after live edits").await;

    // Draft content stays local until apply, even while other main writes sync.
    let draft = a.library().draft(DraftCommand::Open).expect("open draft")["id"]
        .as_str()
        .expect("draft id")
        .to_owned();
    let draft_token = "draftmarkeronly-3a9d";
    let draft_body = "unapplied draft text draftmarkeronly-3a9d";
    let draft_id = a
        .library()
        .create_in("std/record@1", json!({"body": draft_body}), Some(&draft))
        .expect("write record into draft");
    assert!(
        a.library().get_entity(&draft_id).is_err(),
        "draft record appeared on main before apply"
    );
    let barrier_body = "main barrier after draft glass-52b8";
    let barrier_id = create_record(a.library(), barrier_body);
    wait_until("child receives main barrier", || {
        body_of(c.library(), &barrier_id).as_deref() == Some(barrier_body)
    })
    .await;
    assert!(
        c.library().get_entity(&draft_id).is_err(),
        "unapplied draft record reached the child"
    );
    assert!(
        c.library()
            .search(draft_token, 20, None)
            .expect("search child vault")
            .is_empty(),
        "unapplied draft text reached child search"
    );
    let review = a
        .library()
        .draft(DraftCommand::Changeset {
            id: draft.clone(),
            limit: 20,
        })
        .expect("review draft");
    let review_root = review["root"].as_str().expect("review root").to_owned();
    a.library()
        .draft(DraftCommand::ApplyIfCurrent {
            id: draft,
            rebase: true,
            root: review_root,
        })
        .expect("apply draft");
    wait_until("child receives applied draft", || {
        body_of(c.library(), &draft_id).as_deref() == Some(draft_body)
    })
    .await;
    wait_blockset_equal(&a, &c, "after draft apply").await;

    // Pause the child, close it, write on both sides while apart, reopen paused.
    let paused = send(
        c.coord(),
        "pause child",
        json!({"action": "pause", "paused": true}),
    )
    .await
    .expect("pause child");
    assert_eq!(paused["pool"]["paused"], json!(true));
    assert_eq!(paused["pool"]["enabled"], json!(true));
    let c_id_before_reopen = c.device_id();
    let c_device_before_reopen = c_device.clone();
    drop(c);

    let parent_offline_body = "parent offline record while child closed ivory-6c40";
    let parent_offline_id = create_record(a.library(), parent_offline_body);
    let offline_edit_body = "parent offline edit while child closed onyx-2d77";
    edit_body(a.library(), &initial_id, offline_edit_body);

    let c = Node::open(&destination, "B");
    assert_eq!(
        c.device_id(),
        c_id_before_reopen,
        "reopened joined vault must keep its device id"
    );
    assert_eq!(
        c.device_id(),
        c_session_id,
        "reopened joined vault must keep its identity"
    );
    let reopened = wait_pool(c.coord(), "reopened child keeps pool state", |state| {
        state["pool"]["enabled"] == json!(true)
            && state["pool"]["paused"] == json!(true)
            && state["pool"]["id"].as_str() == Some(pool_id.as_str())
            && state["pool"]["device_id"].as_str() == Some(c_device_before_reopen.as_str())
    })
    .await;
    assert_eq!(reopened["pool"]["can_invite"], json!(false));
    assert!(reopened["pool"]["pairing"].is_null());
    assert!(
        c.library().get_entity(&parent_offline_id).is_err(),
        "paused child received the parent's offline record"
    );
    assert_eq!(
        body_of(c.library(), &initial_id).as_deref(),
        Some(edited_body),
        "paused child received the parent's offline edit"
    );

    let child_offline_body = "child offline record while paused topaz-8b15";
    let child_offline_id = create_record(c.library(), child_offline_body);
    assert!(
        a.library().get_entity(&child_offline_id).is_err(),
        "parent received the paused child's offline record"
    );
    assert_ne!(
        blockset(a.library()),
        blockset(c.library()),
        "paused child should not have exchanged offline writes"
    );

    let resumed = send(
        c.coord(),
        "resume child",
        json!({"action": "pause", "paused": false}),
    )
    .await
    .expect("resume child");
    assert_eq!(resumed["pool"]["paused"], json!(false));

    wait_until("child catches up parent offline record", || {
        body_of(c.library(), &parent_offline_id).as_deref() == Some(parent_offline_body)
    })
    .await;
    wait_until("child catches up parent offline edit", || {
        body_of(c.library(), &initial_id).as_deref() == Some(offline_edit_body)
    })
    .await;
    wait_until("parent catches up child offline record", || {
        body_of(a.library(), &child_offline_id).as_deref() == Some(child_offline_body)
    })
    .await;
    wait_blockset_equal(&a, &c, "after offline catch-up").await;

    let child_live = wait_pool(c.coord(), "resumed child sees introducer live", |state| {
        state["pool"]["paused"] == json!(false) && settled(state, &a_device)
    })
    .await;
    assert_eq!(device_field(&child_live, &a_device, "name"), Some("A"));
    let introducer_live = wait_pool(a.coord(), "introducer sees resumed child live", |state| {
        settled(state, &c_device)
    })
    .await;
    assert_eq!(device_field(&introducer_live, &c_device, "name"), Some("B"));
}
