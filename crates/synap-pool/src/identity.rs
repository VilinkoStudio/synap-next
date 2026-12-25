//! What makes this device a member, and the members it knows.
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::num::NonZeroU64;
use std::path::Path;

use ed25519_dalek::{SigningKey, VerifyingKey};
use iroh::{EndpointId, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::{sealed::Sealed, Device, Membership, Pool, Role, Trouble};

/// One local device's membership in a trust pool, plus its known peers.
#[derive(Clone)]
pub(crate) struct Identity {
    pub name: String,
    pub paused: bool,
    pub membership: Membership,
    pub signer: SigningKey,
    pub endpoint: SecretKey,
    pub peers: BTreeMap<EndpointId, Peer>,
    pub owner: Option<SigningKey>,
}

/// A known peer, as learned from membership exchange.
#[derive(Clone, PartialEq)]
pub(crate) struct Peer {
    pub name: String,
    pub membership: Membership,
    pub addresses: Vec<SocketAddr>,
}

#[derive(Serialize, Deserialize, Zeroize)]
struct StoredIdentity {
    #[zeroize(skip)]
    name: String,
    #[zeroize(skip)]
    paused: bool,
    #[zeroize(skip)]
    root: [u8; 32],
    #[zeroize(skip)]
    epoch: u64,
    #[zeroize(skip)]
    membership: Vec<u8>,
    signer: [u8; 32],
    endpoint: [u8; 32],
    #[zeroize(skip)]
    peers: Vec<StoredPeer>,
    owner: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
struct StoredPeer {
    name: String,
    membership: Vec<u8>,
    addresses: Vec<SocketAddr>,
}

pub(crate) fn signing_key() -> SigningKey {
    let mut seed = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    SigningKey::from_bytes(&seed)
}

pub(crate) fn name(input: &str) -> Result<String, Trouble> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Trouble::Name);
    }
    if trimmed.chars().count() > 48 {
        return Err(Trouble::Name);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Trouble::Name);
    }
    Ok(trimmed.to_owned())
}

impl Identity {
    pub(crate) fn new(name: &str, delivery: [u8; 32]) -> Result<Self, Trouble> {
        let name = self::name(name)?;
        let owner = signing_key();
        let signer = signing_key();
        let endpoint = SecretKey::generate();
        let epoch = NonZeroU64::new(1).expect("one is nonzero");
        let pool = Pool::new(owner.verifying_key(), epoch).map_err(|_| Trouble::Identity)?;
        let device = Device {
            signing: signer.verifying_key(),
            endpoint: endpoint.public(),
            delivery,
        };
        let membership = pool
            .issue(&owner, device, Role::Introducer)
            .map_err(|_| Trouble::Identity)?;
        Ok(Self {
            name,
            paused: false,
            membership,
            signer,
            endpoint,
            peers: BTreeMap::new(),
            owner: Some(owner),
        })
    }

    pub(crate) fn load(
        dir: &Path,
        key: &[u8; 32],
        delivery: [u8; 32],
    ) -> Result<Option<Self>, Trouble> {
        let Some(plaintext) = sealed(dir, key, delivery).read()? else {
            return Ok(None);
        };
        let (stored, remainder) = postcard::take_from_bytes::<StoredIdentity>(plaintext.as_slice())
            .map_err(|_| Trouble::Identity)?;
        if !remainder.is_empty() {
            return Err(Trouble::Identity);
        }
        let stored = Zeroizing::new(stored);

        let root = VerifyingKey::from_bytes(&stored.root).map_err(|_| Trouble::Identity)?;
        let epoch = NonZeroU64::new(stored.epoch).ok_or(Trouble::Identity)?;
        let pool = Pool::new(root, epoch).map_err(|_| Trouble::Identity)?;
        let membership = pool
            .verify(&stored.membership)
            .map_err(|_| Trouble::Identity)?;
        if membership.pool() != pool {
            return Err(Trouble::Identity);
        }

        let signer = SigningKey::from_bytes(&stored.signer);
        let endpoint = SecretKey::from_bytes(&stored.endpoint);
        let local = membership.device();
        if local.signing != signer.verifying_key()
            || local.endpoint != endpoint.public()
            || local.delivery != delivery
        {
            return Err(Trouble::Identity);
        }

        let owner = match stored.owner {
            Some(bytes) => {
                let owner = SigningKey::from_bytes(&bytes);
                if owner.verifying_key() != pool.root() {
                    return Err(Trouble::Identity);
                }
                Some(owner)
            }
            None => None,
        };

        let local_name = name(&stored.name)?;
        if local_name != stored.name {
            return Err(Trouble::Identity);
        }

        let mut peers = BTreeMap::new();
        for peer in &stored.peers {
            let peer_membership = pool
                .verify(&peer.membership)
                .map_err(|_| Trouble::Identity)?;
            if peer_membership.pool() != pool {
                return Err(Trouble::Identity);
            }
            let peer_id = peer_membership.device().endpoint;
            let entry = Peer {
                name: peer.name.clone(),
                membership: peer_membership,
                addresses: peer.addresses.clone(),
            };
            if peers.insert(peer_id, entry).is_some() {
                return Err(Trouble::Identity);
            }
        }

        Ok(Some(Self {
            name: local_name,
            paused: stored.paused,
            membership,
            signer,
            endpoint,
            peers,
            owner,
        }))
    }

    pub(crate) fn save(&self, dir: &Path, key: &[u8; 32]) -> Result<(), Trouble> {
        let pool = self.membership.pool();
        let delivery = self.membership.device().delivery;
        let signer = Zeroizing::new(self.signer.to_bytes());
        let endpoint = Zeroizing::new(self.endpoint.to_bytes());
        let owner = self
            .owner
            .as_ref()
            .map(|key| Zeroizing::new(key.to_bytes()));
        let peers = self
            .peers
            .values()
            .map(|peer| StoredPeer {
                name: peer.name.clone(),
                membership: peer.membership.to_bytes(),
                addresses: peer.addresses.clone(),
            })
            .collect();
        let stored = Zeroizing::new(StoredIdentity {
            name: self.name.clone(),
            paused: self.paused,
            root: pool.root().to_bytes(),
            epoch: pool.epoch().get(),
            membership: self.membership.to_bytes(),
            signer: *signer,
            endpoint: *endpoint,
            peers,
            owner: owner.as_ref().map(|bytes| **bytes),
        });
        let plaintext =
            Zeroizing::new(postcard::to_allocvec(&*stored).map_err(|_| Trouble::Identity)?);

        sealed(dir, key, delivery).write(&plaintext)
    }
}

fn sealed<'a>(dir: &'a Path, key: &'a [u8; 32], delivery: [u8; 32]) -> Sealed<'a> {
    Sealed {
        dir,
        file: "identity.bin",
        purpose: b"synap.pool.identity.v1",
        key,
        delivery,
    }
}
