//! Pairing is a separate ALPN. The invitation pins the issuer's endpoint and
//! pool; the bearer must also prove a fresh signing key on this TLS channel.
//! Neither endpoint issues a grant or publishes a copy on code display alone.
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
    endpoint::{presets, Connection, RecvStream, SendStream},
    Endpoint, EndpointId, SecretKey,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use synap_engine::{config::VaultConfig, vault::VOLUME_FILE};
use synap_store::{DeviceId, MasterCustody, Volume};
use tokio::{runtime::Handle, sync::oneshot, task::JoinHandle, time::timeout};
use zeroize::Zeroizing;

use crate::{
    bootstrap,
    coordinator::{addresses, contacts, now, target, verify_directory, Contact, Shared, State},
    identity::{self, Identity, Peer},
    Device, Pool, Role,
};

pub const ALPN: &[u8] = b"synap/pair/1";
const TTL: u64 = 300_000;
const PREFIX: &str = "synap1:";
const INVALID: &str = "邀请无效或已过期，请重新生成";
const FAILED: &str = "配对中断或身份核验失败，请确认两台设备在同一网络并重新邀请";
const COPY_FAILED: &str = "无法接收或验证完整资料库，未发布新副本";
const CANCELLED: &str = "配对已取消";
const MAX_PACKET: usize = 2 * 1024 * 1024;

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

pub(crate) async fn write(tx: &mut SendStream, value: &impl Serialize) -> Result<(), String> {
    let bytes = postcard::to_allocvec(value).map_err(|_| FAILED)?;
    if bytes.len() > MAX_PACKET {
        return Err(FAILED.into());
    }
    tx.write_all(&(bytes.len() as u32).to_be_bytes())
        .await
        .map_err(|_| FAILED)?;
    tx.write_all(&bytes).await.map_err(|_| FAILED.into())
}

pub(crate) async fn read<T: DeserializeOwned>(rx: &mut RecvStream) -> Result<T, String> {
    let mut len = [0; 4];
    rx.read_exact(&mut len).await.map_err(|_| FAILED)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_PACKET {
        return Err(FAILED.into());
    }
    let mut bytes = vec![0; len];
    rx.read_exact(&mut bytes).await.map_err(|_| FAILED)?;
    decode(&bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let (value, rest) = postcard::take_from_bytes(bytes).map_err(|_| INVALID)?;
    if !rest.is_empty() {
        return Err(INVALID.into());
    }
    Ok(value)
}

pub(crate) struct Pairing {
    id: u64,
    outgoing: bool,
    state: &'static str,
    expires: u64,
    peer: Option<String>,
    code: Option<String>,
    error: Option<String>,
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
                conn.close(0u32.into(), b"cancelled");
            }
        }
        // An already published copy may still be sending its final acknowledgement.
        if self.outgoing || self.state != "complete" {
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
            state: if outgoing { "inviting" } else { "joining" },
            expires,
            peer: None,
            code: None,
            error: None,
            directory: None,
            approve: None,
            ticket: None,
            task: None,
            connection: None,
        }
    }
    pub fn active(&self) -> bool {
        !matches!(self.state, "complete" | "error")
    }
    pub fn status(&self) -> serde_json::Value {
        json!({"state":self.state,"outgoing":self.outgoing,"peer_name":self.peer,"message":self.error,"code":self.code,"directory":self.directory,"expires_at":self.expires})
    }
    pub fn confirm(&mut self, code: &str) -> Result<(), String> {
        if now() >= self.expires {
            return Err(INVALID.into());
        }
        if self.state != "confirm" || self.code.as_deref() != Some(code) {
            return Err("确认码不一致，请重新核对两台设备".into());
        }
        self.approve
            .take()
            .ok_or(CANCELLED)?
            .send(())
            .map_err(|_| CANCELLED)?;
        self.code = None;
        self.state = "waiting";
        Ok(())
    }
    fn finish(&mut self, result: Result<(), String>) {
        self.error = result.err();
        self.connection = None;
        self.state = if self.error.is_some() {
            "error"
        } else {
            "complete"
        };
        self.code = None;
        self.approve = None;
        self.ticket = None;
    }
}

fn current(s: &mut State, id: u64) -> Result<&mut Pairing, String> {
    s.pairing
        .as_mut()
        .filter(|p| p.id == id && p.active() && now() < p.expires)
        .ok_or_else(|| CANCELLED.into())
}

