//! A bench of real devices: separate vaults, separate identities, real iroh
//! sessions over loopback. Local discovery is off and every pair starts out
//! unable to exchange a packet, so a fact can only travel along a contact the
//! experiment opened. Waits end when the fact arrives; the deadline only
//! bounds a failure.
#![allow(dead_code)]

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use iroh::EndpointId;
use serde_json::{json, Value};
use synap_core::{NodeHash, SyncId};
use synap_engine::{open_session, EngineLibrary, MainWatcher, Session};
use synap_pool::{Conditions, Coordinator, Outcome, Pace, Reach, Reading, Step, Trouble};
use synap_surface::Library;
use tempfile::TempDir;
use tokio::{runtime::Handle, sync::watch, task::JoinSet, time::timeout};

pub const PATIENCE: Duration = Duration::from_secs(30);

pub type Name = &'static str;
/// Faults still waiting for their step, in order.
type Plan = VecDeque<(Step, Outcome)>;

fn pair(a: Name, b: Name) -> (Name, Name) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Who can reach whom, what breaks next, and who really met.
#[derive(Default)]
pub struct Air {
    names: Mutex<BTreeMap<String, Name>>,
    open: Mutex<BTreeSet<(Name, Name)>>,
    met: Mutex<BTreeSet<(Name, Name)>>,
    faults: Mutex<BTreeMap<(Name, Name), Plan>>,
    fired: Mutex<Vec<(Name, Name, Step)>>,
    struck: watch::Sender<()>,
}

struct Seat {
    me: Name,
    air: Arc<Air>,
}

impl Conditions for Seat {
    fn permits(&self, peer: EndpointId) -> bool {
        let names = self.air.names.lock().unwrap();
        names
            .get(&peer.to_string())
            .is_some_and(|peer| self.air.open.lock().unwrap().contains(&pair(self.me, peer)))
    }

    fn at(&self, peer: EndpointId, step: Step) -> Outcome {
        let Some(&peer) = self.air.names.lock().unwrap().get(&peer.to_string()) else {
            return Outcome::Cut;
        };
        if self.air.open.lock().unwrap().contains(&pair(self.me, peer)) {
            self.air.met.lock().unwrap().insert(pair(self.me, peer));
        }
        let mut faults = self.air.faults.lock().unwrap();
        let Some(queue) = faults.get_mut(&(self.me, peer)) else {
            return Outcome::Proceed;
        };
        let same = |planned: Step| match (planned, step) {
            (Step::Received { frames: least }, Step::Received { frames }) => frames >= least,
            (planned, step) => planned == step,
        };
        match queue.front() {
            Some(&(planned, outcome)) if same(planned) => {
                queue.pop_front();
                self.air.fired.lock().unwrap().push((self.me, peer, step));
                self.air.struck.send_replace(());
                outcome
            }
            _ => Outcome::Proceed,
        }
    }
}

/// Quick to retry, and no sweep that could hide a missing wake-up.
pub fn brisk() -> Pace {
    Pace {
        first_retry: Duration::from_millis(100),
        longest_retry: Duration::from_millis(400),
        sweep: Duration::from_secs(3600),
        ..Pace::default()
    }
}

pub struct Lab {
    root: TempDir,
    pub air: Arc<Air>,
    pace: Pace,
    reception: Mutex<Option<Device>>,
}

impl Lab {
    pub fn new() -> Self {
        Self::paced(brisk())
    }

