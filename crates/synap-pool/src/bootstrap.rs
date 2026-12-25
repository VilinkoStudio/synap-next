//! First-snapshot transfer for joining an existing pool.
//!
//! The caller runs this once after mutual approval and content-key delivery over
//! an authenticated private stream. `send` reads the sender's `main` snapshot
//! through the library thread and writes a self-delimiting manifest followed by
//! bounded frame chunks. `receive` reads exactly that snapshot into an isolated
//! empty volume, validates every frame and the selected active definitions,
//! commits them into `main`, and opens the runtime once to build local
//! projections before reporting success.
//!
//! `progress` hears how many of how many blocks have moved, and stops the
//! transfer by returning `false`.
//!
//! Both return the root of what was moved. The sender may take it as the
//! receiver's word once the caller has heard that the copy was installed.
//!
//! Neither function finishes the stream or reads past the snapshot boundary, so
//! the caller can reuse the same stream for later protocol messages. Drafts are
//! never sent, and the receiver does not install bundled plugin sources or seed
//! presets before ingestion.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use iroh::endpoint::{RecvStream, SendStream};
use synap_core::{BlockHash, SyncId};
use synap_engine::{EngineLibrary, PoolSnapshot};
use synap_runtime::{DefKey, DefinitionRecord};
use synap_sync::Root;

/// First bytes of the manifest frame. Also distinguishes this protocol version.
const MAGIC: &[u8; 8] = b"SYNPSNP1";
const VERSION: u16 = 1;
const MANIFEST_HEADER_BYTES: usize = 8 + 2 + 4 + 4;
/// Upper bound of one length-prefixed wire message.
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound of the complete snapshot payload (manifest and frame chunks).
const MAX_SNAPSHOT_BYTES: usize = 512 * 1024 * 1024;
/// Upper bounds of the manifest lists, checked before allocating.
const MAX_SYNC_IDS: usize = 200_000;
const MAX_ACTIVE_DEFS: usize = 200_000;
/// Number of sync ids fetched from the library in one blocking call.
const FETCH_BATCH: usize = 128;

struct Manifest {
    sync_ids: Vec<SyncId>,
    active_defs: Vec<BlockHash>,
}

pub(crate) async fn send(
    library: &Arc<synap_engine::EngineLibrary>,
    stream: &mut iroh::endpoint::SendStream,
    progress: &(dyn Fn(usize, usize) -> bool + Sync),
) -> Result<Root, String> {
    let PoolSnapshot { root, ids, defs } = snapshot(library).await?;
    let manifest = encode_manifest(&ids, &defs)?;
    let mut sent_bytes = manifest.len();
    if sent_bytes > MAX_SNAPSHOT_BYTES {
        return Err("pool bootstrap snapshot exceeds limit".to_owned());
    }
    write_message(stream, &manifest).await?;

    let mut done = 0;
    for chunk in ids.chunks(FETCH_BATCH) {
        let frames = fetch_frames(library, chunk.to_vec()).await?;
        let frames = order_frames(chunk, frames)?;
        let mut payload = Vec::new();
        for (id, body) in frames {
            let entry_len = 36usize
                .checked_add(body.len())
                .ok_or_else(|| "pool bootstrap frame is too large".to_owned())?;
            if entry_len > MAX_MESSAGE_BYTES {
                return Err("pool bootstrap frame exceeds message limit".to_owned());
            }
            if !payload.is_empty() && payload.len() + entry_len > MAX_MESSAGE_BYTES {
                sent_bytes = reserve_bytes(sent_bytes, payload.len())?;
                write_message(stream, &payload).await?;
                payload.clear();
            }
            payload.extend_from_slice(id.as_bytes());
            let len = u32::try_from(body.len())
                .map_err(|_| "pool bootstrap frame is too large".to_owned())?;
            payload.extend_from_slice(&len.to_be_bytes());
            payload.extend_from_slice(&body);
        }
        if !payload.is_empty() {
            sent_bytes = reserve_bytes(sent_bytes, payload.len())?;
            write_message(stream, &payload).await?;
        }
        done += chunk.len();
        if !progress(done, ids.len()) {
            return Err("pool bootstrap stopped".to_owned());
        }
    }
    Ok(root)
}

