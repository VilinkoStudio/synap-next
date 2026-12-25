//! Finding members and holding at most one session with each.
//!
//! This is the only place that dials, accepts, retries and gives up. A task
//! belongs to one run of the network and changes state through [`Shared::change`],
//! which turns it away once that run has been replaced. Whether a peer can be
//! reached never says anything about whether it is a member.
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use futures_util::StreamExt;
use iroh::{
    endpoint::{
        presets, BindOpts, ConnectError, ConnectingError, Connection, ConnectionError,
        TransportErrorCode,
    },
    Endpoint, EndpointId, SecretKey, Watcher,
};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use tokio::{
    task::JoinSet,
    time::{timeout, Instant},
};

use crate::{
    authenticate,
    coordinator::{now, Shared, State},
    directory::{self, target},
    identity::Peer,
    pairing,
    reach::{Pace, Reach},
    session::{Ended, Report, Session},
    status::Exchange,
    AdmissionError, Trouble, ALPN,
};

const CONNECT: Duration = Duration::from_secs(10);
/// How long to wait for a port this device itself may still be letting go of.
const REBIND: Duration = Duration::from_secs(4);
/// Close code telling the peer that its credential was not accepted.
const NOT_A_MEMBER: u32 = 1;
/// TLS `no_application_protocol`: the peer has no such protocol version.
const NO_SUCH_PROTOCOL: u8 = 120;

/// This device's side of the contact with one member.
pub(crate) struct Link {
    pub conn: Option<Connection>,
    pub dialing: bool,
    pub exchange: Option<Exchange>,
    pub trouble: Option<Trouble>,
    failures: u32,
    tried: Instant,
    due: Instant,
}

impl Default for Link {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            conn: None,
            dialing: false,
            exchange: None,
            trouble: None,
            failures: 0,
            tried: now,
            due: now,
        }
    }
}

impl Link {
    /// No session right now. Decide when to look again.
    fn rest(&mut self, pace: &Pace, trouble: Option<Trouble>) {
        self.failures = self.failures.saturating_add(1);
        self.trouble = trouble;
        // Trying harder does not fix a wrong version or a rejected credential.
        let wait = match trouble {
            Some(_) => pace.longest_retry,
            None => pace.retry_after(self.failures),
        };
        self.due = Instant::now() + wait;
    }

    /// There is a reason to believe the peer is reachable again.
    fn hurry(&mut self, at: Instant) {
        self.failures = 0;
        self.due = self.due.min(at);
    }

    fn alive(&self) -> bool {
        self.conn
            .as_ref()
            .is_some_and(|conn| conn.close_reason().is_none())
    }

    /// The first attempt after a meeting or a hint, worth showing.
    pub fn looking(&self) -> bool {
        self.dialing && self.failures == 0
    }

    pub fn retry_in(&self) -> Duration {
        self.due.saturating_duration_since(Instant::now())
    }
}

impl State {
    /// Look for every absent member now, without disturbing live sessions.
    pub fn hurry(&mut self) {
        let now = Instant::now();
        for link in self.links.values_mut().filter(|l| l.conn.is_none()) {
            link.hurry(now);
        }
    }
}

/// Open a socket, on the port others remember if it can be had.
pub(crate) async fn listen(
    reach: &Reach,
    secret: &SecretKey,
    port: Option<u16>,
    alpns: Vec<Vec<u8>>,
) -> Result<Endpoint, Trouble> {
    let end = Instant::now() + REBIND;
    let mut port = port.unwrap_or(0);
    loop {
        let builder = Endpoint::builder(presets::Minimal);
        let builder = if reach.loopback_only {
            builder
                .clear_ip_transports()
                .bind_addr((Ipv4Addr::LOCALHOST, port))
        } else {
            let optional = BindOpts::default().set_is_required(false);
            builder
                .bind_addr((Ipv4Addr::UNSPECIFIED, port))
                .and_then(|b| b.bind_addr_with_opts((Ipv6Addr::UNSPECIFIED, port), optional))
        };
        let endpoint = builder
            .map_err(|_| Trouble::Listen)?
            .secret_key(secret.clone())
            .alpns(alpns.clone())
            .bind()
            .await;
        match endpoint {
            Ok(endpoint) => return Ok(endpoint),
            Err(_) if port == 0 => return Err(Trouble::Listen),
            Err(_) if Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(_) => port = 0,
        }
    }
}

