//! Adding one device. This is a separate protocol from replication.
//!
//! The invitation pins the issuer's endpoint and pool; the bearer must also
//! prove a fresh signing key on this TLS channel. Neither side issues a
//! credential or publishes a copy on code display alone.
//!
//! Three things happen in this order and are reported apart, because the
//! process can stop between any two of them: both people confirm, the device is
//! admitted, and its copy is complete. The invitation only expires before the
//! first; a large copy may take as long as it keeps moving.
use std::{
    net::SocketAddr,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use iroh::{
    endpoint::{Connection, ConnectionError, RecvStream, SendStream},
    EndpointId, SecretKey,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use synap_engine::{config::VaultConfig, vault::VOLUME_FILE};
use synap_store::{DeviceId, MasterCustody, Volume};
use tokio::{runtime::Handle, sync::oneshot, task::JoinHandle, time::timeout};
use zeroize::Zeroizing;

use crate::{
    bootstrap,
    coordinator::{now, Shared, State},
    directory::{self, addresses, target, Contact},
    evidence::{self, Evidence, Granted},
    identity::{self, Identity, Peer},
    links,
    reach::{Outcome, Step},
    Device, Pool, Role, Trouble,
};

/// Changes together with the replication protocol, so that a device is never
/// admitted into a pool it could not talk to afterwards.
pub const ALPN: &[u8] = b"synap/pair/2";
const PREFIX: &str = "synap2:";
/// Invitations of builds that speak the previous protocol.
const OLD_PREFIX: &str = "synap1:";
/// Longer than any invitation this protocol hands out.
const LONGEST: u64 = 600_000;
/// Tolerated clock difference between the two devices.
const SKEW: u64 = 30_000;
/// For steps that need no person.
const STEP: Duration = Duration::from_secs(15);
const MAX_PACKET: usize = 2 * 1024 * 1024;

// Close codes. Without them the other side could only say "connection lost".
const CANCELLED: u32 = 2;
const NOT_INVITED: u32 = 3;
const EXPIRED: u32 = 4;

#[derive(Serialize, Deserialize)]
struct Ticket {
    endpoint: [u8; 32],
    root: [u8; 32],
    epoch: NonZeroU64,
    role: Role,
    addresses: Vec<SocketAddr>,
    secret: [u8; 32],
    expires: u64,
}

#[derive(Serialize, Deserialize)]
struct Applicant {
    name: String,
    signing: [u8; 32],
    delivery: [u8; 32],
}
#[derive(Serialize, Deserialize)]
struct Request {
    applicant: Applicant,
    proof: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
struct Issuer {
    directory: Vec<Contact>,
    proof: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
struct Grant {
    chain: Vec<u8>,
    sealed: Vec<u8>,
}

pub(crate) async fn write(tx: &mut SendStream, value: &impl Serialize) -> Result<(), Trouble> {
    let bytes = postcard::to_allocvec(value).map_err(|_| Trouble::Protocol)?;
    if bytes.len() > MAX_PACKET {
        return Err(Trouble::Protocol);
    }
    let prefix = (bytes.len() as u32).to_be_bytes();
    tx.write_all(&prefix)
        .await
        .map_err(|_| Trouble::Unreachable)?;
    tx.write_all(&bytes).await.map_err(|_| Trouble::Unreachable)
}

pub(crate) async fn read<T: DeserializeOwned>(rx: &mut RecvStream) -> Result<T, Trouble> {
    let mut len = [0; 4];
    rx.read_exact(&mut len)
        .await
        .map_err(|_| Trouble::Unreachable)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_PACKET {
        return Err(Trouble::Protocol);
    }
    let mut bytes = vec![0; len];
    rx.read_exact(&mut bytes)
        .await
        .map_err(|_| Trouble::Unreachable)?;
    decode(&bytes).ok_or(Trouble::Protocol)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    match postcard::take_from_bytes(bytes) {
        Ok((value, [])) => Some(value),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// The invitation is out and nobody has used it.
    Inviting,
    /// Two devices found each other and are proving who they are.
    Joining,
    /// Both show the same digits.
    Confirm,
    /// Confirmed here, not yet on the other side.
    Waiting,
    /// Admitted. The first copy is on its way.
    Copying {
        done: usize,
        total: usize,
    },
    /// Everything arrived and is being checked before the copy appears.
    Installing,
    Complete,
    Failed(Trouble),
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Inviting => "inviting",
            Self::Joining => "joining",
            Self::Confirm => "confirm",
            Self::Waiting => "waiting",
            Self::Copying { .. } => "copying",
            Self::Installing => "installing",
            Self::Complete => "complete",
            Self::Failed(_) => "error",
        }
    }
}

pub(crate) struct Pairing {
    id: u64,
    outgoing: bool,
    stage: Stage,
    /// Until both sides confirmed.
    expires: Option<u64>,
    peer: Option<String>,
    code: Option<String>,
    directory: Option<PathBuf>,
    approve: Option<oneshot::Sender<()>>,
    // Only an unclaimed invitation has a ticket. Never part of status.
    ticket: Option<Ticket>,
    task: Option<JoinHandle<()>>,
    connection: Option<Connection>,
}

impl Drop for Pairing {
    fn drop(&mut self) {
        if self.active() {
            if let Some(conn) = self.connection.take() {
                conn.close(CANCELLED.into(), b"cancelled");
            }
        }
        // An already published copy may still be sending its last word.
        if self.outgoing || self.stage != Stage::Complete {
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }
}

impl Pairing {
    fn new(outgoing: bool, expires: u64) -> Self {
        Self {
            id: rand::random(),
            outgoing,
            stage: if outgoing {
                Stage::Inviting
            } else {
                Stage::Joining
            },
            expires: Some(expires),
            peer: None,
            code: None,
            directory: None,
            approve: None,
            ticket: None,
            task: None,
            connection: None,
        }
    }

    pub fn active(&self) -> bool {
        !matches!(self.stage, Stage::Complete | Stage::Failed(_))
    }

    pub fn status(&self) -> serde_json::Value {
        let progress = match self.stage {
            Stage::Copying { done, total } => Some(json!({"done": done, "total": total})),
            _ => None,
        };
        let trouble = match self.stage {
            Stage::Failed(trouble) => Some(trouble),
            _ => None,
        };
        json!({
            "state": self.stage.name(),
            "outgoing": self.outgoing,
            "peer_name": self.peer,
            "code": self.code,
            "directory": self.directory,
            "expires_at": self.expires,
            "progress": progress,
            "trouble": trouble,
        })
    }

    pub fn confirm(&mut self, code: &str) -> Result<(), Trouble> {
        if self.expires.is_some_and(|at| now() >= at) {
            return Err(Trouble::Expired);
        }
        if self.stage != Stage::Confirm || self.code.as_deref() != Some(code) {
            return Err(Trouble::Code);
        }
        let approve = self.approve.take().ok_or(Trouble::Cancelled)?;
        approve.send(()).map_err(|()| Trouble::Cancelled)?;
        self.code = None;
        self.stage = Stage::Waiting;
        Ok(())
    }

    fn finish(&mut self, result: Result<(), Trouble>) {
        self.stage = match result {
            Ok(()) => Stage::Complete,
            Err(trouble) => Stage::Failed(trouble),
        };
        let conn = self.connection.take();
        if let (Some(conn), Err(Trouble::Expired)) = (conn, result) {
            // Otherwise the other person reads that this device is unreachable.
            conn.close(EXPIRED.into(), b"expired");
        }
        self.code = None;
        self.approve = None;
        self.ticket = None;
        self.expires = None;
    }
}

/// The pairing a task belongs to, unless it was cancelled or ran out.
fn current(s: &mut State, id: u64) -> Result<&mut Pairing, Trouble> {
    let pairing = s.pairing.as_mut().filter(|p| p.id == id && p.active());
    let pairing = pairing.ok_or(Trouble::Cancelled)?;
    if pairing.expires.is_some_and(|at| now() >= at) {
        return Err(Trouble::Expired);
    }
    Ok(pairing)
}

fn advance(shared: &Shared, id: u64, stage: Stage) -> Result<(), Trouble> {
    current(&mut shared.lock(), id)?.stage = stage;
    shared.notify();
    Ok(())
}

fn finish(shared: &Shared, id: u64, result: Result<(), Trouble>) {
    let mut s = shared.lock();
    if let Some(pairing) = s.pairing.as_mut().filter(|p| p.id == id && p.active()) {
        pairing.finish(result);
        shared.notify();
    }
}

/// What a lost connection really meant, if the other side said so.
fn explain(conn: &Connection, trouble: Trouble) -> Trouble {
    match conn.close_reason() {
        Some(ConnectionError::ApplicationClosed(close)) if trouble == Trouble::Unreachable => {
            match close.error_code.into_inner() as u32 {
                CANCELLED => Trouble::Cancelled,
                NOT_INVITED => Trouble::Invitation,
                EXPIRED => Trouble::Expired,
                _ => trouble,
            }
        }
        _ => trouble,
    }
}

pub fn invite(
    shared: &Arc<Shared>,
    s: &mut State,
    rt: &Handle,
    allow: bool,
) -> Result<String, Trouble> {
    let local = s.local.as_ref().ok_or(Trouble::Disabled)?;
    if local.membership.role() != Role::Introducer {
        return Err(Trouble::NoInviteRight);
    }
    if local.peers.len() >= directory::MAX_PEERS {
        return Err(Trouble::Full);
    }
    let ep = s.network.as_ref().and_then(|n| n.endpoint.as_ref());
    let ep = ep.ok_or(Trouble::NotReady)?;
    let pool = local.membership.pool();
    let lasts = shared.reach.pace.invitation;
    let expires = now() + lasts.as_millis() as u64;
    let mut p = Pairing::new(true, expires);
    let ticket = Ticket {
        endpoint: *ep.id().as_bytes(),
        root: pool.root().to_bytes(),
        epoch: pool.epoch(),
        addresses: addresses(ep),
        secret: rand::random(),
        expires,
        role: if allow {
            Role::Introducer
        } else {
            Role::Replica
        },
    };
    let encoded = Zeroizing::new(postcard::to_allocvec(&ticket).map_err(|_| Trouble::Protocol)?);
    let text = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(&*encoded));
    let id = p.id;
    let shared = shared.clone();
    p.ticket = Some(ticket);
    p.task = Some(rt.spawn(async move {
        tokio::time::sleep(lasts).await;
        let mut s = shared.lock();
        let waiting = s.pairing.as_mut().filter(|p| p.id == id && p.active());
        if let Some(p) = waiting.filter(|p| p.expires.is_some()) {
            p.finish(Err(Trouble::Expired));
            shared.notify();
        }
    }));
    s.pairing = Some(p);
    Ok(text)
}

pub fn join(
    shared: &Arc<Shared>,
    s: &mut State,
    rt: &Handle,
    text: &str,
    name: &str,
    dir: PathBuf,
) -> Result<(), Trouble> {
    let name = identity::name(name)?;
    let text = text.trim();
    if text.starts_with(OLD_PREFIX) {
        return Err(Trouble::Version);
    }
    let raw = text
        .strip_prefix(PREFIX)
        .filter(|v| v.len() <= 4096)
        .ok_or(Trouble::Invitation)?;
    let bytes = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(raw)
            .map_err(|_| Trouble::Invitation)?,
    );
    let ticket: Ticket = decode(&bytes).ok_or(Trouble::Invitation)?;
    let remaining = ticket.expires.saturating_sub(now());
    if remaining == 0 {
        return Err(Trouble::Expired);
    }
    if remaining > LONGEST + SKEW || ticket.addresses.is_empty() || ticket.addresses.len() > 16 {
        return Err(Trouble::Invitation);
    }
    if !dir.is_absolute()
        || !dir.parent().is_some_and(Path::is_dir)
        || dir.file_name().is_none()
        || dir.try_exists().map_err(|_| Trouble::Place)?
    {
        return Err(Trouble::Place);
    }
    let mut p = Pairing::new(false, ticket.expires);
    p.directory = Some(dir.clone());
    let id = p.id;
    let shared = shared.clone();
    p.task = Some(rt.spawn(async move {
        let result = receive(&shared, id, ticket, name, dir).await;
        finish(&shared, id, result);
    }));
    s.pairing = Some(p);
    Ok(())
}

// Both the invitation secret and TLS channel are required. Signatures use
// separate directions; the code binds the final issuer chain too.
fn binding(
    conn: &Connection,
    ticket: &Ticket,
    applicant: &Applicant,
    client: EndpointId,
) -> Result<[u8; 32], Trouble> {
    let mut exporter = [0; 32];
    conn.export_keying_material(&mut exporter, b"synap/pair/1/channel", client.as_bytes())
        .map_err(|_| Trouble::Unreachable)?;
    let input = postcard::to_allocvec(&(ticket, applicant, exporter));
    let input = Zeroizing::new(input.map_err(|_| Trouble::Protocol)?);
    Ok(*blake3::keyed_hash(&ticket.secret, &input).as_bytes())
}

fn context(binding: [u8; 32], issuer: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key("synap/pair/1/issuer");
    hash.update(&binding).update(issuer);
    *hash.finalize().as_bytes()
}

fn verify(key: VerifyingKey, data: &[u8], proof: &[u8]) -> Result<(), Trouble> {
    let signature = Signature::try_from(proof).map_err(|_| Trouble::Identity)?;
    key.verify_strict(data, &signature)
        .map_err(|_| Trouble::Identity)
}

/// Show the digits and wait for the person in front of this device.
async fn approve(
    shared: &Shared,
    id: u64,
    conn: &Connection,
    name: String,
    ctx: [u8; 32],
) -> Result<(), Trouble> {
    let (tx, rx) = oneshot::channel();
    let left = {
        let mut s = shared.lock();
        let p = current(&mut s, id)?;
        let digits = u32::from_be_bytes(ctx[..4].try_into().unwrap()) % 1_000_000;
        p.peer = Some(name);
        p.stage = Stage::Confirm;
        p.code = Some(format!("{digits:06}"));
        p.approve = Some(tx);
        shared.notify();
        until(p.expires)
    };
    tokio::select! {
        _ = conn.closed() => Err(Trouble::Unreachable),
        answer = timeout(left, rx) => match answer {
            Ok(approved) => approved.map_err(|_| Trouble::Cancelled),
            Err(_) => Err(Trouble::Expired),
        }
    }
}

fn until(expires: Option<u64>) -> Duration {
    Duration::from_millis(expires.map_or(0, |at| at.saturating_sub(now())))
}

/// A stranger cannot consume an invitation merely by connecting.
pub async fn accept(shared: &Shared, generation: u64, conn: Connection) {
    let claim = match timeout(STEP, claim(shared, generation, &conn)).await {
        Ok(Ok(claim)) => claim,
        refused => {
            if let Ok(Err(Trouble::Invitation)) = refused {
                conn.close(NOT_INVITED.into(), b"invitation is not valid");
            }
            return;
        }
    };
    let id = claim.id;
    let result = issue(shared, &conn, claim).await;
    finish(shared, id, result.map_err(|t| explain(&conn, t)));
    conn.close(0u32.into(), b"pairing finished");
}

/// Someone who holds the invitation, on the other end of this channel.
struct Claim {
    tx: SendStream,
    rx: RecvStream,
    device: Device,
    name: String,
    binding: [u8; 32],
    role: Role,
    id: u64,
    expires: u64,
}

async fn claim(shared: &Shared, generation: u64, conn: &Connection) -> Result<Claim, Trouble> {
    let (tx, mut rx) = conn.accept_bi().await.map_err(|_| Trouble::Unreachable)?;
    let Request { applicant, proof } = read(&mut rx).await?;
    let name = identity::name(&applicant.name).map_err(|_| Trouble::Protocol)?;
    let device = Device {
        endpoint: conn.remote_id(),
        signing: VerifyingKey::from_bytes(&applicant.signing).map_err(|_| Trouble::Identity)?,
        delivery: applicant.delivery,
    };
    let claimed = shared.change(generation, |s| {
        let p = s.pairing.as_mut().ok_or(Trouble::Invitation)?;
        let ticket = p.ticket.as_ref().filter(|v| v.expires > now());
        let ticket = ticket.ok_or(Trouble::Invitation)?;
        let binding = binding(conn, ticket, &applicant, device.endpoint)?;
        verify(device.signing, &binding, &proof).map_err(|_| Trouble::Invitation)?;
        let ticket = p.ticket.take().ok_or(Trouble::Invitation)?;
        p.stage = Stage::Joining;
        p.connection = Some(conn.clone());
        Ok((binding, ticket.role, p.id, ticket.expires))
    });
    let (binding, role, id, expires) = claimed.ok_or(Trouble::Cancelled)??;
    Ok(Claim {
        tx,
        rx,
        device,
        name,
        binding,
        role,
        id,
        expires,
    })
}

async fn issue(shared: &Shared, conn: &Connection, claim: Claim) -> Result<(), Trouble> {
    let Claim {
        mut tx,
        mut rx,
        device,
        name,
        binding,
        role,
        id,
        expires,
    } = claim;
    let (issuer, ctx) = {
        let mut s = shared.lock();
        current(&mut s, id)?;
        let local = s.local.as_ref().ok_or(Trouble::Cancelled)?;
        let ep = s.network.as_ref().and_then(|n| n.endpoint.as_ref());
        let directory = directory::contacts(local, ep.ok_or(Trouble::Cancelled)?);
        let ctx = context(binding, &directory[0].chain);
        let proof = local.signer.sign(&ctx).to_bytes().to_vec();
        (Issuer { directory, proof }, ctx)
    };
    write(&mut tx, &issuer).await?;
    approve(shared, id, conn, name.clone(), ctx).await?;
    let confirmed = timeout(until(Some(expires)), read::<bool>(&mut rx)).await;
    if !confirmed.map_err(|_| Trouble::Expired)?? {
        return Err(Trouble::Cancelled);
    }
    let member = {
        let mut s = shared.lock();
        // Both people agreed in time. What follows is not up to them.
        current(&mut s, id)?.expires = None;
        let local = s.local.as_ref().ok_or(Trouble::Cancelled)?;
        let member = local.membership.delegate(&local.signer, device, role);
        member.map_err(|_| Trouble::Identity)?
    };
    let library = shared.library.clone();
    let sealed = tokio::task::spawn_blocking(move || {
        library.seal_pool_key(DeviceId::from_bytes(device.delivery), ctx.to_vec())
    })
    .await
    .map_err(|_| Trouble::Closed)?
    .map_err(|_| Trouble::Storage)?;
    {
        // From here on the device may hold a valid credential, whatever this
        // side gets to hear about it. Write that down before letting go of it.
        let mut s = shared.lock();
        current(&mut s, id)?.stage = Stage::Copying { done: 0, total: 0 };
        let granted = Granted {
            name: name.clone(),
            at: now(),
        };
        s.evidence.grant(device.endpoint, granted);
        shared.save_evidence(&s.evidence)?;
        shared.notify();
    }
    let handover = async {
        let chain = member.to_bytes();
        write(&mut tx, &Grant { chain, sealed }).await?;
        let root = bootstrap::send(&shared.library, &mut tx, &|done, total| {
            advance(shared, id, Stage::Copying { done, total }).is_ok()
        })
        .await
        .map_err(|_| Trouble::Copy)?;
        let installed = read::<bool>(&mut rx).await?;
        installed.then_some(root).ok_or(Trouble::Copy)
    };
    let root = handover.await.map_err(|_| Trouble::Handover)?;
    let mut s = shared.lock();
    current(&mut s, id)?;
    // This was the first meeting, and it ended with the other side's word that
    // it stored everything it was sent.
    s.evidence.met(device.endpoint, now());
    s.confirmed.push((device.endpoint, root, now()));
    let peer = Peer {
        name,
        membership: member,
        addresses: Vec::new(),
    };
    shared.learn(&mut s, peer, Vec::new())
}

async fn receive(
    shared: &Shared,
    id: u64,
    ticket: Ticket,
    name: String,
    dir: PathBuf,
) -> Result<(), Trouble> {
    let remote = EndpointId::from_bytes(&ticket.endpoint).map_err(|_| Trouble::Invitation)?;
    let key = SecretKey::generate();
    let ep = links::listen(&shared.reach, &key, None, Vec::new()).await?;
    let connecting = ep.connect(target(remote, &ticket.addresses), ALPN);
    let conn = timeout(STEP, connecting).await;
    let conn = conn
        .map_err(|_| Trouble::Unreachable)?
        .map_err(|_| Trouble::Unreachable)?;
    current(&mut shared.lock(), id)?.connection = Some(conn.clone());
    let result = install(shared, id, &conn, key, ticket, name, dir).await;
    let result = result.map_err(|t| explain(&conn, t));
    if let Err(trouble) = result {
        finish(shared, id, Err(trouble));
    }
    ep.close().await;
    result
}

async fn install(
    shared: &Shared,
    id: u64,
    conn: &Connection,
    key: SecretKey,
    ticket: Ticket,
    name: String,
    dir: PathBuf,
) -> Result<(), Trouble> {
    let root = VerifyingKey::from_bytes(&ticket.root).map_err(|_| Trouble::Invitation)?;
    let pool = Pool::new(root, ticket.epoch).map_err(|_| Trouble::Invitation)?;
    let signer = identity::signing_key();
    let (mut tx, mut rx) = conn.open_bi().await.map_err(|_| Trouble::Unreachable)?;
    let parent = dir.parent().ok_or(Trouble::Place)?.to_owned();
    let (tmp, mut created) = tokio::task::spawn_blocking(move || {
        let tmp = tempfile::Builder::new()
            .prefix(".synap-joining-")
            .tempdir_in(parent)
            .map_err(|_| Trouble::Place)?;
        let volume = Volume::create(&tmp.path().join(VOLUME_FILE), MasterCustody::Embedded)
            .map_err(|_| Trouble::Storage)?;
        Ok::<_, Trouble>((tmp, volume))
    })
    .await
    .map_err(|_| Trouble::Closed)??;
    let delivery = *created.volume.device_id().as_bytes();
    let applicant = Applicant {
        name: name.clone(),
        signing: signer.verifying_key().to_bytes(),
        delivery,
    };
    let binding = binding(conn, &ticket, &applicant, key.public())?;
    let proof = signer.sign(&binding).to_bytes().to_vec();
    write(&mut tx, &Request { applicant, proof }).await?;
    let issuer = timeout(STEP, read::<Issuer>(&mut rx)).await;
    let issuer = issuer.map_err(|_| Trouble::Unreachable)??;
    let chain = &issuer.directory.first().ok_or(Trouble::Protocol)?.chain;
    let member = pool.verify(chain).map_err(|_| Trouble::Identity)?;
    if *member.device().endpoint.as_bytes() != ticket.endpoint || member.role() != Role::Introducer
    {
        return Err(Trouble::Identity);
    }
    let ctx = context(binding, chain);
    verify(member.device().signing, &ctx, &issuer.proof)?;
    let (first, others) = directory::verify(issuer.directory, &member)?;
    approve(shared, id, conn, first.name.clone(), ctx).await?;
    write(&mut tx, &true).await?;
    // The person at the other device has until the invitation runs out.
    let left = until(Some(ticket.expires)) + STEP;
    let grant = timeout(left, read::<Grant>(&mut rx)).await;
    let grant = grant.map_err(|_| Trouble::Expired)??;
    {
        let mut s = shared.lock();
        let p = s.pairing.as_mut().filter(|p| p.id == id && p.active());
        let p = p.ok_or(Trouble::Cancelled)?;
        p.expires = None;
        p.stage = Stage::Copying { done: 0, total: 0 };
        shared.notify();
    }
    let membership = pool.verify(&grant.chain).map_err(|_| Trouble::Identity)?;
    let own = Device {
        signing: signer.verifying_key(),
        endpoint: key.public(),
        delivery,
    };
    if membership.device() != own || membership.role() != ticket.role {
        return Err(Trouble::Identity);
    }
    let peers = std::iter::once(first)
        .chain(others)
        .map(|p| (p.membership.device().endpoint, p))
        .collect();
    let identity = Identity {
        name,
        paused: false,
        membership,
        signer,
        endpoint: key,
        peers,
        owner: None,
    };
    let issuer = DeviceId::from_bytes(member.device().delivery);
    created
        .volume
        .install_pool_key(&created.master, &issuer, &ctx, &grant.sealed)
        .map_err(|_| Trouble::Identity)?;
    let storage = created.volume.pool_storage_key();
    let inviter = conn.remote_id();
    let root = bootstrap::receive(created.volume, &mut rx, &|done, total| {
        if shared.reach.at(inviter, Step::Received { frames: done }) == Outcome::Cut {
            conn.close(0u32.into(), b"cut");
        }
        let stage = if done < total {
            Stage::Copying { done, total }
        } else {
            Stage::Installing
        };
        advance(shared, id, stage).is_ok() && conn.close_reason().is_none()
    })
    .await
    .map_err(|_| Trouble::Copy)?;
    identity.save(tmp.path(), &storage)?;
    // Losing this only loses an answer.
    let _ = Evidence::of_copy(inviter, root, now()).save(&evidence::file(
        tmp.path(),
        &storage,
        delivery,
    ));
    VaultConfig::init(tmp.path(), &VaultConfig::new("synap-local".into(), now()))
        .map_err(|_| Trouble::Storage)?;
    {
        // Publish and transition in one critical section: cancellation wins
        // before the rename, never reports failure after the directory exists.
        let mut s = shared.lock();
        let p = current(&mut s, id)?;
        publish(tmp.path(), &dir)?;
        p.directory = Some(dir);
        p.finish(Ok(()));
        shared.notify();
    }
    // The copy exists whether or not this last word arrives. If it does not,
    // the other side learns the same from the first real session.
    if shared.reach.at(inviter, Step::Stored) == Outcome::Cut {
        conn.close(0u32.into(), b"cut");
    }
    if write(&mut tx, &true).await.is_ok() && tx.finish().is_ok() {
        let _ = timeout(Duration::from_secs(3), conn.closed()).await;
    }
    Ok(())
}

fn publish(from: &Path, to: &Path) -> Result<(), Trouble> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(|_| Trouble::Place)?;
    }
    #[cfg(windows)]
    std::fs::rename(from, to).map_err(|_| Trouble::Place)?;
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    )))]
    return Err(Trouble::Place);
    #[cfg(unix)]
    if let Some(parent) = to.parent().and_then(|p| std::fs::File::open(p).ok()) {
        let _ = parent.sync_all();
    }
    Ok(())
}