pub(crate) async fn receive(
    volume: synap_store::Volume,
    stream: &mut iroh::endpoint::RecvStream,
    progress: &(dyn Fn(usize, usize) -> bool + Sync),
) -> Result<Root, String> {
    let manifest_bytes = read_message(stream).await?;
    let manifest = decode_manifest(&manifest_bytes)?;
    let mut total_bytes = manifest_bytes.len();
    let expected: HashSet<SyncId> = manifest.sync_ids.iter().copied().collect();
    let mut seen = HashSet::with_capacity(manifest.sync_ids.len());
    let mut frames = Vec::with_capacity(manifest.sync_ids.len());

    while frames.len() < manifest.sync_ids.len() {
        let payload = read_message(stream).await?;
        total_bytes = total_bytes
            .checked_add(payload.len())
            .ok_or_else(|| "pool bootstrap snapshot exceeds limit".to_owned())?;
        if total_bytes > MAX_SNAPSHOT_BYTES {
            return Err("pool bootstrap snapshot exceeds limit".to_owned());
        }
        let remaining = manifest.sync_ids.len() - frames.len();
        let entries = decode_entries(&payload, remaining)?;
        for (id, body) in entries {
            if !expected.contains(&id) || !seen.insert(id) {
                return Err("pool bootstrap sent an unexpected frame".to_owned());
            }
            frames.push((id, body));
        }
        if !progress(frames.len(), manifest.sync_ids.len()) {
            return Err("pool bootstrap stopped".to_owned());
        }
    }

    tokio::task::spawn_blocking(move || verify_and_install(volume, manifest, frames))
        .await
        .map_err(|err| format!("pool bootstrap worker: {err}"))?
}

async fn snapshot(library: &Arc<EngineLibrary>) -> Result<PoolSnapshot, String> {
    let library = Arc::clone(library);
    tokio::task::spawn_blocking(move || {
        library
            .pool_snapshot()
            .map_err(|err| format!("pool bootstrap snapshot: {}", err.message))
    })
    .await
    .map_err(|err| format!("pool bootstrap snapshot worker: {err}"))?
}

async fn fetch_frames(
    library: &Arc<EngineLibrary>,
    ids: Vec<SyncId>,
) -> Result<Vec<(SyncId, Vec<u8>)>, String> {
    let library = Arc::clone(library);
    tokio::task::spawn_blocking(move || {
        library
            .sync_frames(&ids)
            .map_err(|err| format!("pool bootstrap frames: {}", err.message))
    })
    .await
    .map_err(|err| format!("pool bootstrap frames worker: {err}"))?
}

fn order_frames(
    requested: &[SyncId],
    frames: Vec<(SyncId, Vec<u8>)>,
) -> Result<Vec<(SyncId, Vec<u8>)>, String> {
    if frames.len() != requested.len() {
        return Err("pool bootstrap library omitted requested frames".to_owned());
    }
    let mut by_id: HashMap<SyncId, Vec<u8>> = HashMap::with_capacity(frames.len());
    for (id, body) in frames {
        if by_id.insert(id, body).is_some() {
            return Err("pool bootstrap library returned a duplicate frame".to_owned());
        }
    }
    let mut ordered = Vec::with_capacity(requested.len());
    for id in requested {
        let Some(body) = by_id.remove(id) else {
            return Err("pool bootstrap library returned an unexpected frame".to_owned());
        };
        ordered.push((*id, body));
    }
    Ok(ordered)
}