fn finish(shared: &Shared, id: u64, result: Result<(), String>) {
    if let Some(p) = shared
        .lock()
        .pairing
        .as_mut()
        .filter(|p| p.id == id && p.active())
    {
        p.finish(result);
        shared.notify();
    }
}

pub fn invite(
    shared: &Arc<Shared>,
    s: &mut State,
    rt: &Handle,
    allow: bool,
) -> Result<String, String> {
    let local = s.local.as_ref().ok_or("未启用直连")?;
    if local.membership.role() != Role::Introducer {
        return Err("本机没有邀请权限".into());
    }
    let ep = s.endpoint.as_ref().ok_or("设备直连尚未就绪，请重连")?;
    let pool = local.membership.pool();
    let mut p = Pairing::new(true, now() + TTL);
    let ticket = Ticket {
        endpoint: *ep.id().as_bytes(),
        root: pool.root().to_bytes(),
        epoch: pool.epoch(),
        addresses: addresses(ep),
        secret: rand::random(),
        expires: p.expires,
        role: if allow {
            Role::Introducer
        } else {
            Role::Replica
        },
    };
    let encoded = Zeroizing::new(postcard::to_allocvec(&ticket).map_err(|_| INVALID)?);
    let text = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(&*encoded));
    let id = p.id;
    let shared = shared.clone();
    p.ticket = Some(ticket);
    p.task = Some(rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(TTL)).await;
        finish(&shared, id, Err(INVALID.into()));
    }));
    s.pairing = Some(p);
    Ok(text)
}

