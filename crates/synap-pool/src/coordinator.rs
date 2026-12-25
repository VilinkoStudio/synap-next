//! One coordinator per open library: takes requests, owns the state, and starts
//! and stops everything else. Replacing or closing the network invalidates its
//! generation first, so nothing that is still finishing can write into the next.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use iroh::{Endpoint, EndpointId};
use serde::Deserialize;
use serde_json::json;
use synap_engine::{EngineLibrary, MainWatcher};
use synap_store::DeviceId;
use synap_sync::Root;
use tokio::{
    runtime::Handle,
    sync::{watch, Notify},
    task::JoinHandle,
    time::{timeout, Instant},
};
use zeroize::Zeroizing;

use crate::{
    directory::{self, Contact},
    evidence::{self, Confirmed, Evidence},
    identity::{self, Identity, Peer},
    links::{self, Link},
    meter::{Meter, Reading},
    pairing::{self, Pairing},
    reach::Reach,
    sealed::Sealed,
    status, Trouble,
};

/// Evidence is written at most this often, and once more on close.
const SAVE_EVERY: Duration = Duration::from_secs(2);
/// How long an invitation may wait for the network to come up.
const READY: Duration = Duration::from_secs(8);
/// Long enough to put a goodbye on the wire. Waiting for it to be acknowledged
/// goes on in the background, so an absent peer cannot hold up closing.
const FAREWELL: Duration = Duration::from_millis(300);

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status,
    Enable {
        name: String,
    },
    Rename {
        name: String,
    },
    Pause {
        paused: bool,
    },
    /// Look for absent members now. Live sessions are left alone.
    Reconnect,
    /// Turns device sync on first when `name` is given and it is still off.
    Invite {
        allow_invite: bool,
        name: Option<String>,
    },
    Join {
        invitation: String,
        name: String,
        directory: PathBuf,
    },
    Confirm {
        code: String,
    },
    Cancel,
    /// Stop listing a device that was admitted but never showed up.
    Dismiss {
        id: String,
    },
}

pub struct Coordinator {
    shared: Arc<Shared>,
    rt: Handle,
}

pub(crate) struct Shared {
    pub library: Arc<EngineLibrary>,
    pub reach: Reach,
    pub meter: Meter,
    /// The links should be looked at again right now.
    pub nudge: Notify,
    /// Evidence changed: count and save.
    tally: Notify,
    dir: PathBuf,
    delivery: [u8; 32],
    key: Zeroizing<[u8; 32]>,
    state: Mutex<State>,
    changes: watch::Sender<u64>,
    directory: watch::Sender<Arc<[Contact]>>,
}

#[derive(Default)]
pub(crate) struct State {
    pub local: Option<Identity>,
    pub evidence: Evidence,
    pub pairing: Option<Pairing>,
    /// `None` while sync is off or paused.
    pub network: Option<Network>,
    pub generation: u64,
    pub links: BTreeMap<EndpointId, Link>,
    /// Trouble with this device rather than with a peer.
    pub trouble: Option<Trouble>,
    /// Receipts that have not been counted yet.
    pub confirmed: Vec<(EndpointId, Root, u64)>,
    closed: bool,
}