fn port_of(ep: &Endpoint) -> Option<u16> {
    let bound = ep.bound_sockets();
    bound.iter().find(|a| a.is_ipv4()).map(SocketAddr::port)
}

/// One run of the network, from the socket to the last session.
pub(crate) async fn run(shared: Arc<Shared>, generation: u64, secret: SecretKey) {
    let port = shared.lock().evidence.port;
    let alpns = vec![ALPN.to_vec(), pairing::ALPN.to_vec()];
    let ep = match listen(&shared.reach, &secret, port, alpns).await {
        Ok(ep) => ep,
        Err(trouble) => {
            shared.change(generation, |s| s.trouble = Some(trouble));
            return;
        }
    };
    let mut sightings = None;
    if shared.reach.lan_discovery {
        let mdns = MdnsAddressLookup::builder()
            // Kept across protocol versions, so that a device running another
            // one is found and named instead of silently missing.
            .service_name("synap-pool-v1")
            .build(ep.id());
        if let (Ok(lookup), Ok(mdns)) = (ep.address_lookup(), mdns) {
            sightings = Some(mdns.subscribe().await);
            lookup.add(mdns);
        }
    }
    let started = shared.change(generation, |s| {
        if let Some(network) = &mut s.network {
            network.endpoint = Some(ep.clone());
        }
        s.trouble = None;
        s.evidence.port = port_of(&ep);
        shared.publish_directory(s);
    });
    if started.is_none() {
        return;
    }
    let mut own_addresses = ep.watch_addr();
    let mut tasks = JoinSet::new();
    loop {
        let Some(due) = dial_due(&shared, generation, &ep, &mut tasks) else {
            return;
        };
        tokio::select! {
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            incoming = ep.accept() => {
                let Some(incoming) = incoming else { return };
                if tasks.len() >= directory::MAX_PEERS * 2 { incoming.refuse(); continue }
                let shared = shared.clone();
                tasks.spawn(async move {
                    let Ok(Ok(conn)) = timeout(CONNECT, async { incoming.await }).await else { return };
                    if conn.alpn() == pairing::ALPN {
                        pairing::accept(&shared, generation, conn).await;
                    } else if shared.reach.permits(conn.remote_id()) {
                        session(&shared, generation, conn, false).await;
                    }
                });
            }
            Some(event) = async { sightings.as_mut()?.next().await }, if sightings.is_some() => {
                if let DiscoveryEvent::Discovered { endpoint_info, .. } = event {
                    // Announcements repeat. One per ordinary retry is enough.
                    let least = shared.reach.pace.first_retry;
                    shared.with(generation, |s| {
                        if let Some(link) = s.links.get_mut(&endpoint_info.endpoint_id) {
                            link.hurry(link.tried + least);
                        }
                    });
                }
            }
            Ok(_) = own_addresses.updated() => {
                shared.with(generation, |s| shared.publish_directory(s));
            }
            () = shared.nudge.notified() => {}
            () = tokio::time::sleep_until(due) => {}
        }
    }
}

/// Dial every absent member whose time has come. Returns the next such time,
/// or `None` when this run of the network is over.
fn dial_due(
    shared: &Arc<Shared>,
    generation: u64,
    ep: &Endpoint,
    tasks: &mut JoinSet<()>,
) -> Option<Instant> {
    let mut state = shared.lock();
    if state.generation != generation {
        return None;
    }
    let now = Instant::now();
    let mut next = now + Duration::from_secs(3600);
    let mut dialed = false;
    let State { local, links, .. } = &mut *state;
    for (&id, peer) in &local.as_ref()?.peers {
        let link = links.entry(id).or_default();
        if link.conn.is_some() || link.dialing {
            continue;
        }
        if !shared.reach.permits(id) {
            next = next.min(now + shared.reach.pace.first_retry);
            continue;
        }
        if link.due > now {
            next = next.min(link.due);
            continue;
        }
        link.dialing = true;
        link.tried = now;
        dialed = true;
        let (shared, ep) = (shared.clone(), ep.clone());
        let addr = target(id, &peer.addresses);
        tasks.spawn(async move { dial(&shared, generation, &ep, id, addr).await });
    }
    drop(state);
    if dialed {
        shared.notify();
    }
    Some(next)
}

