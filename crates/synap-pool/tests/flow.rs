//! What a pool promises when its devices meet only now and then.

mod lab;

use std::time::Duration;

use lab::{todos_of, Lab};
use serde_json::json;
use synap_pool::Pace;
use synap_surface::{DraftCommand, Library};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_carries_the_day_home() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let mut b = lab.admit(&a, "B", true).await;
    let mut c = lab.admit(&b, "C", false).await;
    c.close();

    // Morning in the lab: A writes, the phone picks it up.
    lab.connect("A", "B");
    let record = a.write("draft of the paper");
    b.reads(&record, "draft of the paper").await;
    lab.settle("morning", &[&a, &b]).await;
    b.close();
    lab.separate("A", "B");

    // On the road: the phone hangs a todo under it with nobody around.
    b.open();
    let todo = b.add_todo(&record);
    assert!(a.todos_under(&record).is_empty());

    // Evening in the dorm: C sees both, finishes the todo and writes more.
    c.open();
    lab.connect("B", "C");
    c.until("the todo from the phone", |library| {
        todos_of(library, &record) == [(todo.clone(), false)]
    })
    .await;
    assert_eq!(c.body(&record).as_deref(), Some("draft of the paper"));
    c.finish(&todo);
    let evening = c.write("notes from the dorm");
    b.reads(&evening, "notes from the dorm").await;
    lab.settle("evening", &[&b, &c]).await;
    c.close();
    b.close();
    lab.separate("B", "C");
    assert!(a.body(&evening).is_none());

    // Next morning: the phone walks back in. Nobody presses anything.
    b.open();
    lab.connect("A", "B");
    a.until("the finished todo", |library| {
        todos_of(library, &record) == [(todo.clone(), true)]
    })
    .await;
    a.reads(&evening, "notes from the dorm").await;
    lab.settle("home", &[&a, &b]).await;
    c.open();
    lab.settle("all three hold the same day", &[&a, &b, &c])
        .await;

    assert_eq!(
        lab.met(),
        [("A", "B"), ("B", "C")],
        "A and C never exchanged a packet"
    );

    // Nor does either of them pretend otherwise.
    let of_c = a.view_of("C").await;
    assert_eq!(of_c["contact"], "never");
    assert!(of_c["receipt"].is_null());
    assert_eq!(a.view_of("B").await["receipt"]["behind"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_devices_meet_for_the_first_time_without_their_introducer() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let mut b = lab.admit(&a, "B", true).await;
    // C was brought in by B while A was not around.
    let c = lab.admit(&b, "C", false).await;
    b.close();
    assert!(a.view_of("C").await.is_null(), "nobody told A about C yet");

    let from_a = a.write("written on A");
    let from_c = c.write("written on C");
    lab.connect("A", "C");
    a.reads(&from_c, "written on C").await;
    c.reads(&from_a, "written on A").await;
    lab.settle("first direct contact", &[&a, &c]).await;
    assert_eq!(lab.met(), [("A", "C")]);

    let of_c = a
        .device_reaches("C", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    assert_eq!(of_c["contact"], "present");
    assert_eq!(of_c["can_invite"], false);
    // B is still a member, just not here.
    assert_ne!(a.view_of("B").await["contact"], "present");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_edits_survive_as_the_same_fork_everywhere() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let record = a.write("the original");
    let b = lab.admit(&a, "B", true).await;
    let c = lab.admit(&b, "C", false).await;

    let before = a.heads(&record);
    a.edit(&record, "as A sees it");
    b.edit(&record, "as B sees it");
    let (left, right) = (a.heads(&record), b.heads(&record));
    assert_ne!(left, right);

    lab.connect("A", "B");
    lab.connect("B", "C");
    lab.settle("both edits everywhere", &[&a, &b, &c]).await;
    let mut fork = [left, right].concat();
    fork.sort();
    for device in [&a, &b, &c] {
        assert_eq!(device.heads(&record), fork, "{}", device.name);
        assert!(!device.heads(&record).contains(&before[0]));
    }
    // A fork in one record holds up nothing else.
    let next = c.write("written after the fork");
    a.reads(&next, "written after the fork").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ring_of_three_goes_quiet() {
    let lab = Lab::paced(Pace {
        sweep: Duration::from_millis(200),
        ..lab::brisk()
    });
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", true).await;
    let c = lab.admit(&b, "C", false).await;
    for (x, y) in [("A", "B"), ("B", "C"), ("A", "C")] {
        lab.connect(x, y);
    }
    for (device, peers) in [(&a, ["B", "C"]), (&b, ["A", "C"]), (&c, ["A", "B"])] {
        for peer in peers {
            device
                .device_reaches(peer, "settled", |d| d["exchange"]["stage"] == "settled")
                .await;
        }
    }
    for n in 0..30 {
        [&a, &b, &c][n % 3].write(&format!("round {n}"));
    }
    lab.settle("ring", &[&a, &b, &c]).await;
    for device in [&a, &b, &c] {
        device
            .status_reaches("settled with both", |s| {
                let devices = s["devices"].as_array().unwrap();
                devices.iter().all(|d| d["exchange"]["stage"] == "settled")
            })
            .await;
    }

    lab.quiet(&[&a, &b, &c]).await;

    // Ten sweeps pass. Nobody finds a reason to say anything.
    let before = [&a, &b, &c].map(|d| d.meter());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!([&a, &b, &c].map(|d| d.meter()), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn drafts_stay_home_until_they_are_applied() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let base = a.write("a record both know");
    let b = lab.admit(&a, "B", false).await;
    lab.connect("A", "B");
    lab.settle("joined", &[&a, &b]).await;

    let draft = |command| a.library().draft(command).expect("draft");
    let open = || draft(DraftCommand::Open)["id"].as_str().unwrap().to_owned();
    let write = |body: &str, id: &str| {
        a.library()
            .create_in("std/record@1", json!({"body": body}), Some(id))
            .expect("write into a draft")
    };
    let (kept, dropped) = (open(), open());
    let undone = write("undone in the draft", &kept);
    draft(DraftCommand::Undo {
        id: kept.clone(),
        n: None,
    });
    let applied = write("applied from the draft", &kept);
    a.library()
        .call_in(
            &base,
            "std/HasText@1",
            "set_body",
            json!({"body": "edited in the draft"}),
            Some(&kept),
        )
        .expect("edit in a draft");
    let discarded = write("thrown away", &dropped);

    // Main keeps moving meanwhile: a write, an attachment, a delete.
    let gone = a.write("written and deleted");
    let todo = a.add_todo(&base);
    b.until("the attachment", |library| {
        todos_of(library, &base) == [(todo.clone(), false)]
    })
    .await;
    a.delete(&gone);
    lab.settle("main moved past the drafts", &[&a, &b]).await;
    for id in [&undone, &applied, &discarded] {
        assert!(b.body(id).is_none(), "a draft leaked");
    }
    assert_eq!(b.body(&base).as_deref(), Some("a record both know"));
    assert!(b.body(&gone).is_none());

    let quiet = a.root();
    draft(DraftCommand::Discard { id: dropped });
    assert_eq!(a.root(), quiet, "discarding a draft is not a fact");

    let review = draft(DraftCommand::Changeset {
        id: kept.clone(),
        limit: 20,
    });
    draft(DraftCommand::ApplyIfCurrent {
        id: kept,
        rebase: true,
        root: review["root"].as_str().unwrap().into(),
    });
    b.reads(&applied, "applied from the draft").await;
    b.reads(&base, "edited in the draft").await;
    lab.settle("applied", &[&a, &b]).await;
    assert!(b.body(&undone).is_none() && b.body(&discarded).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_absent_device_holds_up_nobody_and_is_counted_honestly() {
    let lab = Lab::new();
    let mut a = lab.found("A").await;
    let b = lab.admit(&a, "B", true).await;
    let mut c = lab.admit(&a, "C", false).await;
    lab.connect("A", "B");
    lab.connect("A", "C");
    a.device_reaches("C", "settled", |d| {
        d["exchange"]["stage"] == "settled" && d["receipt"]["behind"] == 0
    })
    .await;
    c.close();
    let away = a
        .device_reaches("C", "gone", |d| d["contact"] == "away")
        .await;
    assert!(away["trouble"].is_null(), "leaving is not a fault");

    for n in 0..3 {
        let body = format!("while C is away {n}");
        let id = a.write(&body);
        b.reads(&id, &body).await;
    }
    let behind = a
        .device_reaches("C", "three behind", |d| d["receipt"]["behind"] == 3)
        .await;
    assert_eq!(behind["receipt"]["exact"], true);
    assert_eq!(behind["receipt"]["at"], away["receipt"]["at"]);
    assert!(behind["last_seen"].is_u64());

    // The answer outlives the app.
    a.close();
    a.open();
    let kept = a.view_of("C").await;
    for field in ["receipt", "last_seen"] {
        assert_eq!(kept[field], behind[field]);
    }

    c.open();
    lab.settle("back again", &[&a, &b, &c]).await;
    a.device_reaches("C", "caught up", |d| d["receipt"]["behind"] == 0)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_find_each_other_again_after_both_restarted() {
    let lab = Lab::new();
    let mut a = lab.found("A").await;
    let mut b = lab.admit(&a, "B", false).await;
    lab.connect("A", "B");
    lab.settle("joined", &[&a, &b]).await;
    a.device_reaches("B", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    a.close();
    b.close();
    // Discovery is off in the lab, so only the remembered address can help.
    a.open();
    let record = a.write("written before B came back");
    b.open();
    b.reads(&record, "written before B came back").await;
    lab.settle("restarted", &[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_member_and_a_new_name_reach_devices_that_are_already_connected() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", true).await;
    lab.connect("A", "B");
    a.device_reaches("B", "settled", |d| d["exchange"]["stage"] == "settled")
        .await;
    let sessions = a.meter().sessions;
    let _c = lab.admit(&b, "C", false).await;
    a.status_reaches("C introduced", |s| {
        let devices = s["devices"].as_array().unwrap();
        devices.iter().any(|d| d["name"] == "C")
    })
    .await;
    b.ask(json!({"action": "rename", "name": "Phone"}))
        .await
        .expect("rename");
    a.status_reaches("B renamed", |s| {
        let devices = s["devices"].as_array().unwrap();
        devices.iter().any(|d| d["name"] == "Phone")
    })
    .await;
    assert_eq!(a.meter().sessions, sessions, "nobody had to reconnect");
}