    pub fn paced(pace: Pace) -> Self {
        Self {
            root: tempfile::tempdir().expect("lab directory"),
            air: Arc::default(),
            pace,
            reception: Mutex::new(None),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// Let two devices reach each other from now on.
    pub fn connect(&self, a: Name, b: Name) {
        self.air.open.lock().unwrap().insert(pair(a, b));
    }

    /// Take the path away. A session in progress ends at its next step.
    pub fn separate(&self, a: Name, b: Name) {
        self.air.open.lock().unwrap().remove(&pair(a, b));
    }

    /// The next time `at` reaches `step` with `peer`, do `outcome`.
    pub fn plan(&self, at: Name, peer: Name, step: Step, outcome: Outcome) {
        self.air
            .faults
            .lock()
            .unwrap()
            .entry((at, peer))
            .or_default()
            .push_back((step, outcome));
    }

    pub fn fired(&self) -> usize {
        self.air.fired.lock().unwrap().len()
    }

    /// Wait until none of these devices has any replication work left.
    pub async fn quiet(&self, devices: &[&Device]) {
        let read = || devices.iter().map(|d| d.meter()).collect::<Vec<_>>();
        let mut last = read();
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let now = read();
            if now == last {
                return;
            }
            last = now;
        }
    }

    /// Wait until `count` planned faults have happened.
    pub async fn until_fired(&self, count: usize) {
        let mut struck = self.air.struck.subscribe();
        let reached = struck.wait_for(|_| self.fired() >= count);
        let reached = timeout(PATIENCE, reached).await;
        assert!(reached.is_ok(), "only {} faults happened", self.fired());
    }

    /// Pairs whose sessions ever got as far as replicating.
    pub fn met(&self) -> Vec<(Name, Name)> {
        self.air.met.lock().unwrap().iter().copied().collect()
    }

    /// A vault that never enabled device sync.
    pub fn vault(&self, name: Name) -> Device {
        let dir = self.path(name);
        std::fs::create_dir_all(&dir).expect("vault directory");
        let mut device = Device {
            name,
            dir,
            air: self.air.clone(),
            pace: self.pace,
            running: None,
        };
        device.open();
        device
    }

    /// The first device of a new pool.
    pub async fn found(&self, name: Name) -> Device {
        let device = self.vault(name);
        device
            .ask(json!({"action": "enable", "name": name}))
            .await
            .expect("enable");
        device.introduce_to_lab().await;
        device
    }

    /// Real pairing: `host` invites, both sides confirm, a new vault appears.
    pub async fn admit(&self, host: &Device, name: Name, introducer: bool) -> Device {
        let reception = self
            .reception
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| self.vault("reception"));
        let invitation = host.invite(introducer).await.expect("invite");
        let dir = self.path(name);
        reception
            .ask(
                json!({"action": "join", "invitation": invitation, "name": name, "directory": dir}),
            )
            .await
            .expect("join");
        let code = host.pairing_reaches("confirm").await["code"].clone();
        assert_eq!(code, reception.pairing_reaches("confirm").await["code"]);
        for side in [host, &reception] {
            side.ask(json!({"action": "confirm", "code": code}))
                .await
                .expect("confirm");
        }
        host.pairing_reaches("complete").await;
        reception.pairing_reaches("complete").await;
        for side in [host, &reception] {
            side.ask(json!({"action": "cancel"})).await.expect("clear");
        }
        *self.reception.lock().unwrap() = Some(reception);
        self.reopen(name).await
    }

    /// Open a copy that pairing left behind.
    pub async fn reopen(&self, name: Name) -> Device {
        let mut device = Device {
            name,
            dir: self.path(name),
            air: self.air.clone(),
            pace: self.pace,
            running: None,
        };
        device.open();
        device.introduce_to_lab().await;
        device
    }

    /// Wait until every device holds the same set of shared blocks.
    pub async fn settle(&self, label: &str, devices: &[&Device]) {
        let end = Instant::now() + PATIENCE;
        loop {
            let mut changes = JoinSet::new();
            for device in devices {
                let mut main = device.library().subscribe_main();
                main.borrow_and_update();
                changes.spawn(async move { main.changed().await.is_ok() });
            }
            let sets: Vec<_> = devices.iter().map(|d| d.root()).collect();
            if sets.iter().all(|root| root.is_some() && *root == sets[0]) {
                let facts = devices[0].facts();
                assert!(
                    devices.iter().all(|d| d.facts() == facts),
                    "{label}: equal roots over different sets"
                );
                return;
            }
            let left = end.saturating_duration_since(Instant::now());
            if timeout(left, changes.join_next()).await.is_err() {
                let states: Vec<_> = devices
                    .iter()
                    .map(|d| (d.name, d.facts().len(), d.coord().meter()))
                    .collect();
                panic!("{label}: devices did not settle: {states:#?}");
            }
        }
    }
}