async fn dial(
    shared: &Shared,
    generation: u64,
    ep: &Endpoint,
    id: EndpointId,
    addr: iroh::EndpointAddr,
) {
    let trouble = match timeout(CONNECT, ep.connect(addr, ALPN)).await {
        Ok(Ok(conn)) => {
            let met = shared.with(generation, |s| s.links.get(&id).is_some_and(Link::alive));
            if met == Some(false) {
                session(shared, generation, conn, true).await;
            } else {
                // The peer came to us while this was on its way.
                conn.close(0u32.into(), b"already connected");
            }
            shared.change(generation, |s| {
                if let Some(link) = s.links.get_mut(&id) {
                    link.dialing = false;
                }
            });
            return;
        }
        Ok(Err(err)) if speaks_another_version(&err) => Some(Trouble::Version),
        _ => None,
    };
    shared.change(generation, |s| {
        if let Some(link) = s.links.get_mut(&id) {
            link.dialing = false;
            if link.conn.is_none() {
                link.rest(&shared.reach.pace, trouble);
            }
        }
    });
}

fn speaks_another_version(err: &ConnectError) -> bool {
    let source = match err {
        ConnectError::Connection { source, .. } => source,
        ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => source,
        _ => return false,
    };
    matches!(source, ConnectionError::ConnectionClosed(close)
        if close.error_code == TransportErrorCode::crypto(NO_SUCH_PROTOCOL))
}

/// Prove membership both ways, then trade directories. `Err(None)` means the
/// peer just went away.
async fn greet(
    shared: &Shared,
    generation: u64,
    conn: &Connection,
) -> Result<(Peer, Vec<Peer>), Option<Trouble>> {
    let (membership, signer) = shared
        .with(generation, |s| {
            let local = s.local.as_ref()?;
            Some((local.membership.clone(), local.signer.clone()))
        })
        .flatten()
        .ok_or(None)?;
    let remote = match authenticate(conn, &membership, &signer).await {
        Ok(remote) => remote,
        Err(AdmissionError::Transport | AdmissionError::Timeout) => return Err(None),
        Err(_) => {
            conn.close(NOT_A_MEMBER.into(), b"not a member of this pool");
            return Err(Some(Trouble::Identity));
        }
    };
    let ours = shared
        .with(generation, |s| {
            let ep = s.network.as_ref()?.endpoint.as_ref()?;
            Some(directory::contacts(s.local.as_ref()?, ep))
        })
        .flatten()
        .ok_or(None)?;
    let write = async {
        let mut tx = conn.open_uni().await.map_err(|_| None)?;
        pairing::write(&mut tx, &ours).await.map_err(|_| None)?;
        tx.finish().map_err(|_| None)
    };
    let read = async {
        let mut rx = conn.accept_uni().await.map_err(|_| None)?;
        let contacts = pairing::read(&mut rx).await.map_err(|_| None)?;
        directory::verify(contacts, &remote).map_err(Some)
    };
    let ((), peers) = tokio::try_join!(write, read)?;
    Ok(peers)
}

fn turned_away(conn: &Connection) -> Option<Trouble> {
    match conn.close_reason() {
        Some(ConnectionError::ApplicationClosed(close))
            if close.error_code == NOT_A_MEMBER.into() =>
        {
            Some(Trouble::Identity)
        }
        _ => None,
    }
}

// The endpoint-id tie-break is only for two dials that crossed. A restarted
// peer can authenticate from a new port before its old connection times out,
// and an empty address list does not say that the listener changed.
fn same_listener(previous: &[SocketAddr], current: &[SocketAddr]) -> bool {
    previous.is_empty() || current.is_empty() || previous.iter().any(|addr| current.contains(addr))
}

