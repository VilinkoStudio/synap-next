//! How long an edit takes to reach the other device, and what it costs.
//! Reports numbers, asserts nothing about them:
//! `cargo test -p synap-pool --release --test pace -- --ignored --nocapture`

mod lab;

use std::time::{Duration, Instant};

use lab::{body_of, Device, Lab};

fn millis(at: Instant) -> f64 {
    at.elapsed().as_secs_f64() * 1000.0
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

/// Let both sides finish acknowledging before reading the counters.
async fn rest(a: &Device, b: &Device) {
    let mut last = (a.meter(), b.meter());
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let now = (a.meter(), b.meter());
        if now == last {
            return;
        }
        last = now;
    }
}

async fn measure(records: usize) {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let filling = Instant::now();
    for n in 0..records {
        a.write(&format!("existing record {n}"));
    }
    println!(
        "\n== {records} records, {} blocks, filled in {:.0} ms",
        a.facts().len(),
        millis(filling)
    );

    let joining = Instant::now();
    let b = lab.admit(&a, "B", false).await;
    println!("join, install and open          {:9.1} ms", millis(joining));

    let first = Instant::now();
    lab.connect("A", "B");
    b.status_reaches("contact", |s| s["devices"][0]["last_sync"].is_u64())
        .await;
    println!("first contact to confirmed      {:9.1} ms", millis(first));
    rest(&a, &b).await;

    let before = (a.meter(), b.meter());
    tokio::time::sleep(Duration::from_secs(3)).await;
    println!(
        "idle for 3 s                    {:?}",
        total(before, &a, &b)
    );

    let before = (a.meter(), b.meter());
    let mut readable = Vec::new();
    for n in 0..20 {
        let body = format!("single {n}");
        let id = a.write(&body);
        let written = Instant::now();
        b.reads(&id, &body).await;
        readable.push(millis(written));
        rest(&a, &b).await;
    }
    println!(
        "one record, commit to readable  {:9.2} ms (median of 20)",
        median(readable)
    );
    println!(
        "  cost of 20                    {:?}",
        total(before, &a, &b)
    );

    let before = (a.meter(), b.meter());
    let burst = Instant::now();
    let ids: Vec<_> = (0..200).map(|n| a.write(&format!("burst {n}"))).collect();
    let written = millis(burst);
    b.reads(ids.last().unwrap(), "burst 199").await;
    lab.settle("burst", &[&a, &b]).await;
    println!(
        "200 writes in {written:.0} ms, all readable after {:.0} ms",
        millis(burst)
    );
    rest(&a, &b).await;
    println!(
        "  cost                          {:?}",
        total(before, &a, &b)
    );

    b.pause(true).await;
    for n in 0..500 {
        a.write(&format!("while B was away {n}"));
    }
    for n in 0..50 {
        b.write(&format!("while A was away {n}"));
    }
    let before = (a.meter(), b.meter());
    let back = Instant::now();
    b.pause(false).await;
    b.status_reaches("session", |s| {
        !matches!(
            s["devices"][0]["state"].as_str(),
            Some("offline" | "connecting")
        )
    })
    .await;
    let session = millis(back);
    lab.settle("backlog", &[&a, &b]).await;
    println!(
        "500 + 50 while apart: session after {session:.0} ms, caught up after {:.0} ms",
        millis(back)
    );
    rest(&a, &b).await;
    println!(
        "  cost                          {:?}",
        total(before, &a, &b)
    );
    assert!(body_of(b.library(), ids.last().unwrap()).is_some());
}

fn total(before: (synap_pool::Reading, synap_pool::Reading), a: &Device, b: &Device) -> String {
    let (a, b) = (a.meter() - before.0, b.meter() - before.1);
    format!(
        "rounds {} · {} bytes · {} nodes · {} local reads · {} frames · {} commits",
        a.rounds + b.rounds,
        a.bytes_sent + b.bytes_sent,
        a.nodes_fetched + b.nodes_fetched,
        a.local_reads + b.local_reads,
        a.frames_received + b.frames_received,
        a.commits + b.commits,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn small_library() {
    measure(200).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn large_library() {
    measure(20_000).await;
}
