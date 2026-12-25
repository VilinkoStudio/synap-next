//! The one description of device sync that leaves the kernel.
//!
//! It states facts with their scope and age and draws no conclusion for the
//! reader: whether a peer is a member, whether it is around, what is moving,
//! and how far it has confirmed are separate fields, because each of them can
//! be true without the others.
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    coordinator::{now, State},
    pairing::Pairing,
    Role,
};

/// What is moving between two devices that are in contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub(crate) enum Exchange {
    /// Finding out what differs.
    Checking,
    /// Counted in changes, both really known.
    Receiving {
        done: usize,
        total: usize,
    },
    Sending {
        done: usize,
        total: usize,
    },
    /// Both hold everything the other one said it has.
    Settled,
}

pub(crate) fn describe(state: &State) -> Value {
    let local = state.local.as_ref();
    let endpoint = state.network.as_ref().and_then(|n| n.endpoint.as_ref());
    let network = match (&state.network, endpoint, state.trouble) {
        (None, ..) => "off",
        (_, Some(_), _) => "listening",
        (_, None, Some(_)) => "failed",
        (_, None, None) => "starting",
    };
    json!({
        "as_of": now(),
        "enabled": local.is_some(),
        "paused": local.is_some_and(|l| l.paused),
        "can_invite": local.is_some_and(|l| l.membership.role() == Role::Introducer),
        "name": local.map(|l| &l.name),
        "device_id": local.map(|l| l.endpoint.public().to_string()),
        "id": local.map(|l| {
            blake3::hash(l.membership.pool().root().as_bytes()).to_hex().to_string()
        }),
        "network": network,
        "trouble": state.trouble,
        "devices": devices(state),
        "pairing": state.pairing.as_ref().map(Pairing::status),
    })
}

fn devices(state: &State) -> Vec<Value> {
    let members = state.local.iter().flat_map(|local| &local.peers);
    let members = members.map(|(id, peer)| {
        let link = state.links.get(id);
        let seen = state.evidence.of(*id);
        let present = link.is_some_and(|l| l.conn.is_some());
        let last_seen = seen.and_then(|s| s.at);
        let contact = match (present, last_seen) {
            (true, _) => "present",
            _ if link.is_some_and(|l| l.looking()) => "dialing",
            (false, Some(_)) => "away",
            (false, None) => "never",
        };
        let retry_at = link
            .filter(|l| !present && !l.dialing && state.network.is_some())
            .map(|l| now() + l.retry_in().as_millis() as u64);
        json!({
            "id": id.to_string(),
            "name": peer.name,
            "can_invite": peer.membership.role() == Role::Introducer,
            "contact": contact,
            "last_seen": last_seen,
            "retry_at": retry_at,
            "exchange": link.and_then(|l| l.exchange),
            "receipt": seen.and_then(|s| s.receipt).map(|r| json!({
                "at": r.at,
                "behind": r.behind,
                "exact": r.exact,
            })),
            "trouble": link.and_then(|l| l.trouble),
        })
    });
    // Admitted, but nobody has seen it open the library yet.
    let granted = state.evidence.granted().map(|(id, granted)| {
        json!({
            "id": id.to_string(),
            "name": granted.name,
            "contact": "granted",
            "granted_at": granted.at,
        })
    });
    members.chain(granted).collect()
}
