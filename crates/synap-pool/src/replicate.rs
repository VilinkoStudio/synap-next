//! 信任池直连复制会话。
//!
//! 一条已经通过成员认证的连接上，两边都订阅 main 的变化，并在以下两种情况
//! 主动向对端发起一轮拉取：刚建立会话、本地 main 根变化、对端送来的根与自己
//! 不同。每轮只通过 iroh 双向流交换 `main.blockset` 的节点和缺失帧，不碰草稿。
//!
//! 每轮由主动方开一条双向流（`Hello` → 对端根 → 缺节点请求 → 缺帧请求 →
//! `Done` → `DoneAck`）；对端同时有一条接受循环，用 `spawn_blocking` 调库线程
//! 提供节点与帧，绝不阻塞 tokio worker。一方的根变化通过主动流里的 `Hello`
//! 告诉对方，对端看到根不同就唤醒自己的拉取循环，所以两个方向最终都会补齐，
//! 并在 `Done`/`DoneAck` 比较出相同 `blockset` 根后才报告就绪。
//!
//! 帧按批请求、按消息大小分块传回，但所有缺失帧收齐后只调用一次
//! `ingest_frames`，由存储层按父块顺序在单个事务里提交，避免破坏祖先依赖。
//! 所有帧和节点都来自 main 的 `blockset`，草稿不在其中。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use synap_core::{NodeHash, SyncId};
use synap_engine::{EngineLibrary, MainWatcher};
use tokio::sync::mpsc;

use crate::{
    meter::Meter,
    reach::{Outcome, Reach, Step},
};

/// 单次网络读写的上限。空闲监听（accept 流、等 main 通知）不设超时。
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// 单条消息编码后的上限，读取时先检查长度再分配。
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// 消息主体里节点/帧列表的上限，预留枚举与长度前缀开销。
const MAX_FIELD_BYTES: usize = MAX_MESSAGE_BYTES - 64;
/// 每批请求的节点哈希数与帧身份数。
const NODE_BATCH: usize = 128;
const FRAME_BATCH: usize = 128;

/// 网络上的节点/帧条目：32 字节身份加原始字节。
type EncodedPair = ([u8; 32], Vec<u8>);

#[derive(Serialize, Deserialize)]
enum Wire {
    Hello { root: Option<[u8; 32]> },
    NodesRequest { hashes: Vec<u8> },
    Nodes { nodes: Vec<u8> },
    FramesRequest { ids: Vec<u8> },
    Frames { frames: Vec<u8>, done: bool },
    Done { root: Option<[u8; 32]> },
    DoneAck { root: Option<[u8; 32]> },
}

/// 只在状态真正变化时通知；`false` 表示正在追齐/发送，`true` 表示已确认根相同。
struct Reporter<'a, F: Fn(bool) + Sync> {
    progress: &'a F,
    last: AtomicU8,
}

impl<'a, F: Fn(bool) + Sync> Reporter<'a, F> {
    fn new(progress: &'a F) -> Self {
        Self {
            progress,
            last: AtomicU8::new(0),
        }
    }

    fn set(&self, ready: bool) {
        let state = if ready { 2 } else { 1 };
        if self.last.swap(state, Ordering::AcqRel) != state {
            (self.progress)(ready);
        }
    }
}

/// One session's instruments: what it reports, counts and lets an experiment break.
struct Link<'a, F: Fn(bool) + Sync> {
    reporter: Reporter<'a, F>,
    peer: EndpointId,
    reach: &'a Reach,
    meter: &'a Meter,
}

impl<F: Fn(bool) + Sync> Link<'_, F> {
    fn at(&self, step: Step) -> Result<bool, String> {
        match self.reach.at(self.peer, step) {
            Outcome::Proceed => Ok(true),
            Outcome::Miss => Ok(step != Step::Woken),
            Outcome::Cut => Err("pool sync interrupted".to_owned()),
        }
    }
}

pub(crate) async fn run(
    conn: &iroh::endpoint::Connection,
    library: &std::sync::Arc<synap_engine::EngineLibrary>,
    reach: &Reach,
    meter: &Meter,
    progress: impl Fn(bool) + Sync,
) -> Result<(), String> {
    // 先订阅再对账：订阅之后发生的 main 变化都会在下一轮补上。
    let mut watch = library.subscribe_main();
    let link = Link {
        reporter: Reporter::new(&progress),
        peer: conn.remote_id(),
        reach,
        meter,
    };
    meter.sessions(1);
    link.reporter.set(false);

    let (wake_tx, mut wake_rx) = mpsc::channel::<()>(1);
    let serving = serve_loop(conn, library, &wake_tx, &link);
    let driving = drive_loop(conn, library, &mut watch, &mut wake_rx, &link);
    tokio::try_join!(serving, driving)?;
    Ok(())
}