fn verify_and_install(
    volume: synap_store::Volume,
    manifest: Manifest,
    frames: Vec<(SyncId, Vec<u8>)>,
) -> Result<Root, String> {
    if volume
        .blockset_root()
        .map_err(|err| format!("pool bootstrap volume: {err}"))?
        .is_some()
    {
        return Err("pool bootstrap target volume is not empty".to_owned());
    }

    let blocks = volume
        .decode_frames(&frames)
        .map_err(|err| format!("pool bootstrap verify frames: {err}"))?;

    // Only the manifest selects active definitions. Historical definition
    // blocks may be present in the snapshot, but arrival order never decides
    // which revision becomes local `defs`.
    let mut definition_blocks = HashMap::new();
    for (index, block) in blocks.iter().enumerate() {
        if block.header.schema_id.as_str() != "sys/definition" {
            continue;
        }
        let hash = block
            .hash()
            .map_err(|err| format!("pool bootstrap definition hash: {err}"))?;
        definition_blocks.insert(hash, index);
    }

    let mut active: BTreeMap<DefKey, (BlockHash, DefinitionRecord)> = BTreeMap::new();
    for hash in manifest.active_defs {
        let Some(&index) = definition_blocks.get(&hash) else {
            return Err(format!(
                "pool bootstrap manifest is missing active definition block {hash}"
            ));
        };
        let record = DefinitionRecord::decode(&blocks[index].payload)
            .map_err(|err| format!("pool bootstrap definition {hash}: {err}"))?;
        let key = record.key().clone();
        if active.contains_key(&key) {
            return Err(format!(
                "pool bootstrap active definitions conflict for `{key}`"
            ));
        }
        active.insert(key, (hash, record));
    }

    let mut defs = Vec::with_capacity(active.len());
    let mut records = Vec::with_capacity(active.len());
    for (key, (hash, record)) in active {
        defs.push((key.encode(), Some(hash)));
        records.push(record);
    }
    let (_, resolution) = synap_runtime::registry_from_definition_candidates(records)
        .map_err(|err| format!("pool bootstrap definitions could not load: {err}"))?;
    if !resolution.rejected().is_empty() {
        return Err(format!(
            "pool bootstrap definitions rejected: {}",
            resolution.diagnostics()
        ));
    }

    volume
        .ingest_blocks(blocks, defs)
        .map_err(|err| format!("pool bootstrap commit: {err}"))?;
    let root = volume
        .blockset_root()
        .map_err(|err| format!("pool bootstrap volume: {err}"))?;

    // Build projections locally from the ingested main tree. No bundled plugin
    // sources or preset seeding pass through this open.
    let engine = synap_runtime::Engine::open(volume, &[], 0)
        .map_err(|err| format!("pool bootstrap runtime open: {err}"))?;
    drop(engine);
    Ok(root)
}

fn reserve_bytes(total: usize, add: usize) -> Result<usize, String> {
    let next = total
        .checked_add(add)
        .ok_or_else(|| "pool bootstrap snapshot exceeds limit".to_owned())?;
    if next > MAX_SNAPSHOT_BYTES {
        return Err("pool bootstrap snapshot exceeds limit".to_owned());
    }
    Ok(next)
}

async fn write_message(stream: &mut SendStream, payload: &[u8]) -> Result<(), String> {
    if payload.is_empty() || payload.len() > MAX_MESSAGE_BYTES {
        return Err("pool bootstrap message size out of bounds".to_owned());
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| "pool bootstrap message is too long".to_owned())?;
    stream
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|err| format!("pool bootstrap write: {err}"))?;
    stream
        .write_all(payload)
        .await
        .map_err(|err| format!("pool bootstrap write: {err}"))
}

async fn read_message(stream: &mut RecvStream) -> Result<Vec<u8>, String> {
    let mut prefix = [0u8; 4];
    stream
        .read_exact(&mut prefix)
        .await
        .map_err(|err| format!("pool bootstrap read: {err}"))?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len == 0 || len > MAX_MESSAGE_BYTES {
        return Err("pool bootstrap message size out of bounds".to_owned());
    }
    let mut payload = vec![0u8; len];
    stream
        .read_exact(&mut payload)
        .await
        .map_err(|err| format!("pool bootstrap read: {err}"))?;
    Ok(payload)
}

