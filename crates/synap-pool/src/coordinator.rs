//! One coordinator per open volume. Closing the host invalidates both the
//! network generation and the outstanding pairing before releasing the vault.
use std::{
    collections::{BTreeMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use iroh::{
    endpoint::{presets, Connection},
    Endpoint, EndpointAddr, EndpointId, SecretKey, TransportAddr,
};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use serde::{Deserialize, Serialize};
use serde_json::json;
use synap_engine::EngineLibrary;
use synap_store::DeviceId;
use tokio::{
    runtime::Handle,
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::{timeout, Instant},
};
use zeroize::Zeroizing;

use crate::{
    authenticate,
    identity::{self, Identity, Peer},
    meter::{Meter, Reading},
    pairing::{self, Pairing},
    reach::Reach,
    replicate, Membership, Role, ALPN,
};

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
    Reconnect,
    Invite {
        allow_invite: bool,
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
}

pub struct Coordinator {
    shared: Arc<Shared>,
    rt: Handle,
}

pub(crate) struct Shared {
    pub library: Arc<EngineLibrary>,
    dir: PathBuf,
    delivery: [u8; 32],
    key: Zeroizing<[u8; 32]>,
    state: Mutex<State>,
    changes: watch::Sender<u64>,
    pub reach: Reach,
    pub meter: Meter,
}

#[derive(Default)]
pub(crate) struct State {
    pub local: Option<Identity>,
    pub pairing: Option<Pairing>,
    pub endpoint: Option<Endpoint>,
    worker: Option<JoinHandle<()>>,
    pub generation: u64,
    links: BTreeMap<EndpointId, Link>,
    error: Option<&'static str>,
    closed: bool,
}

struct Link {
    state: &'static str,
    connection: Option<Connection>,
    last_sync: Option<u64>,
    retry: Instant,
    failures: u8,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            state: "offline",
            connection: None,
            last_sync: None,
            retry: Instant::now(),
            failures: 0,
        }
    }
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("pool state")
    }
    pub fn notify(&self) {
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
    }
    fn save(&self, id: &Identity) -> Result<(), String> {
        id.save(&self.dir, &self.key)
    }

    // Only a verified member can supply hints. Forwarded records may introduce a
    // new peer, never overwrite an existing peer's own address or display name.
    pub fn remember(
        &self,
        state: &mut State,
        direct: Peer,
        hints: Vec<Peer>,
    ) -> Result<(), String> {
        let local = state.local.as_ref().ok_or("未启用直连")?;
        let me = local.endpoint.public();
        let remote = direct.membership.device().endpoint;
        if remote == me {
            return Err("设备身份重复".into());
        }
        let changed = local.peers.get(&remote).is_none_or(|p| {
            p.name != direct.name
                || p.addresses != direct.addresses
                || p.membership.device() != direct.membership.device()
                || p.membership.role() != direct.membership.role()
        });
        if !changed
            && hints.iter().all(|p| {
                p.membership.device().endpoint == me
                    || local.peers.contains_key(&p.membership.device().endpoint)
            })
        {
            return Ok(());
        }
        let mut next = local.clone();
        next.peers.insert(remote, direct);
        for peer in hints {
            let id = peer.membership.device().endpoint;
            if id != me && next.peers.len() < MAX_PEERS {
                next.peers.entry(id).or_insert(peer);
            }
        }
        if next.peers.len() > MAX_PEERS {
            return Err("实验设备数量已达上限".into());
        }
        self.save(&next)?;
        state.local = Some(next);
        self.notify();
        Ok(())
    }
}

impl Coordinator {
    pub fn open(
        library: Arc<EngineLibrary>,
        dir: &Path,
        device: DeviceId,
        rt: Handle,
    ) -> Result<Self, String> {
        Self::open_with(library, dir, device, rt, Reach::default())
    }

