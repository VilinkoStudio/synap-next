//! Adding a device, and every way in which that can stop half way.

mod lab;

use std::time::{Duration, Instant};

use lab::{Device, Lab};
use serde_json::{json, Value};
use synap_pool::{Outcome, Pace, Step, Trouble};

async fn join(guest: &Device, invitation: &str, lab: &Lab, name: &str) -> Result<(), Trouble> {
    let request = json!({
        "action": "join",
        "invitation": invitation,
        "name": name,
        "directory": lab.path(name),
    });
    guest.ask(request).await.map(drop)
}

async fn confirm(host: &Device, guest: &Device) {
    let code = host.pairing_reaches("confirm").await["code"].clone();
    guest.pairing_reaches("confirm").await;
    for side in [host, guest] {
        side.ask(json!({"action": "confirm", "code": code}))
            .await
            .expect("confirm");
    }
}

async fn fails(device: &Device, trouble: &str) -> Value {
    let pairing = device.pairing_reaches("error").await;
    assert_eq!(pairing["trouble"], trouble, "{}", device.name);
    assert!(pairing["code"].is_null());
    pairing
}

/// Neither a copy nor the remains of one.
async fn nothing_left(lab: &Lab, name: &str) {
    assert!(!lab.path(name).exists());
    let remains = || {
        let mut entries = std::fs::read_dir(lab.path("")).unwrap();
        entries.any(|entry| {
            let name = entry.unwrap().file_name();
            name.to_string_lossy().starts_with(".synap-joining-")
        })
    };
    // A cancelled task cleans up on its own time.
    let end = Instant::now() + lab::PATIENCE;
    while remains() {
        assert!(Instant::now() < end, "an unfinished copy stayed behind");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn text_that_is_not_a_usable_invitation_is_told_apart() {
    let lab = Lab::new();
    let host = lab.vault("host");
    let guest = lab.vault("guest");
    // Turning sync on and inviting is one step for the person.
    let request = json!({"action": "invite", "allow_invite": false});
    assert_eq!(host.ask(request).await.unwrap_err(), Trouble::Disabled);
    let request = json!({"action": "invite", "allow_invite": false, "name": "Desk"});
    let reply = host.ask(request).await.expect("enable and invite");
    assert_eq!(reply["pool"]["name"], "Desk");
    let invitation = reply["invitation"].as_str().unwrap().to_owned();
    host.introduce_to_lab().await;

    for (text, trouble) in [
        ("hello", Trouble::Invitation),
        ("synap2:not base64", Trouble::Invitation),
        (&invitation[..invitation.len() / 2], Trouble::Invitation),
        ("synap1:AAAA", Trouble::Version),
    ] {
        assert_eq!(join(&guest, text, &lab, "x").await.unwrap_err(), trouble);
    }
    let occupied = join(&guest, &invitation, &lab, "host").await;
    assert_eq!(occupied.unwrap_err(), Trouble::Place);
    // None of that used it up.
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    confirm(&host, &guest).await;
    guest.pairing_reaches("complete").await;
    host.pairing_reaches("complete").await;

    // It works once.
    guest.ask(json!({"action": "cancel"})).await.unwrap();
    join(&guest, &invitation, &lab, "again")
        .await
        .expect("dial");
    fails(&guest, "invitation").await;
    nothing_left(&lab, "again").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invitation_runs_out_on_both_sides() {
    let lab = Lab::paced(Pace {
        invitation: Duration::from_millis(900),
        ..lab::brisk()
    });
    let host = lab.found("host").await;
    let guest = lab.vault("guest");
    let unused = host.invite(false).await.unwrap();
    fails(&host, "expired").await;
    let late = join(&guest, &unused, &lab, "copy").await;
    assert_eq!(late.unwrap_err(), Trouble::Expired);

    // Confirmed on one side only, and nobody at the other.
    let invitation = host.invite(false).await.unwrap();
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    let code = guest.pairing_reaches("confirm").await["code"].clone();
    guest
        .ask(json!({"action": "confirm", "code": code}))
        .await
        .expect("confirm");
    fails(&host, "expired").await;
    fails(&guest, "expired").await;
    nothing_left(&lab, "copy").await;
    assert_eq!(host.status().await["devices"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn either_person_can_stop_it_and_the_other_one_is_told() {
    let lab = Lab::new();
    let host = lab.found("host").await;
    let guest = lab.vault("guest");
    for (quits, waits) in [(&host, &guest), (&guest, &host)] {
        let invitation = host.invite(true).await.unwrap();
        join(&guest, &invitation, &lab, "copy").await.expect("join");
        quits.pairing_reaches("confirm").await;
        waits.pairing_reaches("confirm").await;
        quits.ask(json!({"action": "cancel"})).await.unwrap();
        assert!(quits.status().await["pairing"].is_null());
        fails(waits, "cancelled").await;
        nothing_left(&lab, "copy").await;
        waits.ask(json!({"action": "cancel"})).await.unwrap();
    }
    assert_eq!(host.status().await["devices"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_introducers_can_invite() {
    let lab = Lab::new();
    let host = lab.found("host").await;
    let replica = lab.admit(&host, "replica", false).await;
    assert_eq!(replica.status().await["can_invite"], false);
    let refused = replica.invite(false).await;
    assert_eq!(refused.unwrap_err(), Trouble::NoInviteRight);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_that_breaks_off_leaves_an_admitted_device_that_never_came() {
    let lab = Lab::new();
    let mut host = lab.found("host").await;
    host.write("something to copy");
    let guest = lab.vault("guest");
    let invitation = host.invite(false).await.unwrap();
    lab.plan("guest", "host", Step::Received { frames: 1 }, Outcome::Cut);
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    confirm(&host, &guest).await;

    // The one that got nothing says so, and nothing half finished stays.
    fails(&guest, "copy").await;
    nothing_left(&lab, "copy").await;
    // The one that signed knows that it did, also after a restart.
    fails(&host, "handover").await;
    host.close();
    host.open();
    let device = host.view_of("copy").await;
    assert_eq!(device["contact"], "granted");
    assert!(device["granted_at"].is_u64());

    // A new invitation simply works, and the old entry can be put away.
    guest.ask(json!({"action": "cancel"})).await.unwrap();
    let invitation = host.invite(false).await.unwrap();
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    confirm(&host, &guest).await;
    guest.pairing_reaches("complete").await;
    host.pairing_reaches("complete").await;
    assert!(lab.path("copy").exists());
    let dismiss = json!({"action": "dismiss", "id": device["id"]});
    let left = host.ask(dismiss).await.expect("dismiss")["pool"]["devices"].take();
    assert_eq!(left.as_array().unwrap().len(), 1);
    assert_eq!(left[0]["contact"], "away");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_copy_counts_as_the_first_confirmation_on_both_sides() {
    let lab = Lab::new();
    let host = lab.found("host").await;
    host.write("something to copy");
    let guest = lab.vault("guest");
    let invitation = host.invite(false).await.unwrap();
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    confirm(&host, &guest).await;
    guest.pairing_reaches("complete").await;

    // Nobody has opened the copy yet.
    let handed_over = host
        .device_reaches("copy", "confirmed", |d| d["receipt"]["behind"] == 0)
        .await;
    assert_eq!(handed_over["receipt"]["exact"], true);
    assert!(handed_over["last_seen"].is_u64());
    assert!(handed_over["exchange"].is_null());
    host.write("written after the handover");
    host.device_reaches("copy", "one behind", |d| {
        d["receipt"]["behind"].as_u64() > Some(0)
    })
    .await;

    // The copy is opened somewhere the inviter cannot be reached.
    let copy = lab.reopen("copy").await;
    let inviter = copy
        .device_reaches("host", "known", |d| d["receipt"]["behind"] == 0)
        .await;
    assert_eq!(inviter["receipt"]["exact"], true);
    assert_ne!(inviter["contact"], "present");
    assert_ne!(inviter["contact"], "never");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_last_word_heals_with_the_first_meeting() {
    let lab = Lab::new();
    let host = lab.found("host").await;
    let record = host.write("something to copy");
    let guest = lab.vault("guest");
    let invitation = host.invite(true).await.unwrap();
    lab.plan("guest", "host", Step::Stored, Outcome::Cut);
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    confirm(&host, &guest).await;
    // The copy is complete. Only the inviter does not know.
    guest.pairing_reaches("complete").await;
    fails(&host, "handover").await;
    assert_eq!(host.view_of("copy").await["contact"], "granted");

    let copy = lab.reopen("copy").await;
    assert_eq!(copy.body(&record).as_deref(), Some("something to copy"));
    lab.connect("host", "copy");
    let member = host
        .device_reaches("copy", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    assert_eq!(member["can_invite"], true);
    assert_eq!(host.status().await["devices"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn secrets_never_show_up_in_status() {
    let lab = Lab::new();
    let host = lab.found("host").await;
    let guest = lab.vault("guest");
    let invitation = host.invite(false).await.unwrap();
    let secret = invitation.trim_start_matches("synap2:").to_owned();
    assert!(!host.status().await.to_string().contains(&secret));
    join(&guest, &invitation, &lab, "copy").await.expect("join");
    let wrong = json!({"action": "confirm", "code": "not it"});
    host.pairing_reaches("confirm").await;
    let refused = host.ask(wrong).await.unwrap_err();
    assert_eq!(refused.to_string(), "code");
    confirm(&host, &guest).await;
    guest.pairing_reaches("complete").await;
    for device in [&host, &guest] {
        let shown = device.status().await.to_string();
        assert!(!shown.contains(&secret));
        assert!(device.status().await["pairing"]["code"].is_null());
    }
}
