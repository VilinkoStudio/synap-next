//! Counters of the work replication really did. They carry no content and no
//! addresses, and nothing decides anything from them.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

macro_rules! counters {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {
        /// Running totals since the vault was opened.
        #[derive(Default)]
        pub(crate) struct Meter { $($name: AtomicU64),+ }

        /// One reading of the totals. Subtract two readings to get an interval.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct Reading { $($(#[$doc])* pub $name: u64),+ }

        impl Meter {
            $(pub(crate) fn $name(&self, by: usize) { self.$name.fetch_add(by as u64, Relaxed); })+
            pub(crate) fn read(&self) -> Reading {
                Reading { $($name: self.$name.load(Relaxed)),+ }
            }
        }

        impl std::ops::Sub for Reading {
            type Output = Self;
            fn sub(self, before: Self) -> Self {
                Self { $($name: self.$name - before.$name),+ }
            }
        }
    };
}

counters! {
    /// Authenticated sessions that started replicating.
    sessions,
    /// Comparisons or deliveries this side started.
    rounds,
    /// Application bytes written to replication streams.
    bytes_sent,
    /// Application bytes read from replication streams.
    bytes_received,
    /// Tree nodes requested from the peer.
    nodes_fetched,
    /// Tree nodes and identities examined in the local library.
    local_reads,
    /// Block frames sent.
    frames_sent,
    /// Block frames received.
    frames_received,
    /// Commits caused by received frames.
    commits,
}