    /// Open with an explicit contact policy.
    pub fn open_with(
        library: Arc<EngineLibrary>,
        dir: &Path,
        device: DeviceId,
        rt: Handle,
        reach: Reach,
    ) -> Result<Self, String> {
        let key = library.pool_storage_key().map_err(|_| "无法读取设备密钥")?;
        let delivery = *device.as_bytes();
        let local = Identity::load(dir, &key, delivery)?;
        let shared = Arc::new(Shared {
            library,
            dir: dir.into(),
            key,
            delivery,
            state: Mutex::new(State {
                local,
                ..State::default()
            }),
            changes: watch::channel(0).0,
            reach,
            meter: Meter::default(),
        });
        let this = Self { shared, rt };
        this.restart(&mut this.shared.lock());
        Ok(this)
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.shared.changes.subscribe()
    }

    /// Totals of the replication work done since the vault was opened.
    pub fn meter(&self) -> Reading {
        self.shared.meter.read()
    }

    fn restart(&self, state: &mut State) {
        state.stop_network(&self.rt);
        if let Some(id) = &state.local {
            if !id.paused && !state.closed {
                state.worker = Some(self.rt.spawn(network(
                    self.shared.clone(),
                    state.generation,
                    id.endpoint.clone(),
                )));
            }
        }
    }

