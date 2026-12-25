//! One authenticated connection keeps two main libraries equal.
//!
//! Each side runs two tasks. [`Session::publish`] watches its own main and
//! offers what the peer is missing; [`Session::receive`] stores what the peer
//! offers and answers with proof. Both write into one [`Ledger`], and only the
//! publisher reads a verdict from it, so there is a single place that decides
//! whether anything is left to do.
//!
//! At the start one side asks the other to compare trees. The comparison tells
//! what each of them lacks, so the reverse direction needs no second one. After
//! that only increments travel, and a session with nothing new is silent.
//!
//! Every node and frame comes from main's `blockset`. Drafts are not in it.
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard},
};

use iroh::{
    endpoint::{Connection, RecvStream, SendStream},
    EndpointId,
};
use synap_core::{NodeHash, SyncId};
use synap_engine::{EngineLibrary, MainWatcher, SyncRefusal};
use synap_surface::LibraryError;
use synap_sync::{Ledger, Plan, Progress, Root, Word};
use tokio::{
    sync::{watch, Notify},
    time::{interval_at, Instant},
};

use crate::{
    directory::Contact,
    meter::Meter,
    reach::{Outcome, Reach, Step},
    status::Exchange,
    wire::{self, Ask, Item, News, Tell},
    Trouble,
};

/// Bring the frames along when all of them fit in this many bytes.
const CARRY_BYTES: usize = 32 * 1024;
const CARRY_FRAMES: usize = 64;
/// A longer list costs more than finding the difference by comparing.
const LIST_LIMIT: usize = 100_000;
/// Frames read from the library in one call.
const FETCH: usize = 128;
/// Target size of one message full of frames.
const PARCEL: usize = 1024 * 1024;
/// Frames held in memory before one commit. Same bound as the first copy.
const MAX_BACKLOG: usize = 512 * 1024 * 1024;

/// Why a session stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The peer went away. This is ordinary and needs no explanation.
    Lost,
    /// Something will not go away by trying again.
    Trouble(Trouble),
}

impl From<Trouble> for Ended {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

/// What a session tells the rest of the coordinator.
pub(crate) enum Report {
    Exchange(Exchange),
    /// The peer holds everything this library had at `root`.
    Confirmed(Root),
    /// The last offer was refused, by this device or by the peer.
    Trouble(Trouble),
    Directory(Vec<Contact>),
}

pub(crate) struct Session<'a> {
    pub conn: &'a Connection,
    pub library: &'a Arc<EngineLibrary>,
    pub reach: &'a Reach,
    pub meter: &'a Meter,
    /// Which side asks for the first comparison.
    pub leads: bool,
    /// The members to tell the peer about whenever they change.
    pub directory: watch::Receiver<Arc<[Contact]>>,
    pub report: &'a (dyn Fn(Report) + Sync),
}

/// An offer's end, seen by the publisher.
enum Reply {
    Have(Word),
    Refused,
    Stale,
}

/// What the two tasks of one session share.
#[derive(Default)]
struct Shared {
    ledger: Mutex<Ledger>,
    /// The ledger changed and the publisher should look again.
    changed: Notify,
}

impl Shared {
    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().expect("session ledger")
    }
}