async fn drive_loop<F: Fn(bool) + Sync>(
    conn: &Connection,
    library: &Arc<EngineLibrary>,
    watch: &mut tokio::sync::watch::Receiver<Option<String>>,
    wake: &mut mpsc::Receiver<()>,
    link: &Link<'_, F>,
) -> Result<(), String> {
    loop {
        // 即将读取当前根；此前发生的通知都包含在这次快照里，不让它们再触发一遍。
        let _ = watch.borrow_and_update();
        let local_root = read_root(library).await?;
        link.meter.rounds(1);
        pull_once(conn, library, local_root, link).await?;

        tokio::select! {
            changed = watch.changed() => {
                if changed.is_err() {
                    return Err("pool sync main watcher closed".to_owned());
                }
                while !link.at(Step::Woken)? {
                    let _ = watch.changed().await;
                }
            }
            triggered = wake.recv() => {
                if triggered.is_none() {
                    return Err("pool sync trigger channel closed".to_owned());
                }
            }
        }
    }
}

async fn pull_once<F: Fn(bool) + Sync>(
    conn: &Connection,
    library: &Arc<EngineLibrary>,
    local_root: Option<NodeHash>,
    link: &Link<'_, F>,
) -> Result<(), String> {
    let (mut send, mut recv) = tokio::time::timeout(IO_TIMEOUT, conn.open_bi())
        .await
        .map_err(|_| "pool sync open stream timed out".to_owned())?
        .map_err(|err| format!("pool sync open stream: {err}"))?;

    write_wire(
        link.meter,
        &mut send,
        &Wire::Hello {
            root: wire_root(local_root),
        },
    )
    .await?;
    let remote_root = match read_wire(link.meter, &mut recv).await? {
        Wire::Hello { root } => parse_root(root),
        _ => return Err("pool sync expected root reply".to_owned()),
    };

    if remote_root != local_root {
        link.reporter.set(false);
        sync_from_remote(link, &mut send, &mut recv, library, remote_root).await?;
    }

    let current = read_root(library).await?;
    write_wire(
        link.meter,
        &mut send,
        &Wire::Done {
            root: wire_root(current),
        },
    )
    .await?;
    let remote_after = match read_wire(link.meter, &mut recv).await? {
        Wire::DoneAck { root } => parse_root(root),
        _ => return Err("pool sync expected completion reply".to_owned()),
    };

    let local_after = read_root(library).await?;
    if local_after == remote_after {
        link.reporter.set(true);
    } else {
        link.reporter.set(false);
    }
    // 对端已经收到 DoneAck；连接上的关闭错误留给 accept 循环判断。
    let _ = send.finish();
    Ok(())
}

async fn serve_loop<F: Fn(bool) + Sync>(
    conn: &Connection,
    library: &Arc<EngineLibrary>,
    wake: &mpsc::Sender<()>,
    link: &Link<'_, F>,
) -> Result<(), String> {
    loop {
        // 空闲等待对端发起同步，不设超时；连接关闭时 QUIC 会结束这个等待。
        let (mut send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|err| format!("pool sync accept stream: {err}"))?;
        serve_stream(&mut send, &mut recv, library, wake, link).await?;
    }
}