fn encode_manifest(sync_ids: &[SyncId], active_defs: &[BlockHash]) -> Result<Vec<u8>, String> {
    if sync_ids.len() > MAX_SYNC_IDS {
        return Err("pool bootstrap manifest has too many sync ids".to_owned());
    }
    if active_defs.len() > MAX_ACTIVE_DEFS {
        return Err("pool bootstrap manifest has too many active definitions".to_owned());
    }
    let mut unique_ids = HashSet::with_capacity(sync_ids.len());
    for id in sync_ids {
        if !unique_ids.insert(*id) {
            return Err("pool bootstrap manifest contains duplicate sync ids".to_owned());
        }
    }
    let mut unique_defs = HashSet::with_capacity(active_defs.len());
    for hash in active_defs {
        if !unique_defs.insert(*hash) {
            return Err("pool bootstrap manifest contains duplicate active definitions".to_owned());
        }
    }
    let ids_bytes = sync_ids
        .len()
        .checked_mul(32)
        .ok_or_else(|| "pool bootstrap manifest is too large".to_owned())?;
    let defs_bytes = active_defs
        .len()
        .checked_mul(32)
        .ok_or_else(|| "pool bootstrap manifest is too large".to_owned())?;
    let len = MANIFEST_HEADER_BYTES
        .checked_add(ids_bytes)
        .and_then(|total| total.checked_add(defs_bytes))
        .ok_or_else(|| "pool bootstrap manifest is too large".to_owned())?;
    if len > MAX_MESSAGE_BYTES {
        return Err("pool bootstrap manifest exceeds message limit".to_owned());
    }
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_be_bytes());
    let id_count = u32::try_from(sync_ids.len())
        .map_err(|_| "pool bootstrap manifest is too large".to_owned())?;
    out.extend_from_slice(&id_count.to_be_bytes());
    for id in sync_ids {
        out.extend_from_slice(id.as_bytes());
    }
    let def_count = u32::try_from(active_defs.len())
        .map_err(|_| "pool bootstrap manifest is too large".to_owned())?;
    out.extend_from_slice(&def_count.to_be_bytes());
    for hash in active_defs {
        out.extend_from_slice(hash.as_bytes());
    }
    Ok(out)
}

fn decode_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    let mut reader = Reader { bytes, pos: 0 };
    if reader.take(MAGIC.len())? != &MAGIC[..] {
        return Err("pool bootstrap protocol mismatch".to_owned());
    }
    let version = reader.u16()?;
    if version != VERSION {
        return Err(format!("pool bootstrap unsupported version {version}"));
    }
    let id_count = reader.u32()? as usize;
    if id_count > MAX_SYNC_IDS {
        return Err("pool bootstrap manifest has too many sync ids".to_owned());
    }
    let ids_len = id_count
        .checked_mul(32)
        .ok_or_else(|| "pool bootstrap manifest is too large".to_owned())?;
    let ids_raw = reader.take(ids_len)?;
    let mut sync_ids = Vec::with_capacity(id_count);
    let mut seen_ids = HashSet::with_capacity(id_count);
    for chunk in ids_raw.as_chunks::<32>().0 {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(chunk);
        let id = SyncId::from_bytes(raw);
        if !seen_ids.insert(id) {
            return Err("pool bootstrap manifest contains duplicate sync ids".to_owned());
        }
        sync_ids.push(id);
    }
    let def_count = reader.u32()? as usize;
    if def_count > MAX_ACTIVE_DEFS {
        return Err("pool bootstrap manifest has too many active definitions".to_owned());
    }
    let defs_len = def_count
        .checked_mul(32)
        .ok_or_else(|| "pool bootstrap manifest is too large".to_owned())?;
    let defs_raw = reader.take(defs_len)?;
    if reader.remaining() != 0 {
        return Err("pool bootstrap manifest has trailing bytes".to_owned());
    }
    let mut active_defs = Vec::with_capacity(def_count);
    for chunk in defs_raw.as_chunks::<32>().0 {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(chunk);
        active_defs.push(BlockHash::from_bytes(raw));
    }
    Ok(Manifest {
        sync_ids,
        active_defs,
    })
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "pool bootstrap truncated manifest".to_owned())?;
        if end > self.bytes.len() {
            return Err("pool bootstrap truncated manifest".to_owned());
        }
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn u16(&mut self) -> Result<u16, String> {
        let raw = self.take(2)?;
        Ok(u16::from_be_bytes([raw[0], raw[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let raw = self.take(4)?;
        Ok(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }
}

fn decode_entries(bytes: &[u8], limit: usize) -> Result<Vec<(SyncId, Vec<u8>)>, String> {
    let mut frames = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        if frames.len() >= limit {
            return Err("pool bootstrap sent too many frames".to_owned());
        }
        if rest.len() < 36 {
            return Err("pool bootstrap truncated frame entry".to_owned());
        }
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&rest[..32]);
        let len = u32::from_be_bytes([rest[32], rest[33], rest[34], rest[35]]) as usize;
        rest = &rest[36..];
        if rest.len() < len {
            return Err("pool bootstrap truncated frame body".to_owned());
        }
        frames.push((SyncId::from_bytes(raw), rest[..len].to_vec()));
        rest = &rest[len..];
    }
    Ok(frames)
}
