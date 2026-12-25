//! What breaks in the middle, and what must be true afterwards.

mod lab;

use std::time::Duration;

use lab::Lab;
use serde_json::json;
use synap_pool::{Outcome, Pace, Step};
use synap_surface::Library;

fn restless() -> Pace {
    Pace {
        sweep: Duration::from_millis(150),
        ..lab::brisk()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transfer_that_breaks_leaves_nothing_half_done() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", false).await;
    for n in 0..400 {
        a.write(&format!("backlog {n}"));
    }
    let before = b.root();

    // The connection drops once while frames are arriving.
    lab.plan("B", "A", Step::Received { frames: 1 }, Outcome::Cut);
    lab.connect("A", "B");
    lab.until_fired(1).await;
    assert_eq!(
        b.root(),
        before,
        "nothing was stored from a broken transfer"
    );
    lab.settle("retried by itself", &[&a, &b]).await;
    assert_eq!(b.meter().commits, 1, "the backlog arrived as one commit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_confirmation_costs_a_question_not_a_second_copy() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", false).await;
    lab.connect("A", "B");
    a.device_reaches("B", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    let before = (a.meter(), b.meter());

    lab.plan("B", "A", Step::Stored, Outcome::Cut);
    let record = a.write("stored, but the answer is lost");
    b.reads(&record, "stored, but the answer is lost").await;
    lab.until_fired(1).await;
    a.device_reaches("B", "confirmed after all", |d| {
        d["exchange"]["stage"] == "settled" && d["receipt"]["behind"] == 0
    })
    .await;
    assert_eq!((a.meter() - before.0).frames_sent, 1);
    assert_eq!((b.meter() - before.1).commits, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_and_quitting_in_the_middle_only_postpone() {
    let lab = Lab::new();
    let mut a = lab.found("A").await;
    let mut b = lab.admit(&a, "B", false).await;
    lab.connect("A", "B");
    for round in 0..3 {
        for n in 0..60 {
            a.write(&format!("A {round}.{n}"));
            if n % 6 == 0 {
                b.write(&format!("B {round}.{n}"));
            }
        }
        match round {
            0 => {
                b.pause(true).await;
                assert_eq!(b.status().await["network"], "off");
                b.pause(false).await;
            }
            1 => {
                b.close();
                b.open();
            }
            _ => {
                a.close();
                a.open();
            }
        }
    }
    lab.settle("after all of it", &[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_keeps_this_device_a_member() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", true).await;
    lab.connect("A", "B");
    lab.settle("joined", &[&a, &b]).await;
    a.device_reaches("B", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    b.pause(true).await;
    let away = a
        .device_reaches("B", "gone", |d| d["contact"] == "away")
        .await;
    assert_eq!(away["can_invite"], true);
    assert!(away["trouble"].is_null());
    let missed = a.write("written while B was paused");
    assert_eq!(b.invite(true).await.unwrap_err().code(), "paused");
    b.pause(false).await;
    b.reads(&missed, "written while B was paused").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wake_up_that_never_came_is_found_by_the_sweep() {
    let lab = Lab::paced(restless());
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", false).await;
    lab.connect("A", "B");
    a.device_reaches("B", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    for n in 0..5 {
        let body = format!("nobody was told {n}");
        lab.quiet(&[&a, &b]).await;
        lab.plan("A", "B", Step::Woken, Outcome::Miss);
        let record = a.write(&body);
        b.reads(&record, &body).await;
    }
    // A sweep can happen to look first, which leaves nothing to miss.
    assert!(lab.fired() > 0);
    lab.settle("swept", &[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_content_is_named_and_not_pushed_in_a_loop() {
    const TEXT: &str = r#"
plugin "test.clash" { api = 1 }
schema "test.clash/note" { fields = { value = "text" } }
"#;
    const NUMBER: &str = r#"
plugin "test.clash" { api = 1 }
schema "test.clash/note" { fields = { value = "int" } }
"#;
    let lab = Lab::paced(restless());
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", false).await;
    let c = lab.admit(&a, "C", false).await;
    a.library().plugin(TEXT, true, None).expect("install on A");
    b.library()
        .plugin(NUMBER, true, None)
        .expect("install on B");
    let before = (a.root(), b.root());
    lab.connect("A", "B");
    lab.connect("A", "C");
    b.device_reaches("A", "named", |d| d["trouble"] == "content")
        .await;
    a.device_reaches("B", "named", |d| !d["trouble"].is_null())
        .await;
    // C has no opinion on the clash and keeps up with A.
    lab.settle("the healthy pair", &[&a, &c]).await;
    assert_eq!((a.root(), b.root()), before, "neither library changed");

    let rounds = a.meter().rounds;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let asked = a.meter().rounds - rounds;
    assert!(asked <= 8, "asked {asked} times in twenty sweeps");
    assert_eq!(a.view_of("B").await["contact"], "present");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn looking_again_does_not_disturb_a_healthy_session() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", false).await;
    lab.connect("A", "B");
    a.device_reaches("B", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    let sessions = a.meter().sessions;
    for _ in 0..5 {
        a.ask(json!({"action": "reconnect"})).await.expect("nudge");
    }
    let record = a.write("still the same session");
    b.reads(&record, "still the same session").await;
    assert_eq!(a.meter().sessions, sessions);
}