    pub async fn command(&self, request: &str) -> Result<String, String> {
        let command: Command = serde_json::from_str(request).map_err(|_| "同步操作无效")?;
        if matches!(command, Command::Invite { .. }) {
            let mut changes = self.subscribe();
            timeout(Duration::from_secs(8), async {
                loop {
                    {
                        let s = self.shared.lock();
                        if s.closed
                            || s.endpoint.is_some()
                            || s.worker.is_none()
                            || s.error.is_some()
                        {
                            break;
                        }
                    }
                    if changes.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await
            .map_err(|_| "直连尚未就绪，请重试")?;
        }
        let mut s = self.shared.lock();
        if s.closed {
            return Err("资料库已关闭".into());
        }
        let mut invitation = None;
        match command {
            Command::Status => return Ok(s.response(None)),
            Command::Enable { name } => {
                if s.local.is_some() {
                    return Err("本机已启用设备直连".into());
                }
                let local = Identity::new(name, self.shared.delivery)?;
                self.shared.save(&local)?;
                s.local = Some(local);
                self.restart(&mut s);
            }
            Command::Pause { .. } | Command::Rename { .. } | Command::Reconnect => {
                if s.pairing.as_ref().is_some_and(Pairing::active) {
                    return Err("请先完成或取消配对".into());
                }
                let mut next = s.local.clone().ok_or("未启用直连")?;
                match command {
                    Command::Pause { paused } => next.paused = paused,
                    Command::Rename { ref name } => next.name = identity::name(name)?,
                    _ => (),
                }
                if !matches!(command, Command::Reconnect) {
                    self.shared.save(&next)?;
                }
                s.local = Some(next);
                self.restart(&mut s);
            }
            Command::Cancel => {
                s.pairing.take();
            }
            Command::Confirm { code } => s.pairing.as_mut().ok_or("配对已结束")?.confirm(&code)?,
            Command::Invite { allow_invite } => {
                s.check_pairing()?;
                invitation = Some(pairing::invite(
                    &self.shared,
                    &mut s,
                    &self.rt,
                    allow_invite,
                )?);
            }
            Command::Join {
                invitation: ticket,
                name,
                directory,
            } => {
                s.check_pairing()?;
                pairing::join(&self.shared, &mut s, &self.rt, &ticket, name, directory)?;
            }
        }
        self.shared.notify();
        Ok(s.response(invitation))
    }
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        let mut s = self.shared.lock();
        s.closed = true;
        s.pairing.take();
        s.stop_network(&self.rt);
        self.shared.notify();
    }
}

impl State {
    fn check_pairing(&self) -> Result<(), String> {
        if self.pairing.as_ref().is_some_and(Pairing::active) {
            return Err("已有正在进行的配对".into());
        }
        if self.local.as_ref().is_some_and(|id| id.paused) {
            return Err("请先恢复设备直连".into());
        }
        Ok(())
    }
    fn stop_network(&mut self, rt: &Handle) {
        self.generation += 1;
        self.error = None;
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
        for link in self.links.values_mut() {
            if let Some(conn) = link.connection.take() {
                conn.close(0u32.into(), b"paused");
            }
            *link = Link {
                last_sync: link.last_sync,
                ..Link::default()
            };
        }
        // Aborting the worker alone can drop the socket before QUIC delivers
        // CONNECTION_CLOSE. Drain independently of the worker and the vault.
        if let Some(endpoint) = self.endpoint.take() {
            rt.spawn(async move { endpoint.close().await });
        }
    }
    fn response(&self, invitation: Option<String>) -> String {
        let local = self.local.as_ref();
        let devices: Vec<_> = local.into_iter().flat_map(|id| &id.peers).map(|(key, peer)| {
            let link = self.links.get(key);
            json!({"id":key.to_string(),"name":peer.name,"state":link.map_or("offline",|l| l.state),"last_sync":link.and_then(|l| l.last_sync),"can_invite":peer.membership.role()==Role::Introducer})
        }).collect();
        let mut result = json!({"pool":{
            "enabled":local.is_some(), "paused":local.is_some_and(|l| l.paused),
            "can_invite":local.is_some_and(|l| l.membership.role()==Role::Introducer),
            "name":local.map(|l| &l.name),"device_id":local.map(|l| l.endpoint.public().to_string()),
            "id":local.map(|l| blake3::hash(l.membership.pool().root().as_bytes()).to_hex().to_string()),
            "devices":devices,"error":self.error,"pairing":self.pairing.as_ref().map(Pairing::status)
        }});
        if let Some(ticket) = invitation {
            result["invitation"] = ticket.into();
        }
        result.to_string()
    }
}

const MAX_PEERS: usize = 64;
const CONNECT: Duration = Duration::from_secs(10);

pub(crate) fn addresses(ep: &Endpoint) -> Vec<SocketAddr> {
    let mut addresses: Vec<_> = ep.addr().ip_addrs().copied().take(16).collect();
    if addresses.is_empty() {
        for mut addr in ep.bound_sockets() {
            if addr.ip().is_unspecified() {
                addr.set_ip(if addr.is_ipv4() {
                    std::net::Ipv4Addr::LOCALHOST.into()
                } else {
                    std::net::Ipv6Addr::LOCALHOST.into()
                });
            }
            addresses.push(addr);
        }
    }
    addresses
}

pub(crate) fn target(id: EndpointId, addresses: &[SocketAddr]) -> EndpointAddr {
    EndpointAddr::from_parts(id, addresses.iter().copied().map(TransportAddr::Ip))
}

pub(crate) fn listener(reach: &Reach) -> iroh::endpoint::Builder {
    let builder = Endpoint::builder(presets::Minimal);
    if reach.loopback_only {
        builder
            .clear_ip_transports()
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0))
            .expect("loopback address")
    } else {
        builder
    }
}