async fn serve_stream<F: Fn(bool) + Sync>(
    send: &mut SendStream,
    recv: &mut RecvStream,
    library: &Arc<EngineLibrary>,
    wake: &mpsc::Sender<()>,
    link: &Link<'_, F>,
) -> Result<(), String> {
    let peer_root = match read_wire(link.meter, recv).await? {
        Wire::Hello { root } => parse_root(root),
        _ => return Err("pool sync expected peer root".to_owned()),
    };
    let local_root = read_root(library).await?;
    write_wire(
        link.meter,
        send,
        &Wire::Hello {
            root: wire_root(local_root),
        },
    )
    .await?;
    if peer_root != local_root {
        link.reporter.set(false);
        let _ = wake.try_send(());
    }

    loop {
        match read_wire(link.meter, recv).await? {
            Wire::NodesRequest { hashes } => {
                let hashes = decode_hashes(&hashes, NODE_BATCH)?;
                let expected = hashes.len();
                let wanted: HashSet<NodeHash> = hashes.iter().copied().collect();
                let nodes = library_call(library, move |library| {
                    library.sync_nodes(&hashes).map_err(|err| err.message)
                })
                .await?;
                if nodes.len() > expected || nodes.iter().any(|(hash, _)| !wanted.contains(hash)) {
                    return Err("pool sync library returned unexpected nodes".to_owned());
                }
                let entries: Vec<EncodedPair> = nodes
                    .into_iter()
                    .map(|(hash, body)| (*hash.as_bytes(), body))
                    .collect();
                let encoded = encode_entries(&entries)?;
                write_wire(link.meter, send, &Wire::Nodes { nodes: encoded }).await?;
            }
            Wire::FramesRequest { ids } => {
                let ids = decode_ids(&ids, FRAME_BATCH)?;
                let expected = ids.len();
                let frames = library_call(library, move |library| {
                    library.sync_frames(&ids).map_err(|err| err.message)
                })
                .await?;
                if frames.len() != expected {
                    return Err("pool sync library omitted requested frames".to_owned());
                }
                let entries: Vec<EncodedPair> = frames
                    .into_iter()
                    .map(|(id, body)| (*id.as_bytes(), body))
                    .collect();
                send_frames(link.meter, send, entries).await?;
            }
            Wire::Done { root } => {
                let peer_after = parse_root(root);
                let local_after = read_root(library).await?;
                write_wire(
                    link.meter,
                    send,
                    &Wire::DoneAck {
                        root: wire_root(local_after),
                    },
                )
                .await?;
                if peer_after == local_after {
                    link.reporter.set(true);
                } else {
                    link.reporter.set(false);
                    let _ = wake.try_send(());
                }
                let _ = send.finish();
                return Ok(());
            }
            _ => return Err("pool sync unexpected request".to_owned()),
        }
    }
}

async fn send_frames(
    meter: &Meter,
    send: &mut SendStream,
    entries: Vec<EncodedPair>,
) -> Result<(), String> {
    meter.frames_sent(entries.len());
    if entries.is_empty() {
        return write_wire(
            meter,
            send,
            &Wire::Frames {
                frames: Vec::new(),
                done: true,
            },
        )
        .await;
    }
    let mut start = 0usize;
    while start < entries.len() {
        let mut end = start;
        let mut bytes = 0usize;
        while end < entries.len() {
            let size = 36usize
                .checked_add(entries[end].1.len())
                .ok_or_else(|| "pool sync frame too large".to_owned())?;
            if size > MAX_FIELD_BYTES {
                return Err("pool sync frame exceeds message limit".to_owned());
            }
            if end > start && bytes + size > MAX_FIELD_BYTES {
                break;
            }
            bytes += size;
            end += 1;
        }
        let encoded = encode_entries(&entries[start..end])?;
        let done = end == entries.len();
        write_wire(
            meter,
            send,
            &Wire::Frames {
                frames: encoded,
                done,
            },
        )
        .await?;
        start = end;
    }
    Ok(())
}