pub fn join(
    shared: &Arc<Shared>,
    s: &mut State,
    rt: &Handle,
    text: &str,
    name: String,
    dir: PathBuf,
) -> Result<(), String> {
    let name = identity::name(&name)?;
    if !dir.is_absolute()
        || !dir.parent().is_some_and(Path::is_dir)
        || dir.file_name().is_none()
        || dir.try_exists().map_err(|_| "无法检查目标目录")?
    {
        return Err("请选择已有父目录下尚不存在的新目录".into());
    }
    let raw = text
        .trim()
        .strip_prefix(PREFIX)
        .filter(|v| v.len() <= 4096)
        .ok_or(INVALID)?;
    let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(raw).map_err(|_| INVALID)?);
    let ticket: Ticket = decode(&bytes)?;
    let remaining = ticket.expires.saturating_sub(now());
    if remaining == 0
        || remaining > TTL + 30_000
        || ticket.addresses.is_empty()
        || ticket.addresses.len() > 16
    {
        return Err(INVALID.into());
    }
    let mut p = Pairing::new(false, ticket.expires);
    p.directory = Some(dir.clone());
    let id = p.id;
    let shared = shared.clone();
    p.task = Some(rt.spawn(async move {
        let result = timeout(
            Duration::from_millis(remaining),
            receive(&shared, id, ticket, name, dir),
        )
        .await
        .unwrap_or_else(|_| Err(INVALID.into()));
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
) -> Result<[u8; 32], String> {
    let mut exporter = [0; 32];
    conn.export_keying_material(&mut exporter, b"synap/pair/1/channel", client.as_bytes())
        .map_err(|_| FAILED)?;
    let input =
        Zeroizing::new(postcard::to_allocvec(&(ticket, applicant, exporter)).map_err(|_| FAILED)?);
    Ok(*blake3::keyed_hash(&ticket.secret, &input).as_bytes())
}
fn context(binding: [u8; 32], issuer: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key("synap/pair/1/issuer");
    hash.update(&binding).update(issuer);
    *hash.finalize().as_bytes()
}
fn verify(key: VerifyingKey, data: &[u8], proof: &[u8]) -> Result<(), String> {
    key.verify_strict(data, &Signature::try_from(proof).map_err(|_| FAILED)?)
        .map_err(|_| FAILED.into())
}
async fn approve(
    shared: &Shared,
    id: u64,
    conn: &Connection,
    name: String,
    ctx: [u8; 32],
) -> Result<(), String> {
    let (tx, rx) = oneshot::channel();
    {
        let mut s = shared.lock();
        let p = current(&mut s, id)?;
        let digits = u32::from_be_bytes(ctx[..4].try_into().unwrap()) % 1_000_000;
        p.peer = Some(name);
        p.state = "confirm";
        p.code = Some(format!("{digits:06}"));
        p.approve = Some(tx);
        shared.notify();
    }
    tokio::select! { _=conn.closed()=>Err(FAILED.into()), result=rx=>result.map_err(|_|CANCELLED.into()) }
}

pub async fn accept(shared: &Arc<Shared>, generation: u64, conn: Connection) {
    // A stranger cannot consume an invitation merely by connecting.
    let Ok(Ok((tx, rx, device, name, ctx, id, expires, role))) =
        timeout(Duration::from_secs(10), claim(shared, generation, &conn)).await
    else {
        return;
    };
    let future = issue(shared, id, &conn, tx, rx, device, name, ctx, role);
    let result = timeout(Duration::from_millis(expires.saturating_sub(now())), future)
        .await
        .unwrap_or_else(|_| Err(INVALID.into()));
    finish(shared, id, result);
    conn.close(0u32.into(), b"pairing finished");
}

type Claim = (
    SendStream,
    RecvStream,
    Device,
    String,
    [u8; 32],
    u64,
    u64,
    Role,
);
async fn claim(shared: &Shared, generation: u64, conn: &Connection) -> Result<Claim, String> {
    let (tx, mut rx) = conn.accept_bi().await.map_err(|_| FAILED)?;
    let Request { applicant, proof } = read(&mut rx).await?;
    let name = identity::name(&applicant.name)?;
    let device = Device {
        endpoint: conn.remote_id(),
        signing: VerifyingKey::from_bytes(&applicant.signing).map_err(|_| FAILED)?,
        delivery: applicant.delivery,
    };
    let mut s = shared.lock();
    if s.generation != generation {
        return Err(CANCELLED.into());
    }
    let p = s.pairing.as_mut().ok_or(INVALID)?;
    let ticket = p
        .ticket
        .as_ref()
        .filter(|v| v.expires > now())
        .ok_or(INVALID)?;
    let ctx = binding(conn, ticket, &applicant, device.endpoint)?;
    verify(device.signing, &ctx, &proof)?;
    let ticket = p.ticket.take().ok_or(INVALID)?;
    p.state = "joining";
    p.connection = Some(conn.clone());
    Ok((tx, rx, device, name, ctx, p.id, p.expires, ticket.role))
}

#[allow(clippy::too_many_arguments)]
async fn issue(
    shared: &Shared,
    id: u64,
    conn: &Connection,
    mut tx: SendStream,
    mut rx: RecvStream,
    device: Device,
    name: String,
    binding: [u8; 32],
    role: Role,
) -> Result<(), String> {
    let (issuer, ctx) = {
        let mut s = shared.lock();
        current(&mut s, id)?;
        let local = s.local.as_ref().ok_or(CANCELLED)?;
        let directory = contacts(local, s.endpoint.as_ref().ok_or(CANCELLED)?);
        let ctx = context(binding, &directory[0].chain);
        (
            Issuer {
                directory,
                proof: local.signer.sign(&ctx).to_bytes().to_vec(),
            },
            ctx,
        )
    };
    write(&mut tx, &issuer).await?;
    approve(shared, id, conn, name.clone(), ctx).await?;
    let confirmed: bool = read(&mut rx).await?;
    if !confirmed {
        return Err(CANCELLED.into());
    }
    let member = {
        let mut s = shared.lock();
        current(&mut s, id)?;
        let local = s.local.as_ref().ok_or(CANCELLED)?;
        local
            .membership
            .delegate(&local.signer, device, role)
            .map_err(|_| "无法签发设备凭据")?
    };
    let library = shared.library.clone();
    let sealed = tokio::task::spawn_blocking(move || {
        library.seal_pool_key(DeviceId::from_bytes(device.delivery), ctx.to_vec())
    })
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    current(&mut shared.lock(), id)?;
    write(
        &mut tx,
        &Grant {
            chain: member.to_bytes(),
            sealed,
        },
    )
    .await?;
    bootstrap::send(&shared.library, &mut tx)
        .await
        .map_err(|_| "无法发送完整资料库")?;
    let installed: bool = read(&mut rx).await?;
    if !installed {
        return Err(FAILED.into());
    }
    let mut s = shared.lock();
    current(&mut s, id)?;
    shared.remember(
        &mut s,
        Peer {
            name,
            membership: member,
            addresses: vec![],
        },
        vec![],
    )?;
    Ok(())
}

async fn receive(
    shared: &Shared,
    id: u64,
    ticket: Ticket,
    name: String,
    dir: PathBuf,
) -> Result<(), String> {
    let pool = Pool::new(
        VerifyingKey::from_bytes(&ticket.root).map_err(|_| INVALID)?,
        ticket.epoch,
    )
    .map_err(|_| INVALID)?;
    let remote = EndpointId::from_bytes(&ticket.endpoint).map_err(|_| INVALID)?;
    let key = SecretKey::generate();
    let signer = identity::signing_key();
    let ep = Endpoint::builder(presets::Minimal)
        .secret_key(key.clone())
        .bind()
        .await
        .map_err(|_| FAILED)?;
    let conn = timeout(
        Duration::from_secs(15),
        ep.connect(target(remote, &ticket.addresses), ALPN),
    )
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    let (mut tx, mut rx) = conn.open_bi().await.map_err(|_| FAILED)?;
    let parent = dir.parent().ok_or(COPY_FAILED)?.to_owned();
    let (tmp, mut created) = tokio::task::spawn_blocking(move || {
        let tmp = tempfile::Builder::new()
            .prefix(".synap-joining-")
            .tempdir_in(parent)
            .map_err(|_| COPY_FAILED)?;
        let volume = Volume::create(&tmp.path().join(VOLUME_FILE), MasterCustody::Embedded)
            .map_err(|_| COPY_FAILED)?;
        Ok::<_, String>((tmp, volume))
    })
    .await
    .map_err(|_| COPY_FAILED)??;
    let delivery = *created.volume.device_id().as_bytes();
    let applicant = Applicant {
        name: name.clone(),
        signing: signer.verifying_key().to_bytes(),
        delivery,
    };
    let binding = binding(&conn, &ticket, &applicant, ep.id())?;
    write(
        &mut tx,
        &Request {
            applicant,
            proof: signer.sign(&binding).to_bytes().to_vec(),
        },
    )
    .await?;
    let issuer: Issuer = read(&mut rx).await?;
    let chain = &issuer.directory.first().ok_or(FAILED)?.chain;
    let member = pool.verify(chain).map_err(|_| FAILED)?;
    if member.device().endpoint != remote || member.role() != Role::Introducer {
        return Err(FAILED.into());
    }
    let ctx = context(binding, chain);
    verify(member.device().signing, &ctx, &issuer.proof)?;
    let (first, others) = verify_directory(issuer.directory, &member)?;
    approve(shared, id, &conn, first.name.clone(), ctx).await?;
    write(&mut tx, &true).await?;
    let grant: Grant = read(&mut rx).await?;
    let membership = pool.verify(&grant.chain).map_err(|_| FAILED)?;
    if membership.device()
        != (Device {
            signing: signer.verifying_key(),
            endpoint: ep.id(),
            delivery,
        })
        || membership.role() != ticket.role
    {
        return Err(FAILED.into());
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
    created
        .volume
        .install_pool_key(
            &created.master,
            &DeviceId::from_bytes(member.device().delivery),
            &ctx,
            &grant.sealed,
        )
        .map_err(|_| FAILED)?;
    let storage = created.volume.pool_storage_key();
    bootstrap::receive(created.volume, &mut rx)
        .await
        .map_err(|_| COPY_FAILED)?;
    identity.save(tmp.path(), &storage)?;
    VaultConfig::init(tmp.path(), &VaultConfig::new("synap-local".into(), now()))
        .map_err(|_| COPY_FAILED)?;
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
    write(&mut tx, &true).await?;
    tx.finish().map_err(|_| FAILED)?;
    let _ = timeout(Duration::from_secs(3), conn.closed()).await;
    ep.close().await;
    Ok(())
}

fn publish(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(|_| COPY_FAILED)?;
    }
    #[cfg(windows)]
    std::fs::rename(from, to).map_err(|_| COPY_FAILED)?;
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    )))]
    return Err("当前平台不支持安全发布新目录".into());
    #[cfg(unix)]
    if let Some(parent) = to.parent().and_then(|p| std::fs::File::open(p).ok()) {
        let _ = parent.sync_all();
    }
    Ok(())
}
