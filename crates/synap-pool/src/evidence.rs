//! What this device can prove about the others, kept across restarts.
//!
//! None of it grants anything or steers replication: a session always starts by
//! comparing. It exists so that "last confirmed yesterday, three changes since"
//! is still an answer after the app was closed. Losing the file only loses
//! that answer.
use std::{collections::BTreeMap, path::Path};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use synap_sync::Root;

use crate::{
    sealed::Sealed,
    wire::{self, Key},
    Trouble,
};

pub(crate) fn file<'a>(dir: &'a Path, key: &'a [u8; 32], delivery: [u8; 32]) -> Sealed<'a> {
    Sealed {
        dir,
        file: "evidence.bin",
        purpose: b"synap.pool.evidence.v1",
        key,
        delivery,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Evidence {
    /// Where this device listened last. Asking for it again keeps the address
    /// others remember valid.
    pub port: Option<u16>,
    /// Main as of the last count.
    seen: Option<Option<Key>>,
    devices: BTreeMap<Key, Seen>,
    /// Devices that were given a credential and never reported back.
    granted: BTreeMap<Key, Granted>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Seen {
    /// End of the last session, or its start while it lasts.
    pub at: Option<u64>,
    pub receipt: Option<Receipt>,
}

/// The peer said that it stored everything main had at `root`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Receipt {
    root: Option<Key>,
    pub at: u64,
    /// Changes in main since then.
    pub behind: u64,
    /// `false` when `behind` is only a lower bound.
    pub exact: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Granted {
    pub name: String,
    pub at: u64,
}

impl Evidence {
    /// Unreadable evidence is no evidence.
    pub fn load(file: &Sealed) -> Self {
        file.read()
            .ok()
            .flatten()
            .and_then(|bytes| postcard::from_bytes(&bytes).ok())
            .unwrap_or_default()
    }

    /// What a new copy knows from the start: whoever handed it over holds
    /// everything in it.
    pub fn of_copy(from: EndpointId, root: Root, at: u64) -> Self {
        let mut evidence = Self::default();
        evidence.met(from, at);
        let behind = Some(0);
        evidence.count(root, behind, vec![(from, Confirmed { root, at, behind })]);
        evidence
    }

    pub fn save(&self, file: &Sealed) -> Result<(), Trouble> {
        file.write(&postcard::to_allocvec(self).map_err(|_| Trouble::Storage)?)
    }

    pub fn of(&self, peer: EndpointId) -> Option<&Seen> {
        self.devices.get(peer.as_bytes())
    }

    /// The peer has proved who it is just now.
    pub fn met(&mut self, peer: EndpointId, at: u64) {
        self.devices.entry(*peer.as_bytes()).or_default().at = Some(at);
        self.granted.remove(peer.as_bytes());
    }

    pub fn granted(&self) -> impl Iterator<Item = (EndpointId, &Granted)> {
        self.granted
            .iter()
            .filter_map(|(id, granted)| Some((EndpointId::from_bytes(id).ok()?, granted)))
    }

    pub fn grant(&mut self, peer: EndpointId, granted: Granted) {
        self.granted.insert(*peer.as_bytes(), granted);
    }

    pub fn settle_grant(&mut self, peer: EndpointId) -> bool {
        self.granted.remove(peer.as_bytes()).is_some()
    }

    /// Main as of the last count, where the next count starts.
    pub fn seen(&self) -> Option<Root> {
        self.seen.map(wire::root)
    }

    /// Main moved on to `main` by `added` changes. Peers in `confirmed` said
    /// they hold everything up to `behind` changes ago.
    pub fn count(
        &mut self,
        main: Root,
        added: Option<usize>,
        confirmed: Vec<(EndpointId, Confirmed)>,
    ) {
        let main = wire::raw(main);
        for receipt in self.devices.values_mut().flat_map(|seen| &mut seen.receipt) {
            if receipt.root == main {
                (receipt.behind, receipt.exact) = (0, true);
            } else if self.seen != Some(main) {
                receipt.behind += added.unwrap_or(1) as u64;
                receipt.exact &= added.is_some();
            }
        }
        for (peer, confirmed) in confirmed {
            self.devices.entry(*peer.as_bytes()).or_default().receipt = Some(Receipt {
                root: wire::raw(confirmed.root),
                at: confirmed.at,
                behind: confirmed.behind.unwrap_or(1) as u64,
                exact: confirmed.behind.is_some(),
            });
        }
        self.seen = Some(main);
    }
}

/// A peer's word about `root`, counted against the same main as everyone else.
pub(crate) struct Confirmed {
    pub root: Root,
    pub at: u64,
    pub behind: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use synap_core::NodeHash;

    fn root(n: u8) -> Root {
        Some(NodeHash::from_bytes([n; 32]))
    }

    fn confirm(root: Root, behind: usize) -> Confirmed {
        Confirmed {
            root,
            at: 10,
            behind: Some(behind),
        }
    }

    #[test]
    fn an_absent_peer_falls_behind_by_what_changed_since_its_receipt() {
        let peer = SecretKey::generate().public();
        let mut evidence = Evidence::default();
        evidence.count(root(1), Some(7), vec![(peer, confirm(root(1), 0))]);
        assert_eq!(evidence.of(peer).unwrap().receipt.unwrap().behind, 0);
        evidence.count(root(2), Some(3), vec![]);
        evidence.count(root(3), Some(2), vec![]);
        // Looking again without a change must not count twice.
        evidence.count(root(3), Some(0), vec![]);
        let receipt = evidence.of(peer).unwrap().receipt.unwrap();
        assert_eq!((receipt.behind, receipt.exact, receipt.at), (5, true, 10));
    }

    #[test]
    fn a_lost_starting_point_makes_the_count_a_lower_bound() {
        let peer = SecretKey::generate().public();
        let mut evidence = Evidence::default();
        evidence.count(root(1), None, vec![(peer, confirm(root(1), 0))]);
        evidence.count(root(9), None, vec![]);
        let receipt = evidence.of(peer).unwrap().receipt.unwrap();
        assert_eq!((receipt.behind, receipt.exact), (1, false));
        // The next word from the peer makes it exact again.
        evidence.count(root(9), Some(0), vec![(peer, confirm(root(9), 0))]);
        assert!(evidence.of(peer).unwrap().receipt.unwrap().exact);
    }

    #[test]
    fn meeting_a_granted_device_ends_the_open_question() {
        let peer = SecretKey::generate().public();
        let mut evidence = Evidence::default();
        evidence.grant(
            peer,
            Granted {
                name: "phone".into(),
                at: 1,
            },
        );
        assert_eq!(evidence.granted().count(), 1);
        evidence.met(peer, 2);
        assert_eq!(evidence.granted().count(), 0);
        assert_eq!(evidence.of(peer).unwrap().at, Some(2));
    }

    #[test]
    fn evidence_survives_a_restart_and_a_damaged_file_is_just_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path(), &[3; 32], [4; 32]);
        let mut evidence = Evidence {
            port: Some(4242),
            ..Evidence::default()
        };
        evidence.count(root(1), None, vec![]);
        evidence.save(&file).unwrap();
        assert_eq!(Evidence::load(&file), evidence);
        std::fs::write(dir.path().join(file.file), b"damaged").unwrap();
        assert_eq!(Evidence::load(&file), Evidence::default());
    }
}