async fn sync_from_remote<F: Fn(bool) + Sync>(
    link: &Link<'_, F>,
    send: &mut SendStream,
    recv: &mut RecvStream,
    library: &Arc<EngineLibrary>,
    remote_root: Option<NodeHash>,
) -> Result<(), String> {
    let mut resolved: HashMap<NodeHash, Vec<u8>> = HashMap::new();
    loop {
        let need = synap_sync::unresolved(remote_root, &resolved)
            .map_err(|err| format!("pool sync tree walk: {err}"))?;
        if need.is_empty() {
            break;
        }
        // 本地已有的节点先填进来，只向对端要缺的子树。
        for chunk in need.chunks(NODE_BATCH) {
            let hashes = chunk.to_vec();
            let have = library_call(library, move |library| {
                library.sync_nodes(&hashes).map_err(|err| err.message)
            })
            .await?;
            for (hash, body) in have {
                if !chunk.contains(&hash) {
                    return Err("pool sync library returned an unrequested node".to_owned());
                }
                verify_node(hash, &body)?;
                resolved.insert(hash, body);
            }
        }
        let missing: Vec<NodeHash> = need
            .iter()
            .copied()
            .filter(|hash| !resolved.contains_key(hash))
            .collect();
        link.meter.nodes_fetched(missing.len());
        for chunk in missing.chunks(NODE_BATCH) {
            write_wire(
                link.meter,
                send,
                &Wire::NodesRequest {
                    hashes: encode_hashes(chunk),
                },
            )
            .await?;
            let raw = match read_wire(link.meter, recv).await? {
                Wire::Nodes { nodes } => nodes,
                _ => return Err("pool sync expected nodes reply".to_owned()),
            };
            let entries = decode_entries(&raw, chunk.len())?;
            let wanted: HashSet<NodeHash> = chunk.iter().copied().collect();
            let mut seen = HashSet::with_capacity(entries.len());
            for (key, body) in entries {
                let hash = NodeHash::from_bytes(key);
                if !wanted.contains(&hash) || !seen.insert(hash) {
                    return Err("peer returned an unexpected blockset node".to_owned());
                }
                verify_node(hash, &body)?;
                resolved.insert(hash, body);
            }
        }
        if need.iter().any(|hash| !resolved.contains_key(hash)) {
            return Err("peer omitted a blockset node".to_owned());
        }
    }

    let remote_ids = synap_sync::remote_ids(remote_root, &resolved)
        .map_err(|err| format!("pool sync remote ids: {err}"))?;
    let local_ids = library_call(library, |library| {
        library.sync_leaves().map_err(|err| err.message)
    })
    .await?;
    link.meter
        .local_reads(resolved.len() + remote_ids.len() + local_ids.len());
    let local_set: BTreeSet<SyncId> = local_ids.into_iter().collect();
    let want: Vec<SyncId> = remote_ids
        .into_iter()
        .filter(|id| !local_set.contains(id))
        .collect();

    // 网络按批拉取，全部收齐后作为一批交给库线程，让提交层按父块顺序处理。
    let mut incoming: Vec<(SyncId, Vec<u8>)> = Vec::with_capacity(want.len());
    for chunk in want.chunks(FRAME_BATCH) {
        write_wire(
            link.meter,
            send,
            &Wire::FramesRequest {
                ids: encode_ids(chunk),
            },
        )
        .await?;
        let mut remaining: BTreeSet<SyncId> = chunk.iter().copied().collect();
        loop {
            let (raw, done) = match read_wire(link.meter, recv).await? {
                Wire::Frames { frames, done } => (frames, done),
                _ => return Err("pool sync expected frames reply".to_owned()),
            };
            let entries = decode_entries(&raw, remaining.len())?;
            if entries.is_empty() && !done {
                return Err("pool sync received an empty frame batch".to_owned());
            }
            for (key, body) in entries {
                let id = SyncId::from_bytes(key);
                if !remaining.remove(&id) {
                    return Err("peer returned an unrequested sync frame".to_owned());
                }
                incoming.push((id, body));
            }
            link.at(Step::Received {
                frames: incoming.len(),
            })?;
            if done {
                break;
            }
        }
        if !remaining.is_empty() {
            return Err("peer omitted requested sync frames".to_owned());
        }
    }
    if !incoming.is_empty() {
        link.meter.frames_received(incoming.len());
        link.meter.commits(1);
        library_call(library, move |library| {
            library
                .ingest_frames(&incoming)
                .map(|_| ())
                .map_err(|err| err.message)
        })
        .await?;
        link.at(Step::Stored)?;
    }
    Ok(())
}

async fn library_call<T, F>(library: &Arc<EngineLibrary>, call: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&EngineLibrary) -> Result<T, String> + Send + 'static,
{
    let library = Arc::clone(library);
    tokio::task::spawn_blocking(move || call(library.as_ref()))
        .await
        .map_err(|err| format!("pool sync library worker: {err}"))?
}

async fn read_root(library: &Arc<EngineLibrary>) -> Result<Option<NodeHash>, String> {
    library_call(library, |library| {
        library.sync_root().map_err(|err| err.message)
    })
    .await
}

async fn write_wire(meter: &Meter, send: &mut SendStream, message: &Wire) -> Result<(), String> {
    let bytes = postcard::to_allocvec(message).map_err(|err| format!("pool sync encode: {err}"))?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err("pool sync message exceeds limit".to_owned());
    }
    let prefix = u32::try_from(bytes.len())
        .map_err(|_| "pool sync message too long".to_owned())?
        .to_be_bytes();
    tokio::time::timeout(IO_TIMEOUT, async {
        send.write_all(&prefix)
            .await
            .map_err(|err| format!("pool sync write: {err}"))?;
        send.write_all(&bytes)
            .await
            .map_err(|err| format!("pool sync write: {err}"))
    })
    .await
    .map_err(|_| "pool sync write timed out".to_owned())??;
    meter.bytes_sent(bytes.len() + 4);
    Ok(())
}