impl Session<'_> {
    pub async fn run(self) -> Ended {
        self.meter.sessions(1);
        (self.report)(Report::Exchange(Exchange::Checking));
        let shared = Shared::default();
        let ended = tokio::select! {
            ended = self.publish(&shared) => ended,
            ended = self.receive(&shared) => ended,
        };
        let ended = ended.err().unwrap_or(Ended::Lost);
        self.conn.close(0u32.into(), b"session ended");
        ended
    }

    fn peer(&self) -> EndpointId {
        self.conn.remote_id()
    }

    fn at(&self, step: Step) -> Result<bool, Ended> {
        if !self.reach.permits(self.peer()) {
            return Err(Ended::Lost);
        }
        match self.reach.at(self.peer(), step) {
            Outcome::Proceed => Ok(true),
            Outcome::Miss => Ok(false),
            Outcome::Cut => Err(Ended::Lost),
        }
    }

    async fn publish(&self, shared: &Shared) -> Result<(), Ended> {
        // Subscribed before the first look: later writes cannot slip past.
        let mut main = self.library.subscribe_main();
        let mut directory = self.directory.clone();
        let (mut tx, mut rx) = self.conn.open_bi().await.map_err(|_| Ended::Lost)?;
        let sweep = self.reach.pace.sweep;
        let mut sweeps = interval_at(Instant::now() + sweep, sweep);
        // A refusal does not get better by repeating it, so each one doubles the
        // number of quiet periods before the same content is offered again.
        let (mut refusals, mut hold) = (0u32, 0u32);
        let mut opened = self.leads;
        let mut told = None;
        let mut restless = false;
        loop {
            main.borrow_and_update();
            let mut settled = false;
            opened |= shared.ledger().known();
            if opened {
                let (root, plan) = self.look(shared).await?;
                if plan == Plan::Confirmed {
                    if told != Some(root) {
                        told = Some(root);
                        (self.report)(Report::Confirmed(root));
                    }
                    settled = shared.ledger().settled(root);
                    if settled {
                        (self.report)(Report::Exchange(Exchange::Settled));
                    }
                } else if hold == 0 {
                    match self.offer(shared, root, plan, &mut tx, &mut rx).await? {
                        Reply::Have(theirs) => {
                            refusals = 0;
                            shared.ledger().confirmed(root, theirs);
                        }
                        Reply::Refused => {
                            refusals = (refusals + 1).min(6);
                            hold = 1 << refusals;
                            (self.report)(Report::Trouble(Trouble::Refused));
                        }
                        Reply::Stale => shared.ledger().doubt(),
                    }
                    continue;
                }
            }
            loop {
                tokio::select! {
                    changed = main.changed() => {
                        changed.map_err(|_| Ended::Lost)?;
                        if self.at(Step::Woken)? { break }
                    }
                    () = shared.changed.notified() => break,
                    changed = directory.changed() => {
                        changed.map_err(|_| Ended::Lost)?;
                        let contacts = directory.borrow_and_update().to_vec();
                        wire::send(self.meter, &mut tx, &Tell::Directory(contacts)).await?;
                    }
                    _ = sweeps.tick() => {
                        // Unsettled across a whole quiet period: one side
                        // believes something untrue, so compare again.
                        if !settled && restless && hold == 0 { shared.ledger().doubt() }
                        restless = !settled;
                        hold = hold.saturating_sub(1);
                        break;
                    }
                }
            }
        }
    }

    /// Read main once and decide from the ledger.
    async fn look(&self, shared: &Shared) -> Result<(Root, Plan), Ended> {
        loop {
            let Some(base) = shared.ledger().base() else {
                let root = self.ask(|library| library.sync_root()).await?;
                return Ok((root, Plan::Compare));
            };
            let main = self.ask(move |library| library.sync_since(base)).await?;
            let mut ledger = shared.ledger();
            // The receiver may have moved the starting point meanwhile.
            if ledger.base() == Some(base) {
                return Ok((main.root, ledger.plan(main.root, main.added)));
            }
        }
    }

    async fn offer(
        &self,
        shared: &Shared,
        root: Root,
        plan: Plan,
        tx: &mut SendStream,
        rx: &mut RecvStream,
    ) -> Result<Reply, Ended> {
        let news = match plan {
            Plan::Deliver { since, ids } if ids.len() <= LIST_LIMIT => {
                (self.report)(Report::Exchange(Exchange::Sending {
                    done: 0,
                    total: ids.len(),
                }));
                self.pack(since, ids).await?
            }
            _ => {
                (self.report)(Report::Exchange(Exchange::Checking));
                News::Look
            }
        };
        let word = shared.ledger().state(root).into();
        self.meter.rounds(1);
        wire::send(self.meter, tx, &Tell::Offer { word, news }).await?;
        loop {
            // The peer may be storing a large backlog. Its connection staying
            // alive is the only limit on how long that takes.
            match wire::wait(self.meter, rx).await? {
                Ask::Nodes(keys) => {
                    let wanted: Vec<_> = keys.iter().copied().map(NodeHash::from_bytes).collect();
                    let nodes = self.ask(move |library| library.sync_nodes(&wanted)).await?;
                    if nodes.len() != keys.len() {
                        wire::send(self.meter, tx, &Tell::Stale).await?;
                        return Ok(Reply::Stale);
                    }
                    let nodes = nodes.into_iter().map(|(h, body)| (*h.as_bytes(), body));
                    wire::send(self.meter, tx, &Tell::Nodes(nodes.collect())).await?;
                }
                Ask::Frames(keys) => self.hand_over(&wire::ids(&keys), tx).await?,
                Ask::Have { word } => return Ok(Reply::Have(word.into())),
                Ask::Refused => return Ok(Reply::Refused),
            }
        }
    }

    /// Small deliveries bring their frames, so they cost one round trip.
    async fn pack(&self, since: Root, ids: Vec<SyncId>) -> Result<News, Ended> {
        let since = wire::raw(since);
        if ids.len() <= CARRY_FRAMES {
            let frames = self.frames(ids.clone()).await?;
            if frames.iter().map(|(_, body)| body.len()).sum::<usize>() <= CARRY_BYTES {
                self.meter.frames_sent(frames.len());
                return Ok(News::Carried { since, frames });
            }
        }
        Ok(News::Listed {
            since,
            ids: wire::keys(&ids),
        })
    }

    async fn frames(&self, ids: Vec<SyncId>) -> Result<Vec<Item>, Ended> {
        let count = ids.len();
        let frames = self.ask(move |library| library.sync_frames(&ids)).await?;
        if frames.len() != count {
            return Err(Trouble::Storage.into());
        }
        Ok(frames
            .into_iter()
            .map(|(id, body)| (*id.as_bytes(), body))
            .collect())
    }

    async fn hand_over(&self, ids: &[SyncId], tx: &mut SendStream) -> Result<(), Ended> {
        let mut parcel = Vec::new();
        let mut size = 0;
        let mut done = 0;
        for chunk in ids.chunks(FETCH) {
            for item in self.frames(chunk.to_vec()).await? {
                if size > 0 && size + item.1.len() > PARCEL {
                    wire::send(self.meter, tx, &Tell::Frames(std::mem::take(&mut parcel))).await?;
                    size = 0;
                }
                size += item.1.len() + 40;
                parcel.push(item);
            }
            done += chunk.len();
            (self.report)(Report::Exchange(Exchange::Sending {
                done,
                total: ids.len(),
            }));
        }
        self.meter.frames_sent(ids.len());
        wire::send(self.meter, tx, &Tell::Frames(parcel)).await
    }

    async fn receive(&self, shared: &Shared) -> Result<(), Ended> {
        let (mut tx, mut rx) = self.conn.accept_bi().await.map_err(|_| Ended::Lost)?;
        loop {
            match wire::wait(self.meter, &mut rx).await? {
                Tell::Offer { word, news } => {
                    let word = Word::from(word);
                    shared.ledger().offered(word);
                    let reply = match self.take(shared, word.root, news, &mut tx, &mut rx).await {
                        Ok(true) => {
                            let mine = self.ask(|library| library.sync_root()).await?;
                            let mut ledger = shared.ledger();
                            ledger.took(word.root);
                            Ask::Have {
                                word: ledger.state(mine).into(),
                            }
                        }
                        Ok(false) => continue,
                        Err(Ended::Trouble(
                            trouble @ (Trouble::Content | Trouble::Storage | Trouble::TooLarge),
                        )) => {
                            (self.report)(Report::Trouble(trouble));
                            Ask::Refused
                        }
                        Err(ended) => return Err(ended),
                    };
                    wire::send(self.meter, &mut tx, &reply).await?;
                    shared.changed.notify_one();
                }
                Tell::Directory(contacts) => (self.report)(Report::Directory(contacts)),
                Tell::Nodes(_) | Tell::Frames(_) | Tell::Stale => {
                    return Err(Trouble::Protocol.into())
                }
            }
        }
    }

    /// Store everything under `theirs`. `false` means the peer withdrew it.
    async fn take(
        &self,
        shared: &Shared,
        theirs: Root,
        news: News,
        tx: &mut SendStream,
        rx: &mut RecvStream,
    ) -> Result<bool, Ended> {
        let (since, listed, carried) = match news {
            News::Look => (None, Vec::new(), Vec::new()),
            News::Listed { since, ids } => (Some(wire::root(since)), wire::ids(&ids), Vec::new()),
            News::Carried { since, frames } => {
                let ids = frames.iter().map(|(id, _)| SyncId::from_bytes(*id));
                (Some(wire::root(since)), ids.collect(), frames)
            }
        };
        if since.is_some_and(|since| shared.ledger().continues(since)) {
            shared.ledger().given(listed.iter().copied());
            let lacks = self.ask(move |library| library.sync_lacks(listed)).await?;
            let frames = if carried.is_empty() {
                self.fetch(lacks, tx, rx).await?
            } else {
                self.at(Step::Received {
                    frames: carried.len(),
                })?;
                // Another device may have brought some of it already.
                let lacks: HashSet<_> = wire::keys(&lacks).into_iter().collect();
                carried
                    .into_iter()
                    .filter(|(id, _)| lacks.contains(id))
                    .collect()
            };
            match self.store(frames).await {
                // An increment can miss an ancestor. The trees will show it.
                Err(Ended::Trouble(Trouble::Content)) => {}
                stored => return stored.map(|()| true),
            }
        }
        (self.report)(Report::Exchange(Exchange::Checking));
        let mut progress = self.ask(move |library| library.compare(theirs)).await?;
        let difference = loop {
            let comparison = match progress {
                Progress::Settled(difference) => break difference,
                Progress::Asking(comparison) => comparison,
            };
            let wants = comparison.wants().iter().map(|hash| *hash.as_bytes());
            self.meter.nodes_fetched(comparison.wants().len());
            wire::send(self.meter, tx, &Ask::Nodes(wants.collect())).await?;
            let nodes = match wire::answer(self.meter, rx).await? {
                Tell::Nodes(nodes) => nodes,
                Tell::Stale => return Ok(false),
                _ => return Err(Trouble::Protocol.into()),
            };
            let nodes = nodes
                .into_iter()
                .map(|(hash, body)| (NodeHash::from_bytes(hash), body))
                .collect();
            progress = self
                .ask(move |library| library.supply(comparison, nodes))
                .await?;
        };
        shared.ledger().compared(theirs, &difference);
        // What the peer lacks is known already and can go out meanwhile.
        shared.changed.notify_one();
        let frames = self.fetch(difference.missing, tx, rx).await?;
        self.store(frames).await?;
        Ok(true)
    }

    async fn fetch(
        &self,
        ids: Vec<SyncId>,
        tx: &mut SendStream,
        rx: &mut RecvStream,
    ) -> Result<Vec<Item>, Ended> {
        let total = ids.len();
        if total == 0 {
            return Ok(Vec::new());
        }
        let keys = wire::keys(&ids);
        let mut left: HashSet<_> = keys.iter().copied().collect();
        wire::send(self.meter, tx, &Ask::Frames(keys)).await?;
        let mut frames = Vec::with_capacity(total);
        let mut bytes = 0;
        while !left.is_empty() {
            let Tell::Frames(parcel) = wire::answer(self.meter, rx).await? else {
                return Err(Trouble::Protocol.into());
            };
            if parcel.is_empty() {
                return Err(Trouble::Protocol.into());
            }
            for (id, body) in parcel {
                bytes += body.len();
                if !left.remove(&id) {
                    return Err(Trouble::Protocol.into());
                }
                frames.push((id, body));
            }
            // Keep reading what was asked for, so that the stream stays usable,
            // but stop holding on to it.
            if bytes > MAX_BACKLOG {
                frames = Vec::new();
            }
            (self.report)(Report::Exchange(Exchange::Receiving {
                done: total - left.len(),
                total,
            }));
            self.at(Step::Received {
                frames: total - left.len(),
            })?;
        }
        if bytes > MAX_BACKLOG {
            return Err(Trouble::TooLarge.into());
        }
        Ok(frames)
    }

    /// One commit for the whole batch: the store orders ancestors first and a
    /// plugin's definitions change together or not at all.
    async fn store(&self, frames: Vec<Item>) -> Result<(), Ended> {
        if frames.is_empty() {
            return Ok(());
        }
        self.meter.frames_received(frames.len());
        let frames: Vec<_> = frames
            .into_iter()
            .map(|(id, body)| (SyncId::from_bytes(id), body))
            .collect();
        let stored = blocking(self.library, move |library| library.ingest_frames(&frames)).await?;
        stored.map_err(|err| refused(&err, Trouble::Content))?;
        self.meter.commits(1);
        self.at(Step::Stored)?;
        Ok(())
    }

    async fn ask<T: Send + 'static>(
        &self,
        call: impl FnOnce(&EngineLibrary) -> Result<T, LibraryError> + Send + 'static,
    ) -> Result<T, Ended> {
        let answer = blocking(self.library, call).await?;
        answer.map_err(|err| refused(&err, Trouble::Protocol))
    }
}

/// `rejected` says what it means when the library turns the peer's data down.
fn refused(err: &LibraryError, rejected: Trouble) -> Ended {
    Ended::Trouble(match SyncRefusal::from(err) {
        SyncRefusal::Storage => Trouble::Storage,
        SyncRefusal::TooLarge => Trouble::TooLarge,
        SyncRefusal::Rejected => rejected,
    })
}

/// The library answers on its own thread. Never wait for it on a tokio worker.
async fn blocking<T: Send + 'static>(
    library: &Arc<EngineLibrary>,
    call: impl FnOnce(&EngineLibrary) -> T + Send + 'static,
) -> Result<T, Ended> {
    let library = Arc::clone(library);
    tokio::task::spawn_blocking(move || call(&library))
        .await
        .map_err(|_| Ended::Lost)
}
