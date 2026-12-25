//! Two devices that never meet, and one blind relay both visit at different
//! times. The relay carries ciphertext; it is not a device of the pool.
//!
//! The persistent run needs a Redis-compatible server binary and starts its
//! own instance on a free port with its own directory:
//! `SYNAP_RELAY_TEST_SERVER=/path/to/valkey-server cargo test -p synap-pool --test relay`.

mod lab;

use std::{
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};

use lab::{Device, Lab};
use synap_net::{FaultKind, RelayStatus, SyncConfig, SyncState};
use synap_relay::{build_router, AppState, RelayAuth, RelayBackend, RelayStore};
use tokio::{
    sync::{watch, Notify},
    task::JoinHandle,
    time::timeout,
};

/// One relay process at a fixed address. It has a runtime of its own, so that
/// dropping it hangs up on everyone like a dying process.
struct Relay {
    url: String,
    process: Option<tokio::runtime::Runtime>,
}

impl Relay {
    async fn serve(backend: RelayBackend, address: &str) -> Self {
        let state = AppState::new("blind".into(), RelayAuth::Disabled, backend);
        let process = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let address = address.to_owned();
        let (tell, bound) = tokio::sync::oneshot::channel();
        process.spawn(async move {
            let listener = loop {
                match tokio::net::TcpListener::bind(&address).await {
                    Ok(listener) => break listener,
                    Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            };
            tell.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, build_router(state)).await
        });
        Self {
            url: format!("ws://{}/v1/sync/ws", bound.await.unwrap()),
            process: Some(process),
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.process.take().unwrap().shutdown_background();
    }
}

/// The relay switch in one device's settings.
struct Visit {
    stop: watch::Sender<()>,
    nudge: Arc<Notify>,
    status: watch::Receiver<RelayStatus>,
    task: JoinHandle<()>,
}

impl Visit {
    fn start(device: &Device, url: &str) -> Self {
        let config = SyncConfig {
            relay_url: url.into(),
            api_key: None,
            poll_secs: 3600,
        };
        let (stop, stopped) = watch::channel(());
        let (tx, status) = watch::channel(RelayStatus::connecting());
        let nudge = Arc::new(Notify::new());
        let run = synap_net::run_sync(device.shared_library(), config, stopped, nudge.clone(), tx);
        Self {
            stop,
            nudge,
            status,
            task: tokio::spawn(run),
        }
    }

    async fn until(&mut self, label: &str, ready: impl Fn(&RelayStatus) -> bool) -> RelayStatus {
        let reached = timeout(lab::PATIENCE, self.status.wait_for(|s| ready(s))).await;
        let reached = reached.map(|status| status.expect("relay task runs").clone());
        reached.unwrap_or_else(|_| panic!("{label}: {:?}", *self.status.borrow()))
    }

    async fn live(&mut self, label: &str) -> RelayStatus {
        self.until(label, |status| status.state == SyncState::Live)
            .await
    }