async fn session(shared: &Shared, generation: u64, conn: Connection, outgoing: bool) {
    let id = conn.remote_id();
    // Taken before the greeting reads it, so no later change is missed.
    let directory = shared.directory();
    let greeting = timeout(CONNECT, greet(shared, generation, &conn)).await;
    let (peer, hints) = match greeting {
        Ok(Ok(peers)) => peers,
        failed => {
            let trouble = failed.ok().and_then(|f| f.err().flatten());
            let trouble = trouble.or_else(|| turned_away(&conn));
            shared.change(generation, |s| {
                if let Some(link) = s.links.get_mut(&id).filter(|l| l.conn.is_none()) {
                    link.rest(&shared.reach.pace, trouble);
                }
            });
            return;
        }
    };
    let member = peer.membership.clone();
    let admitted = shared.change(generation, |s| {
        let leads = s.local.as_ref()?.endpoint.public() < id;
        if leads != outgoing
            && s.links.get(&id).is_some_and(Link::alive)
            && s.local
                .as_ref()
                .and_then(|local| local.peers.get(&id))
                .is_some_and(|old| same_listener(&old.addresses, &peer.addresses))
        {
            return None;
        }
        if let Err(trouble) = shared.learn(s, peer, hints) {
            s.trouble = Some(trouble);
            return None;
        }
        s.evidence.met(id, now());
        let link = s.links.entry(id).or_default();
        if let Some(old) = link.conn.replace(conn.clone()) {
            old.close(0u32.into(), b"replaced by a newer connection");
        }
        link.failures = 0;
        link.trouble = None;
        Some(leads)
    });
    let Some(Some(leads)) = admitted else {
        return;
    };
    let mine = |s: &State| {
        s.links
            .get(&id)
            .and_then(|link| link.conn.as_ref())
            .is_some_and(|current| current.stable_id() == conn.stable_id())
    };
    let report = |report: Report| {
        shared.change(generation, |s| {
            if !mine(s) {
                return;
            }
            let link = s.links.entry(id).or_default();
            match report {
                Report::Exchange(exchange) => {
                    link.exchange = Some(exchange);
                    if exchange == Exchange::Settled {
                        link.trouble = None;
                    }
                }
                Report::Trouble(trouble) => link.trouble = Some(trouble),
                Report::Confirmed(root) => s.confirmed.push((id, root, now())),
                Report::Directory(contacts) => {
                    let known = directory::verify(contacts, &member);
                    if let Ok((peer, hints)) = known {
                        if let Err(trouble) = shared.learn(s, peer, hints) {
                            s.trouble = Some(trouble);
                        }
                    }
                }
            }
        });
    };
    let ended = Session {
        conn: &conn,
        library: &shared.library,
        reach: &shared.reach,
        meter: &shared.meter,
        leads,
        directory,
        report: &report,
    }
    .run()
    .await;
    shared.change(generation, |s| {
        if !mine(s) {
            return;
        }
        s.evidence.met(id, now());
        let link = s.links.entry(id).or_default();
        link.conn = None;
        link.exchange = None;
        let pace = &shared.reach.pace;
        match ended {
            // What was refused before the peer left is still refused.
            Ended::Lost => {
                let open = link.trouble;
                link.rest(pace, None);
                link.trouble = open;
            }
            Ended::Trouble(trouble) => link.rest(pace, Some(trouble)),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn endpoint(alpn: &[u8]) -> Endpoint {
        let reach = Reach {
            loopback_only: true,
            ..Reach::default()
        };
        listen(&reach, &SecretKey::generate(), None, vec![alpn.to_vec()])
            .await
            .expect("loopback endpoint")
    }

    #[tokio::test]
    async fn a_peer_on_the_previous_protocol_is_named_not_mistaken_for_absent() {
        let (old, new) = (endpoint(b"synap/pool/1").await, endpoint(ALPN).await);
        let served = old.clone();
        let accepting = tokio::spawn(async move {
            while let Some(incoming) = served.accept().await {
                assert!(incoming.await.is_err());
            }
        });
        let addr = target(old.id(), &old.bound_sockets());
        let refused = new.connect(addr, ALPN).await.unwrap_err();
        assert!(speaks_another_version(&refused), "{refused:?}");
        accepting.abort();

        let nobody = target(SecretKey::generate().public(), &[]);
        let absent = new.connect(nobody, ALPN).await.unwrap_err();
        assert!(!speaks_another_version(&absent), "{absent:?}");
    }

    #[tokio::test]
    async fn a_port_that_is_taken_does_not_keep_the_device_off_the_network() {
        let first = endpoint(ALPN).await;
        let reach = Reach {
            loopback_only: true,
            ..Reach::default()
        };
        let secret = SecretKey::generate();
        let second = listen(&reach, &secret, port_of(&first), Vec::new()).await;
        let second = second.expect("another port");
        assert_ne!(port_of(&first), port_of(&second));
    }

    #[test]
    fn restart_on_new_port_is_not_a_simultaneous_dial() {
        let old = SocketAddr::from(([127, 0, 0, 1], 41000));
        let other = SocketAddr::from(([10, 0, 0, 1], 41000));
        let reopened = SocketAddr::from(([127, 0, 0, 1], 41001));
        assert!(!same_listener(&[old, other], &[reopened]));
        assert!(same_listener(&[old, other], &[other, old]));
        assert!(same_listener(&[old, other], &[other]));
        assert!(same_listener(&[old], &[]));
    }
}