pub(crate) struct Network {
    pub endpoint: Option<Endpoint>,
    worker: JoinHandle<()>,
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("pool state")
    }

    /// The only way a network task touches state: `None` once it is outdated.
    pub fn with<R>(&self, generation: u64, f: impl FnOnce(&mut State) -> R) -> Option<R> {
        let mut state = self.lock();
        (state.generation == generation).then(|| f(&mut state))
    }

    /// [`with`](Self::with), and let everyone see the result.
    pub fn change<R>(&self, generation: u64, f: impl FnOnce(&mut State) -> R) -> Option<R> {
        let changed = self.with(generation, f);
        if changed.is_some() {
            self.notify();
        }
        changed
    }

    pub fn notify(&self) {
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
        self.tally.notify_one();
    }

    /// The member list to tell peers, from now on.
    pub fn directory(&self) -> watch::Receiver<Arc<[Contact]>> {
        let mut directory = self.directory.subscribe();
        directory.borrow_and_update();
        directory
    }

    pub fn publish_directory(&self, state: &State) {
        let endpoint = state.network.as_ref().and_then(|n| n.endpoint.as_ref());
        if let (Some(local), Some(ep)) = (&state.local, endpoint) {
            let contacts = directory::contacts(local, ep);
            self.directory.send_if_modified(|current| {
                let changed = **current != *contacts;
                if changed {
                    *current = contacts.into();
                }
                changed
            });
        }
    }

    fn save(&self, state: &mut State, next: Identity) -> Result<(), Trouble> {
        next.save(&self.dir, &self.key)?;
        state.local = Some(next);
        self.publish_directory(state);
        Ok(())
    }

    /// Remember what an authenticated member said about itself and others.
    pub fn learn(
        &self,
        state: &mut State,
        speaker: Peer,
        others: Vec<Peer>,
    ) -> Result<(), Trouble> {
        let local = state.local.as_ref().ok_or(Trouble::Disabled)?;
        let Some(next) = local.learn(speaker, others)? else {
            return Ok(());
        };
        self.save(state, next)?;
        self.nudge.notify_one();
        self.notify();
        Ok(())
    }

    fn evidence_file(&self) -> Sealed<'_> {
        Sealed {
            dir: &self.dir,
            file: evidence::FILE,
            purpose: evidence::PURPOSE,
            key: &self.key,
            delivery: self.delivery,
        }
    }

    pub fn save_evidence(&self, evidence: &Evidence) -> Result<(), Trouble> {
        evidence.save(&self.evidence_file())
    }
}

impl Coordinator {
    pub fn open(
        library: Arc<EngineLibrary>,
        dir: &Path,
        device: DeviceId,
        rt: Handle,
    ) -> Result<Self, Trouble> {
        Self::open_with(library, dir, device, rt, Reach::default())
    }

