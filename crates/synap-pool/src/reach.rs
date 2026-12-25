//! Where a device may look for its peers, and how patiently it retries.
//!
//! Nothing here grants or removes membership. A peer that cannot be reached is
//! still a member, and a reachable address still has to prove who it is.
use std::{sync::Arc, time::Duration};

use iroh::EndpointId;

/// The contact policy of one open vault.
#[derive(Clone)]
pub struct Reach {
    /// Announce this device and look for members on the local network.
    pub lan_discovery: bool,
    /// Listen on the loopback interface only.
    pub loopback_only: bool,
    /// Retry and repair timing.
    pub pace: Pace,
    /// Contact and faults decided by an experiment. Products leave this empty.
    pub conditions: Option<Arc<dyn Conditions>>,
}

impl Default for Reach {
    fn default() -> Self {
        Self {
            lan_discovery: true,
            loopback_only: false,
            pace: Pace::default(),
            conditions: None,
        }
    }
}

impl Reach {
    pub(crate) fn permits(&self, peer: EndpointId) -> bool {
        self.conditions.as_ref().is_none_or(|c| c.permits(peer))
    }

    pub(crate) fn at(&self, peer: EndpointId, step: Step) -> Outcome {
        self.conditions
            .as_ref()
            .map_or(Outcome::Proceed, |c| c.at(peer, step))
    }
}

/// How long to wait before looking again.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// Delay after the first failed contact. Doubles until `longest_retry`.
    pub first_retry: Duration,
    /// Upper bound between two attempts to reach an absent peer.
    pub longest_retry: Duration,
    /// How often a quiet session re-examines whether both sides still agree.
    pub sweep: Duration,
    /// How long an invitation can be used.
    pub invitation: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            first_retry: Duration::from_secs(2),
            longest_retry: Duration::from_secs(60),
            sweep: Duration::from_secs(60),
            invitation: Duration::from_secs(300),
        }
    }
}

impl Pace {
    /// Delay after `failures` consecutive attempts without a session.
    pub fn retry_after(&self, failures: u32) -> Duration {
        self.first_retry
            .saturating_mul(1u32 << failures.saturating_sub(1).min(16))
            .min(self.longest_retry)
    }
}

/// Points where an experiment can interfere with one peer's session, or with
/// the first copy while pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A change of the local library is about to be looked at.
    Woken,
    /// Frames arrived from the peer and are not stored yet.
    Received { frames: usize },
    /// Frames were stored; the peer has not been told.
    Stored,
}

/// What happens at a [`Step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Carry on.
    Proceed,
    /// Lose this wake-up, as if it never arrived. Same as `Proceed` elsewhere.
    Miss,
    /// Drop the connection here.
    Cut,
}

/// Lets a multi-device experiment decide who meets whom and what breaks.
pub trait Conditions: Send + Sync {
    /// Whether packets can travel between this device and `peer` right now.
    fn permits(&self, _peer: EndpointId) -> bool {
        true
    }
    /// Called at each [`Step`] of a session with `peer`.
    fn at(&self, _peer: EndpointId, _step: Step) -> Outcome {
        Outcome::Proceed
    }
}

#[cfg(test)]
mod tests {
    use super::Pace;
    use std::time::Duration;

    #[test]
    fn retries_back_off_to_a_bound() {
        let pace = Pace::default();
        let secs: Vec<_> = (1..=8).map(|n| pace.retry_after(n).as_secs()).collect();
        assert_eq!(secs, [2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(pace.retry_after(u32::MAX), Duration::from_secs(60));
    }
}