struct Running {
    coord: Arc<Coordinator>,
    session: Session,
}

pub struct Device {
    pub name: Name,
    pub dir: PathBuf,
    air: Arc<Air>,
    pace: Pace,
    running: Option<Running>,
}

impl Drop for Device {
    fn drop(&mut self) {
        self.close();
    }
}

impl Device {
    /// Start the app on this vault.
    pub fn open(&mut self) {
        assert!(self.running.is_none(), "{} is already open", self.name);
        let session = open_session(&self.dir, self.name).expect("open vault");
        let reach = Reach {
            lan_discovery: false,
            loopback_only: true,
            pace: self.pace,
            conditions: Some(Arc::new(Seat {
                me: self.name,
                air: self.air.clone(),
            })),
        };
        let coord = Coordinator::open_with(
            session.library.clone(),
            &self.dir,
            session.device_id,
            Handle::current(),
            reach,
        )
        .expect("open coordinator");
        self.running = Some(Running {
            coord: Arc::new(coord),
            session,
        });
    }

    /// Quit the app. The vault lock is released before this returns.
    pub fn close(&mut self) {
        if let Some(running) = self.running.take() {
            tokio::task::block_in_place(|| Handle::current().block_on(running.coord.close()));
            drop(running.coord);
            running.session.library.close();
        }
    }

    pub fn coord(&self) -> &Coordinator {
        &self.running.as_ref().expect("device is open").coord
    }

    pub fn library(&self) -> &EngineLibrary {
        &self
            .running
            .as_ref()
            .expect("device is open")
            .session
            .library
    }

    pub fn shared_library(&self) -> Arc<EngineLibrary> {
        let running = self.running.as_ref().expect("device is open");
        running.session.library.clone()
    }

    /// Lets the lab recognise this device. Needed once it has an identity.
    pub async fn introduce_to_lab(&self) {
        let id = self.status().await["device_id"].as_str().unwrap().into();
        self.air.names.lock().unwrap().insert(id, self.name);
    }

    pub async fn ask(&self, request: Value) -> Result<Value, Trouble> {
        let raw = self.coord().command(&request.to_string()).await?;
        Ok(serde_json::from_str(&raw).expect("status is JSON"))
    }

    pub async fn status(&self) -> Value {
        self.ask(json!({"action": "status"})).await.expect("status")["pool"].take()
    }

