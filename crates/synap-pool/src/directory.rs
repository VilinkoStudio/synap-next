//! Who belongs to the pool, as members tell it to each other.
//!
//! An entry is a claim until its credential chain verifies. A member speaks for
//! itself; about others it can only introduce, never overwrite.
use std::net::SocketAddr;

use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr};
use serde::{Deserialize, Serialize};

use crate::{
    identity::{self, Identity, Peer},
    Membership, Pool, Trouble,
};

pub(crate) const MAX_PEERS: usize = 64;
const MAX_ADDRESSES: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Contact {
    name: String,
    addresses: Vec<SocketAddr>,
    pub chain: Vec<u8>,
}

impl Contact {
    fn verified(self, pool: Pool) -> Result<Peer, Trouble> {
        if self.addresses.len() > MAX_ADDRESSES {
            return Err(Trouble::Protocol);
        }
        Ok(Peer {
            name: identity::name(&self.name).map_err(|_| Trouble::Protocol)?,
            addresses: self.addresses,
            membership: pool.verify(&self.chain).map_err(|_| Trouble::Identity)?,
        })
    }
}

/// Everyone this device knows, itself first.
pub(crate) fn contacts(local: &Identity, ep: &Endpoint) -> Vec<Contact> {
    std::iter::once(Contact {
        name: local.name.clone(),
        addresses: addresses(ep),
        chain: local.membership.to_bytes(),
    })
    .chain(local.peers.values().map(|peer| Contact {
        name: peer.name.clone(),
        addresses: peer.addresses.clone(),
        chain: peer.membership.to_bytes(),
    }))
    .collect()
}

/// The speaker's own entry, then the ones it introduces.
pub(crate) fn verify(
    contacts: Vec<Contact>,
    speaker: &Membership,
) -> Result<(Peer, Vec<Peer>), Trouble> {
    if contacts.is_empty() || contacts.len() > MAX_PEERS + 1 {
        return Err(Trouble::Protocol);
    }
    let mut peers = contacts.into_iter().map(|c| c.verified(speaker.pool()));
    let first = peers.next().ok_or(Trouble::Protocol)??;
    if first.membership.to_bytes() != speaker.to_bytes() {
        return Err(Trouble::Identity);
    }
    Ok((first, peers.collect::<Result<_, _>>()?))
}

impl Identity {
    /// Take in what an authenticated member said. `None` if nothing is new.
    pub fn learn(&self, speaker: Peer, others: Vec<Peer>) -> Result<Option<Self>, Trouble> {
        let me = self.endpoint.public();
        let id = speaker.membership.device().endpoint;
        if id == me {
            return Err(Trouble::Identity);
        }
        let mut next = self.clone();
        let mut news = next.peers.get(&id) != Some(&speaker);
        next.peers.insert(id, speaker);
        for peer in others {
            let id = peer.membership.device().endpoint;
            if id != me && next.peers.len() < MAX_PEERS && !next.peers.contains_key(&id) {
                next.peers.insert(id, peer);
                news = true;
            }
        }
        if next.peers.len() > MAX_PEERS {
            return Err(Trouble::Full);
        }
        Ok(news.then_some(next))
    }
}

pub(crate) fn addresses(ep: &Endpoint) -> Vec<SocketAddr> {
    let mut addresses: Vec<_> = ep.addr().ip_addrs().copied().take(MAX_ADDRESSES).collect();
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