    /// Open with an explicit contact policy.
    pub fn open_with(
        library: Arc<EngineLibrary>,
        dir: &Path,
        device: DeviceId,
        rt: Handle,
        reach: Reach,
    ) -> Result<Self, Trouble> {
        let key = library.pool_storage_key().map_err(|_| Trouble::Storage)?;
        let delivery = *device.as_bytes();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                local: Identity::load(dir, &key, delivery)?,
                ..State::default()
            }),
            library,
            reach,
            meter: Meter::default(),
            nudge: Notify::new(),
            tally: Notify::new(),
            dir: dir.into(),
            delivery,
            key,
            changes: watch::channel(0).0,
            directory: watch::channel(Arc::from([])).0,
        });
        shared.lock().evidence = Evidence::load(&shared.evidence_file());
        rt.spawn(keep_evidence(shared.clone()));
        let this = Self { shared, rt };
        this.start(&mut this.shared.lock());
        Ok(this)
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.shared.changes.subscribe()
    }

    /// Totals of the replication work done since the library was opened.
    pub fn meter(&self) -> Reading {
        self.shared.meter.read()
    }

    /// Say goodbye and write down what was learned. Later requests are turned
    /// away. Dropping the coordinator does the same without waiting for peers.
    pub async fn close(&self) {
        let farewell = self.stop(&mut self.shared.lock(), true);
        if let Some(farewell) = farewell {
            let _ = timeout(FAREWELL, farewell).await;
        }
    }

    fn start(&self, state: &mut State) {
        drop(self.stop(state, false));
        let Some(local) = state.local.as_ref().filter(|local| !local.paused) else {
            return;
        };
        if state.closed {
            return;
        }
        let (shared, generation) = (self.shared.clone(), state.generation);
        let secret = local.endpoint.clone();
        let worker = self.rt.spawn(links::run(shared, generation, secret));
        state.network = Some(Network {
            endpoint: None,
            worker,
        });
    }

    fn stop(&self, state: &mut State, for_good: bool) -> Option<JoinHandle<()>> {
        state.generation += 1;
        state.trouble = None;
        let at = now();
        for (id, link) in std::mem::take(&mut state.links) {
            if let Some(conn) = link.conn {
                conn.close(0u32.into(), b"stopped");
                state.evidence.met(id, at);
            }
        }
        if for_good && !state.closed {
            state.closed = true;
            state.pairing.take();
            if state.local.is_some() {
                let _ = self.shared.save_evidence(&state.evidence);
            }
            self.shared.notify();
        }
        let network = state.network.take()?;
        network.worker.abort();
        // Aborting the worker alone can drop the socket before the farewell is
        // on the wire. Drain it independently of the worker and the library.
        let endpoint = network.endpoint?;
        Some(self.rt.spawn(async move { endpoint.close().await }))
    }

    pub async fn command(&self, request: &str) -> Result<String, Trouble> {
        let command: Command = serde_json::from_str(request).map_err(|_| Trouble::Request)?;
        if let Command::Invite { name, .. } = &command {
            if let Some(name) = name {
                self.enable(&mut self.shared.lock(), name, false)?;
            }
            self.wait_until_reachable().await?;
        }
        let mut s = self.shared.lock();
        if s.closed {
            return Err(Trouble::Closed);
        }
        let mut invitation = None;
        match command {
            Command::Status => return Ok(json!({"pool": status::describe(&s)}).to_string()),
            Command::Enable { name } => self.enable(&mut s, &name, true)?,
            Command::Rename { name } => {
                let mut next = s.local.clone().ok_or(Trouble::Disabled)?;
                next.name = identity::name(&name)?;
                self.shared.save(&mut s, next)?;
            }
            Command::Pause { paused } => {
                if s.pairing.as_ref().is_some_and(Pairing::active) {
                    return Err(Trouble::Busy);
                }
                let mut next = s.local.clone().ok_or(Trouble::Disabled)?;
                if next.paused != paused {
                    next.paused = paused;
                    self.shared.save(&mut s, next)?;
                    self.start(&mut s);
                }
            }
            Command::Reconnect => {
                let local = s.local.as_ref().ok_or(Trouble::Disabled)?;
                if local.paused {
                    return Err(Trouble::Paused);
                }
                match s.network.as_ref().and_then(|n| n.endpoint.clone()) {
                    Some(endpoint) if !endpoint.is_closed() => {
                        s.hurry();
                        self.shared.nudge.notify_one();
                        self.rt
                            .spawn(async move { endpoint.network_change().await });
                    }
                    _ => self.start(&mut s),
                }
            }
            Command::Cancel => drop(s.pairing.take()),
            Command::Confirm { code } => {
                let pairing = s.pairing.as_mut().ok_or(Trouble::Cancelled)?;
                pairing.confirm(&code)?;
            }
            Command::Invite { allow_invite, .. } => {
                s.ready_to_pair()?;
                let ticket = pairing::invite(&self.shared, &mut s, &self.rt, allow_invite)?;
                invitation = Some(ticket);
            }
            Command::Join {
                invitation: ticket,
                name,
                directory,
            } => {
                s.ready_to_pair()?;
                pairing::join(&self.shared, &mut s, &self.rt, &ticket, &name, directory)?;
            }
            Command::Dismiss { id } => {
                let id = id.parse().map_err(|_| Trouble::Request)?;
                if !s.evidence.settle_grant(id) {
                    return Err(Trouble::Request);
                }
            }
        }
        self.shared.notify();
        let mut reply = json!({"pool": status::describe(&s)});
        if let Some(ticket) = invitation {
            reply["invitation"] = ticket.into();
        }
        Ok(reply.to_string())
    }

    fn enable(&self, state: &mut State, name: &str, fresh: bool) -> Result<(), Trouble> {
        if state.closed {
            return Err(Trouble::Closed);
        }
        if state.local.is_some() {
            return if fresh { Err(Trouble::Request) } else { Ok(()) };
        }
        let local = Identity::new(name, self.shared.delivery)?;
        self.shared.save(state, local)?;
        self.start(state);
        Ok(())
    }

    async fn wait_until_reachable(&self) -> Result<(), Trouble> {
        let mut changes = self.subscribe();
        timeout(READY, async {
            loop {
                changes.borrow_and_update();
                {
                    let s = self.shared.lock();
                    match &s.network {
                        _ if s.closed => return Err(Trouble::Closed),
                        None if s.local.is_none() => return Err(Trouble::Disabled),
                        None => return Err(Trouble::Paused),
                        Some(network) if network.endpoint.is_some() => return Ok(()),
                        Some(_) => {}
                    }
                    if let Some(trouble) = s.trouble {
                        return Err(trouble);
                    }
                }
                changes.changed().await.map_err(|_| Trouble::Closed)?;
            }
        })
        .await
        .map_err(|_| Trouble::NotReady)?
    }
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        self.stop(&mut self.shared.lock(), true);
    }
}