    /// What this device says about `peer`.
    pub async fn view_of(&self, peer: Name) -> Value {
        let status = self.status().await;
        status["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["name"] == peer)
            .cloned()
            .unwrap_or(Value::Null)
    }

    pub async fn invite(&self, introducer: bool) -> Result<String, Trouble> {
        let reply = self
            .ask(json!({"action": "invite", "allow_invite": introducer}))
            .await?;
        Ok(reply["invitation"].as_str().expect("invitation").to_owned())
    }

    pub async fn pause(&self, paused: bool) {
        self.ask(json!({"action": "pause", "paused": paused}))
            .await
            .expect("pause");
    }

    pub async fn status_reaches(&self, label: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let mut changes = self.coord().subscribe();
        let end = Instant::now() + PATIENCE;
        loop {
            changes.borrow_and_update();
            let status = self.status().await;
            if ready(&status) {
                return status;
            }
            let left = end.saturating_duration_since(Instant::now());
            if timeout(left, changes.changed()).await.is_err() {
                panic!("{}: {label} never happened: {status:#}", self.name);
            }
        }
    }

    /// Wait for something this device says about `peer`.
    pub async fn device_reaches(
        &self,
        peer: Name,
        label: &str,
        ready: impl Fn(&Value) -> bool,
    ) -> Value {
        let find = |status: &Value| {
            let devices = status["devices"].as_array().into_iter().flatten();
            let mut found = devices.filter(|d| d["name"] == peer);
            found.next().cloned().unwrap_or(Value::Null)
        };
        let label = format!("{peer} {label}");
        find(&self.status_reaches(&label, |s| ready(&find(s))).await)
    }

    pub async fn pairing_reaches(&self, state: &str) -> Value {
        let status = self
            .status_reaches(&format!("pairing {state}"), |s| {
                s["pairing"]["state"] == state
            })
            .await;
        status["pairing"].clone()
    }

    /// Wait until the local library shows something. Driven by its own changes.
    pub async fn until(&self, label: &str, ready: impl Fn(&EngineLibrary) -> bool) {
        let mut main = self.library().subscribe_main();
        let end = Instant::now() + PATIENCE;
        loop {
            main.borrow_and_update();
            if ready(self.library()) {
                return;
            }
            let left = end.saturating_duration_since(Instant::now());
            if timeout(left, main.changed()).await.is_err() {
                panic!("{}: {label} never became visible", self.name);
            }
        }
    }

    pub async fn reads(&self, id: &str, body: &str) {
        self.until(&format!("`{body}`"), |library| {
            body_of(library, id).as_deref() == Some(body)
        })
        .await;
    }

    pub fn body(&self, id: &str) -> Option<String> {
        body_of(self.library(), id)
    }

    pub fn write(&self, body: &str) -> String {
        self.library()
            .create_entity("std/record@1", json!({"body": body}))
            .expect("write a record")
    }

    pub fn edit(&self, id: &str, body: &str) {
        self.library()
            .call_entity(id, "std/HasText@1", "set_body", json!({"body": body}))
            .expect("edit a record");
    }

    /// Hang a checkbox under a record. The record itself is not rewritten.
    pub fn add_todo(&self, record: &str) -> String {
        self.library()
            .attach_in(record, "std/Checkable@1", None, json!({}), None)
            .expect("attach a todo")
    }

    pub fn finish(&self, todo: &str) {
        self.library()
            .call_entity(todo, "std/Checkable@1", "set_done", json!({"done": true}))
            .expect("finish a todo");
    }

    pub fn delete(&self, id: &str) {
        self.library().delete_in(id, None).expect("delete");
    }

    /// The checkboxes shown under a record, read the way the client reads them.
    pub fn todos_under(&self, record: &str) -> Vec<(String, bool)> {
        todos_of(self.library(), record)
    }

    /// The heads of one entity, sorted. More than one is a fork.
    pub fn heads(&self, id: &str) -> Vec<String> {
        let nobody = BTreeMap::from([(id.to_owned(), vec!["0".repeat(64)])]);
        let seen = self.library().get_many(&[id.to_owned()], &nobody, None);
        let seen = seen.expect("heads");
        let heads = seen["results"][0]["heads"].as_array().cloned();
        let mut heads: Vec<_> = heads
            .unwrap_or_else(|| panic!("no heads in {seen}"))
            .iter()
            .map(|head| head.as_str().unwrap().to_owned())
            .collect();
        heads.sort();
        heads
    }

    pub fn root(&self) -> Option<NodeHash> {
        self.library().sync_root().expect("blockset root")
    }

    /// Every shared block this device holds.
    pub fn facts(&self) -> BTreeSet<SyncId> {
        let ids = self.library().sync_leaves().expect("blockset");
        ids.into_iter().collect()
    }

    pub fn meter(&self) -> Reading {
        self.coord().meter()
    }
}

pub fn body_of(library: &EngineLibrary, id: &str) -> Option<String> {
    let entity = library.get_entity(id).ok()?;
    entity.pointer("/fields/body")?.as_str().map(str::to_owned)
}

pub fn todos_of(library: &EngineLibrary, record: &str) -> Vec<(String, bool)> {
    library
        .rows("std/attachments", Some(json!([{"$ref": record}])), 50)
        .expect("attachments")
        .iter()
        .map(|row| row.get("value").unwrap_or(row))
        .filter_map(|row| {
            let done = row["done"].as_bool()?;
            Some((row["id"]["$ref"].as_str()?.to_owned(), done))
        })
        .collect()
}
