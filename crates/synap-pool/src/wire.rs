//! What two members say to each other after they authenticated.
//!
//! Each direction owns one stream for the life of a session, opened by the
//! side that publishes. The two enums keep the roles apart: a publisher cannot
//! ask, and a receiver cannot send facts.
use std::time::Duration;

use iroh::endpoint::{RecvStream, SendStream};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use synap_core::{NodeHash, SyncId};
use synap_sync::{Root, Word};

use crate::{directory::Contact, meter::Meter, session::Ended, Trouble};

/// A peer that stops moving bytes for this long in the middle of a message, or
/// after it was asked for something, is treated as gone.
const STALL: Duration = Duration::from_secs(30);
/// Checked before anything is allocated. Holds the largest single block frame.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// How much is moved between two progress checks.
const STEP: usize = 64 * 1024;

pub(crate) type Key = [u8; 32];
pub(crate) type Item = (Key, Vec<u8>);

/// Publisher to receiver.
#[derive(Serialize, Deserialize)]
pub(crate) enum Tell {
    /// My main is here now, and this is what you may be missing.
    Offer { word: Said, news: News },
    /// Answers [`Ask::Nodes`].
    Nodes(Vec<Item>),
    /// Answers [`Ask::Frames`], in as many messages as it takes.
    Frames(Vec<Item>),
    /// The offered tree has been collected meanwhile. A new offer follows.
    Stale,
    /// The members this device knows, itself first.
    Directory(Vec<Contact>),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum News {
    /// Nothing is known about you yet: compare our trees.
    Look,
    /// If you hold everything under `since`, only these are new.
    Listed { since: Option<Key>, ids: Vec<Key> },
    /// The same, small enough to bring the frames along.
    Carried {
        since: Option<Key>,
        frames: Vec<Item>,
    },
}

/// Receiver to publisher.
#[derive(Serialize, Deserialize)]
pub(crate) enum Ask {
    Nodes(Vec<Key>),
    Frames(Vec<Key>),
    /// Everything under the offered root is stored here. My own main is `word`.
    Have {
        word: Said,
    },
    /// The offered content did not pass this device's checks.
    Refused,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Said {
    turn: u64,
    root: Option<Key>,
}

impl From<Word> for Said {
    fn from(word: Word) -> Self {
        Self {
            turn: word.turn,
            root: raw(word.root),
        }
    }
}

impl From<Said> for Word {
    fn from(said: Said) -> Self {
        Self {
            turn: said.turn,
            root: root(said.root),
        }
    }
}

pub(crate) fn raw(root: Root) -> Option<Key> {
    root.map(|hash| *hash.as_bytes())
}

pub(crate) fn root(raw: Option<Key>) -> Root {
    raw.map(NodeHash::from_bytes)
}

pub(crate) fn keys(ids: &[SyncId]) -> Vec<Key> {
    ids.iter().map(|id| *id.as_bytes()).collect()
}

pub(crate) fn ids(keys: &[Key]) -> Vec<SyncId> {
    keys.iter().copied().map(SyncId::from_bytes).collect()
}

pub(crate) async fn send(
    meter: &Meter,
    tx: &mut SendStream,
    message: &impl Serialize,
) -> Result<(), Ended> {
    let bytes = postcard::to_allocvec(message).map_err(|_| Trouble::Protocol)?;
    if bytes.len() > MAX_MESSAGE {
        return Err(Trouble::TooLarge.into());
    }
    push(tx, &(bytes.len() as u32).to_be_bytes()).await?;
    push(tx, &bytes).await?;
    meter.bytes_sent(bytes.len() + 4);
    Ok(())
}

/// Wait as long as the connection lives. The other side decides when to speak.
pub(crate) async fn wait<T: DeserializeOwned>(
    meter: &Meter,
    rx: &mut RecvStream,
) -> Result<T, Ended> {
    let mut first = [0u8; 1];
    rx.read_exact(&mut first).await.map_err(|_| Ended::Lost)?;
    rest(meter, rx, first[0]).await
}

/// Read the answer to something this side just asked.
pub(crate) async fn answer<T: DeserializeOwned>(
    meter: &Meter,
    rx: &mut RecvStream,
) -> Result<T, Ended> {
    let mut first = [0u8; 1];
    pull(rx, &mut first).await?;
    rest(meter, rx, first[0]).await
}

async fn rest<T: DeserializeOwned>(
    meter: &Meter,
    rx: &mut RecvStream,
    first: u8,
) -> Result<T, Ended> {
    let mut prefix = [first, 0, 0, 0];
    pull(rx, &mut prefix[1..]).await?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len > MAX_MESSAGE {
        return Err(Trouble::Protocol.into());
    }
    let mut bytes = vec![0; len];
    pull(rx, &mut bytes).await?;
    meter.bytes_received(len + 4);
    match postcard::take_from_bytes(&bytes) {
        Ok((message, [])) => Ok(message),
        _ => Err(Trouble::Protocol.into()),
    }
}

// Slow links are fine as long as they keep moving, so the limit applies to
// each step rather than to a whole message.
async fn push(tx: &mut SendStream, bytes: &[u8]) -> Result<(), Ended> {
    for step in bytes.chunks(STEP) {
        tokio::time::timeout(STALL, tx.write_all(step))
            .await
            .map_err(|_| Ended::Lost)?
            .map_err(|_| Ended::Lost)?;
    }
    Ok(())
}

async fn pull(rx: &mut RecvStream, bytes: &mut [u8]) -> Result<(), Ended> {
    for step in bytes.chunks_mut(STEP) {
        tokio::time::timeout(STALL, rx.read_exact(step))
            .await
            .map_err(|_| Ended::Lost)?
            .map_err(|_| Ended::Lost)?;
    }
    Ok(())
}