impl State {
    fn ready_to_pair(&self) -> Result<(), Trouble> {
        if self.pairing.as_ref().is_some_and(Pairing::active) {
            return Err(Trouble::Busy);
        }
        if self.local.as_ref().is_some_and(|local| local.paused) {
            return Err(Trouble::Paused);
        }
        Ok(())
    }
}

/// Count how far main has moved past each receipt, whether or not anyone is
/// around, and keep the result on disk. Ends when the coordinator closes.
async fn keep_evidence(shared: Arc<Shared>) {
    let mut main = shared.library.subscribe_main();
    let mut saved = shared.lock().evidence.clone();
    let mut save_at = None;
    loop {
        main.borrow_and_update();
        let (seen, confirmed) = {
            let mut s = shared.lock();
            if s.closed {
                return;
            }
            (s.evidence.seen(), std::mem::take(&mut s.confirmed))
        };
        if seen.is_some() || !confirmed.is_empty() {
            let mut bases = vec![seen.flatten()];
            bases.extend(confirmed.iter().map(|(_, root, _)| *root));
            let library = shared.library.clone();
            let counted = tokio::task::spawn_blocking(move || library.sync_behind(bases)).await;
            let Ok(Ok(mut counted)) = counted else {
                return;
            };
            let receipts = confirmed.into_iter().zip(counted.behind.split_off(1));
            let receipts =
                receipts.map(|((peer, root, at), behind)| (peer, Confirmed { root, at, behind }));
            let mut s = shared.lock();
            let before = s.evidence.clone();
            let added = counted.behind[0].filter(|_| seen.is_some());
            s.evidence.count(counted.main, added, receipts.collect());
            let changed = s.evidence != before;
            drop(s);
            if changed {
                shared.changes.send_modify(|v| *v = v.wrapping_add(1));
            }
        }
        let evidence = shared.lock().evidence.clone();
        if evidence == saved {
            save_at = None;
        } else if save_at.is_some_and(|at| at <= Instant::now()) {
            // Losing this only loses an answer. The next change tries again.
            let (shared, latest) = (shared.clone(), evidence.clone());
            let _ = tokio::task::spawn_blocking(move || shared.save_evidence(&latest)).await;
            saved = evidence;
            save_at = None;
        } else {
            save_at.get_or_insert_with(|| Instant::now() + SAVE_EVERY);
        }
        tokio::select! {
            changed = main.changed() => if changed.is_err() { return },
            () = shared.tally.notified() => {}
            () = async { tokio::time::sleep_until(save_at.unwrap()).await }, if save_at.is_some() => {}
        }
    }
}