async fn read_wire(meter: &Meter, recv: &mut RecvStream) -> Result<Wire, String> {
    let mut prefix = [0u8; 4];
    tokio::time::timeout(IO_TIMEOUT, recv.read_exact(&mut prefix))
        .await
        .map_err(|_| "pool sync read timed out".to_owned())?
        .map_err(|err| format!("pool sync read: {err}"))?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err("pool sync message exceeds limit".to_owned());
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(IO_TIMEOUT, recv.read_exact(&mut buf))
        .await
        .map_err(|_| "pool sync read timed out".to_owned())?
        .map_err(|err| format!("pool sync read: {err}"))?;
    meter.bytes_received(len + 4);
    let (message, trailing) =
        postcard::take_from_bytes(&buf).map_err(|err| format!("pool sync decode: {err}"))?;
    if !trailing.is_empty() {
        return Err("pool sync message has trailing bytes".to_owned());
    }
    Ok(message)
}

fn wire_root(root: Option<NodeHash>) -> Option<[u8; 32]> {
    root.map(|hash| *hash.as_bytes())
}

fn parse_root(raw: Option<[u8; 32]>) -> Option<NodeHash> {
    raw.map(NodeHash::from_bytes)
}

fn verify_node(hash: NodeHash, body: &[u8]) -> Result<(), String> {
    if blake3::hash(body).as_bytes() != hash.as_bytes() {
        return Err("pool sync node hash mismatch".to_owned());
    }
    Ok(())
}

fn encode_hashes(hashes: &[NodeHash]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hashes.len() * 32);
    for hash in hashes {
        out.extend_from_slice(hash.as_bytes());
    }
    out
}

fn encode_ids(ids: &[SyncId]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ids.len() * 32);
    for id in ids {
        out.extend_from_slice(id.as_bytes());
    }
    out
}

fn decode_hashes(bytes: &[u8], limit: usize) -> Result<Vec<NodeHash>, String> {
    Ok(decode_keys(bytes, limit)?
        .into_iter()
        .map(NodeHash::from_bytes)
        .collect())
}

fn decode_ids(bytes: &[u8], limit: usize) -> Result<Vec<SyncId>, String> {
    Ok(decode_keys(bytes, limit)?
        .into_iter()
        .map(SyncId::from_bytes)
        .collect())
}

fn decode_keys(bytes: &[u8], limit: usize) -> Result<Vec<[u8; 32]>, String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(32) {
        return Err("pool sync malformed id list".to_owned());
    }
    let count = bytes.len() / 32;
    if count > limit {
        return Err("pool sync id list exceeds limit".to_owned());
    }
    let mut out = Vec::with_capacity(count);
    let mut seen = HashSet::with_capacity(count);
    for chunk in bytes.as_chunks::<32>().0 {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(chunk);
        if !seen.insert(raw) {
            return Err("pool sync id list contains a duplicate".to_owned());
        }
        out.push(raw);
    }
    Ok(out)
}

/// 条目编码为 `身份 32 字节 | 长度 u32 BE | 内容`，解码时先检查剩余长度再复制。
fn encode_entries(entries: &[EncodedPair]) -> Result<Vec<u8>, String> {
    let mut total = 0usize;
    for (_, body) in entries {
        total = total
            .checked_add(36)
            .and_then(|value| value.checked_add(body.len()))
            .ok_or_else(|| "pool sync payload too large".to_owned())?;
        if total > MAX_FIELD_BYTES {
            return Err("pool sync payload exceeds limit".to_owned());
        }
    }
    let mut out = Vec::with_capacity(total);
    for (key, body) in entries {
        out.extend_from_slice(key);
        let len = u32::try_from(body.len()).map_err(|_| "pool sync entry too large".to_owned())?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(body);
    }
    Ok(out)
}

fn decode_entries(bytes: &[u8], limit: usize) -> Result<Vec<EncodedPair>, String> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        if out.len() >= limit {
            return Err("pool sync reply carries too many entries".to_owned());
        }
        if rest.len() < 36 {
            return Err("pool sync truncated entry".to_owned());
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&rest[..32]);
        let len = u32::from_be_bytes([rest[32], rest[33], rest[34], rest[35]]) as usize;
        rest = &rest[36..];
        if rest.len() < len {
            return Err("pool sync truncated entry".to_owned());
        }
        out.push((key, rest[..len].to_vec()));
        rest = &rest[len..];
    }
    Ok(out)
}