    async fn end(self) {
        drop(self.stop);
        self.task.await.expect("relay task ends");
    }
}

/// B joins A directly once, then the two never have a direct contact again.
async fn strangers_to_each_other(lab: &Lab) -> (Device, Device) {
    let a = lab.found("A").await;
    let b = lab.admit(&a, "B", true).await;
    lab.separate("A", "B");
    for device in [&a, &b] {
        device.pause(true).await;
    }
    (a, b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_that_never_meet_exchange_through_one_relay() {
    let lab = Lab::new();
    let (a, b) = strangers_to_each_other(&lab).await;
    let met = lab.met();
    let relay = Relay::serve(RelayBackend::memory(), "127.0.0.1:0").await;

    let from_a = a.write("written at A");
    let mut visit = Visit::start(&a, &relay.url);
    let seen = visit.live("A uploads").await;
    // Held in memory only. The relay says so itself; nobody has to guess.
    assert_eq!(seen.durable, Some(false));
    assert_eq!(seen.aligned.unwrap().behind, Some(0));
    visit.end().await;

    // A is gone. B finds what A left and leaves its own.
    let from_b = b.write("written at B");
    let mut visit = Visit::start(&b, &relay.url);
    visit.live("B downloads and uploads").await;
    visit.end().await;
    b.reads(&from_a, "written at A").await;

    let mut visit = Visit::start(&a, &relay.url);
    visit.live("A downloads").await;
    visit.end().await;
    a.reads(&from_b, "written at B").await;
    assert_eq!(a.root(), b.root());
    assert_eq!(a.facts(), b.facts());

    // The pool saw none of this: no session, and no receipt that would claim
    // that the other device confirmed anything.
    assert_eq!(lab.met(), met);
    assert_ne!(a.view_of("B").await["receipt"]["behind"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreachable_relay_is_named_and_what_it_misses_is_counted() {
    let lab = Lab::new();
    let a = lab.found("A").await;
    let relay = Relay::serve(RelayBackend::memory(), "127.0.0.1:0").await;
    let address = relay.url["ws://".len()..].split('/').next().unwrap();
    let address = address.to_owned();
    let mut visit = Visit::start(&a, &relay.url);
    visit.live("first contact").await;

    drop(relay);
    let gone = |status: &RelayStatus| match &status.state {
        SyncState::Retrying { trouble, .. } => trouble.kind == FaultKind::Unreachable,
        _ => false,
    };
    visit.until("the relay is gone", gone).await;
    a.write("written while it is away");
    let count = |status: &RelayStatus| {
        let behind = status.aligned.as_ref().and_then(|aligned| aligned.behind);
        behind.is_some_and(|behind| behind > 0)
    };
    visit.until("the backlog is counted", count).await;

    // Back at the same address, empty: it kept nothing. The device still has
    // everything and fills it again as soon as it is told to look.
    let _relay = Relay::serve(RelayBackend::memory(), &address).await;
    visit.nudge.notify_one();
    let whole = |status: &RelayStatus| {
        let behind = status.aligned.as_ref().and_then(|aligned| aligned.behind);
        status.state == SyncState::Live && behind == Some(0)
    };
    visit.until("the relay is filled again", whole).await;
    visit.end().await;
}

/// An own, temporary server. Every accepted write is on disk before the reply.
struct Redis {
    server: Child,
    dir: tempfile::TempDir,
    port: u16,
}

impl Redis {
    fn spawn(binary: &str, dir: &tempfile::TempDir, port: u16) -> Child {
        Command::new(binary)
            .args(["--bind", "127.0.0.1", "--port", &port.to_string()])
            .args(["--appendonly", "yes", "--appendfsync", "always"])
            .args(["--save", "", "--daemonize", "no"])
            .arg("--dir")
            .arg(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the temporary server")
    }

    fn start(binary: &str) -> Self {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let dir = tempfile::tempdir().unwrap();
        Self {
            server: Self::spawn(binary, &dir, port),
            dir,
            port,
        }
    }

    /// The process dies without a chance to tidy up, then comes back.
    fn crash_and_restart(&mut self, binary: &str) {
        self.kill();
        self.server = Self::spawn(binary, &self.dir, self.port);
    }

    fn kill(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }

    async fn backend(&self) -> RelayBackend {
        let url = format!("redis://127.0.0.1:{}/", self.port);
        let end = std::time::Instant::now() + lab::PATIENCE;
        while tokio::net::TcpStream::connect(("127.0.0.1", self.port))
            .await
            .is_err()
        {
            assert!(std::time::Instant::now() < end, "server did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        RelayBackend::redis(&url, "lab".into()).await.unwrap()
    }
}

impl Drop for Redis {
    fn drop(&mut self) {
        self.kill();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_persistent_relay_keeps_facts_across_its_own_crash() {
    let Ok(binary) = std::env::var("SYNAP_RELAY_TEST_SERVER") else {
        eprintln!("skipped: SYNAP_RELAY_TEST_SERVER names no server binary");
        return;
    };
    let lab = Lab::new();
    let (a, b) = strangers_to_each_other(&lab).await;
    let mut redis = Redis::start(&binary);
    let relay = Relay::serve(redis.backend().await, "127.0.0.1:0").await;

    let from_a = a.write("written at A");
    let mut visit = Visit::start(&a, &relay.url);
    let seen = visit.live("A uploads").await;
    assert_eq!(seen.durable, Some(true));

    // The storage dies under a connected device. Its next write must not be
    // reported as delivered, and the relay must not look empty.
    redis.kill();
    let late = a.write("written while the storage is down");
    let down = |status: &RelayStatus| match &status.state {
        SyncState::Retrying { trouble, .. } => trouble.kind == FaultKind::RelayStorage,
        _ => false,
    };
    let seen = visit.until("the storage is down", down).await;
    assert_ne!(seen.aligned.unwrap().at, 0);
    visit.end().await;
    drop(relay);

    // Relay and storage both start over. B has never spoken to A.
    redis.crash_and_restart(&binary);
    let backend = redis.backend().await;
    assert_eq!(backend.durable(), Some(true));
    let relay = Relay::serve(backend, "127.0.0.1:0").await;
    let mut visit = Visit::start(&b, &relay.url);
    visit.live("B downloads after the restart").await;
    visit.end().await;
    b.reads(&from_a, "written at A").await;
    assert_eq!(b.body(&late), None);

    let mut visit = Visit::start(&a, &relay.url);
    visit.live("A delivers the rest").await;
    visit.end().await;
    let mut visit = Visit::start(&b, &relay.url);
    visit.live("B returns").await;
    visit.end().await;
    b.reads(&late, "written while the storage is down").await;
    assert_eq!(a.root(), b.root());
    assert_eq!(a.facts(), b.facts());
}