async fn network(shared: Arc<Shared>, generation: u64, secret: SecretKey) {
    let endpoint = listener(&shared.reach)
        .secret_key(secret)
        .alpns(vec![ALPN.to_vec(), pairing::ALPN.to_vec()])
        .bind()
        .await;
    let ep = match endpoint {
        Ok(ep) => ep,
        Err(_) => {
            let mut s = shared.lock();
            if s.generation == generation {
                s.error = Some("无法启动局域网直连，请检查网络后重连");
                shared.notify();
            }
            return;
        }
    };
    if shared.reach.lan_discovery {
        if let (Ok(lookup), Ok(mdns)) = (
            ep.address_lookup(),
            MdnsAddressLookup::builder()
                .service_name("synap-pool-v1")
                .build(ep.id()),
        ) {
            lookup.add(mdns);
        }
    }
    {
        let mut s = shared.lock();
        if s.generation != generation {
            return;
        }
        s.endpoint = Some(ep.clone());
        shared.notify();
    }
    let mut tasks = JoinSet::new();
    let mut dialing = HashSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if let Ok(Some(id)) = result { dialing.remove(&id); }
            }
            incoming = ep.accept() => {
                let Some(incoming) = incoming else { break };
                if tasks.len() >= MAX_PEERS*2 { incoming.refuse(); continue }
                let shared = shared.clone();
                tasks.spawn(async move {
                    if let Ok(Ok(conn)) = timeout(CONNECT,async { incoming.await }).await {
                        if conn.alpn()==pairing::ALPN { pairing::accept(&shared,generation,conn).await; }
                        else if shared.reach.permits(conn.remote_id()) { session(&shared,generation,conn,false).await; }
                    }
                    None
                });
            }
            _ = tick.tick() => {
                let mut s = shared.lock();
                if s.generation != generation { return }
                let State {local,links,..} = &mut *s;
                let Some(local) = local else { return };
                for (&id,peer) in &local.peers {
                    let link = links.entry(id).or_default();
                    if link.connection.is_some() || link.retry > Instant::now() || !shared.reach.permits(id) || !dialing.insert(id) { continue }
                    if link.failures == 0 { link.state = "connecting"; shared.notify(); }
                    let addr = target(id,&peer.addresses);
                    let shared = shared.clone();
                    let ep = ep.clone();
                    tasks.spawn(async move {
                        if let Ok(Ok(conn)) = timeout(CONNECT,ep.connect(addr,ALPN)).await {
                            session(&shared,generation,conn,true).await;
                        }
                        let mut s = shared.lock();
                        if s.generation == generation {
                            let link = s.links.entry(id).or_default();
                            if link.connection.is_none() {
                                link.failures = link.failures.saturating_add(1);
                                link.retry = Instant::now()+Duration::from_secs(1 << link.failures.min(5));
                                if link.state == "connecting" { link.state = "offline"; shared.notify(); }
                            }
                        }
                        Some(id)
                    });
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Contact {
    pub name: String,
    pub addresses: Vec<SocketAddr>,
    pub chain: Vec<u8>,
}

impl Contact {
    pub fn verified(self, pool: crate::Pool) -> Result<Peer, String> {
        if self.addresses.len() > 16 {
            return Err("设备地址过多".into());
        }
        Ok(Peer {
            name: identity::name(&self.name)?,
            addresses: self.addresses,
            membership: pool.verify(&self.chain).map_err(|_| "设备凭据无效")?,
        })
    }
}

pub(crate) fn contacts(local: &Identity, ep: &Endpoint) -> Vec<Contact> {
    std::iter::once(Contact {
        name: local.name.clone(),
        addresses: addresses(ep),
        chain: local.membership.to_bytes(),
    })
    .chain(local.peers.values().map(|p| Contact {
        name: p.name.clone(),
        addresses: p.addresses.clone(),
        chain: p.membership.to_bytes(),
    }))
    .collect()
}

pub(crate) fn verify_directory(
    directory: Vec<Contact>,
    member: &Membership,
) -> Result<(Peer, Vec<Peer>), String> {
    if directory.is_empty() || directory.len() > MAX_PEERS + 1 {
        return Err("设备清单无效".into());
    }
    let mut peers = directory.into_iter().map(|c| c.verified(member.pool()));
    let first = peers.next().unwrap()?;
    if first.membership.to_bytes() != member.to_bytes() {
        return Err("对方身份不符".into());
    }
    Ok((first, peers.collect::<Result<_, _>>()?))
}

async fn greet(
    shared: &Shared,
    generation: u64,
    conn: &Connection,
) -> Result<(Peer, Vec<Peer>), String> {
    let (membership, signer) = {
        let s = shared.lock();
        if s.generation != generation {
            return Err("已断开".into());
        }
        let id = s.local.as_ref().ok_or("未启用")?;
        (id.membership.clone(), id.signer.clone())
    };
    let remote = authenticate(conn, &membership, &signer)
        .await
        .map_err(|_| "身份核验失败")?;
    let directory = {
        let s = shared.lock();
        if s.generation != generation {
            return Err("已断开".into());
        }
        contacts(
            s.local.as_ref().ok_or("未启用")?,
            s.endpoint.as_ref().ok_or("已断开")?,
        )
    };
    let write = async {
        let mut tx = conn.open_uni().await.map_err(|_| "无法发送清单")?;
        pairing::write(&mut tx, &directory).await?;
        tx.finish().map_err(|_| String::from("无法发送清单"))
    };
    let read = async {
        let mut rx = conn.accept_uni().await.map_err(|_| "无法读取清单")?;
        verify_directory(pairing::read(&mut rx).await?, &remote)
    };
    let (_, peers) = tokio::try_join!(write, read)?;
    Ok(peers)
}

// Use the endpoint-id tie-break only for competing dials to the same listener.
// A restarted peer can authenticate from a new port before the old QUIC link
// times out. Empty address lists don't establish that the listener changed.
fn same_listener(previous: &[SocketAddr], current: &[SocketAddr]) -> bool {
    previous.is_empty() || current.is_empty() || previous.iter().any(|addr| current.contains(addr))
}

async fn session(shared: &Shared, generation: u64, conn: Connection, outgoing: bool) {
    let id = conn.remote_id();
    let greeting = timeout(CONNECT, greet(shared, generation, &conn)).await;
    {
        let mut s = shared.lock();
        if s.generation != generation {
            return;
        }
        let Ok(Ok((peer, hints))) = greeting else {
            if let Some(link) = s.links.get_mut(&id).filter(|l| l.connection.is_none()) {
                link.state = "error";
                shared.notify();
            }
            return;
        };
        let preferred = s
            .endpoint
            .as_ref()
            .is_some_and(|ep| (ep.id() < id) == outgoing);
        if !preferred
            && s.links
                .get(&id)
                .and_then(|link| link.connection.as_ref())
                .is_some_and(|old| old.close_reason().is_none())
            && s.local
                .as_ref()
                .and_then(|local| local.peers.get(&id))
                .is_some_and(|old| same_listener(&old.addresses, &peer.addresses))
        {
            return;
        }
        if shared.remember(&mut s, peer, hints).is_err() {
            s.error = Some("无法保存设备清单");
            shared.notify();
            return;
        }
        let link = s.links.entry(id).or_default();
        if let Some(old) = link.connection.replace(conn.clone()) {
            old.close(0u32.into(), b"duplicate");
        }
        link.state = "syncing";
        link.failures = 0;
        shared.notify();
    }
    let update = |state: &'static str| {
        let mut s = shared.lock();
        if s.generation != generation {
            return;
        }
        if let Some(link) = s.links.get_mut(&id).filter(|l| {
            l.connection
                .as_ref()
                .is_some_and(|c| c.stable_id() == conn.stable_id())
        }) {
            link.state = state;
            if state == "live" {
                link.last_sync = Some(now());
            }
            if matches!(state, "offline" | "error") {
                link.connection = None;
            }
            shared.notify();
        }
    };
    let result = replicate::run(
        &conn,
        &shared.library,
        &shared.reach,
        &shared.meter,
        |ready| update(if ready { "live" } else { "syncing" }),
    )
    .await;
    update(if result.is_err() && conn.close_reason().is_none() {
        "error"
    } else {
        "offline"
    });
}

#[cfg(test)]
mod tests {
    use super::same_listener;
    use std::net::SocketAddr;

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
