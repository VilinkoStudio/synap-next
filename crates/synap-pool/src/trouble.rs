//! One vocabulary for everything a person may have to know about.
//!
//! The kernel only names what happened. Wording, tone and the next step belong
//! to the client, in one table there. A peer that is simply not around is not
//! in this list.
use serde::Serialize;

macro_rules! troubles {
    ($($(#[$doc:meta])* $name:ident = $code:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
        pub enum Trouble { $($(#[$doc])* #[serde(rename = $code)] $name),+ }

        impl Trouble {
            /// Stable code, safe to log, show and copy into a report.
            pub fn code(self) -> &'static str {
                match self { $(Self::$name => $code),+ }
            }
        }
    };
}

troubles! {
    // Between two members.
    /// The peer runs a build that speaks another version of this protocol.
    Version = "version",
    /// The peer could not prove membership, or did not accept ours.
    Identity = "identity",
    /// Content from the peer did not pass this device's checks.
    Content = "content",
    /// The peer did not accept content from this device.
    Refused = "refused",
    /// More changes than one exchange may carry.
    TooLarge = "too_large",
    /// The peer said something this protocol does not allow.
    Protocol = "protocol",

    // On this device.
    /// The local library or its directory could not be read or written.
    Storage = "storage",
    /// No socket could be opened, so nobody can reach this device.
    Listen = "listen",
    /// The library is closed or being switched.
    Closed = "closed",
    /// Device sync has not been turned on for this library.
    Disabled = "disabled",
    /// Device sync is paused.
    Paused = "paused",
    /// The network is still starting.
    NotReady = "not_ready",
    /// The device name is empty, too long or unprintable.
    Name = "name",
    /// The request itself makes no sense.
    Request = "request",

    // While adding a device.
    /// Not an invitation, or one that was already used.
    Invitation = "invitation",
    /// The invitation ran out.
    Expired = "expired",
    /// The other device cannot be reached or went away.
    Unreachable = "unreachable",
    /// The digits do not match.
    Code = "code",
    /// Someone stopped the pairing.
    Cancelled = "cancelled",
    /// Another pairing is still in progress.
    Busy = "busy",
    /// This device may not introduce others.
    NoInviteRight = "no_invite_right",
    /// The pool holds as many devices as it can.
    Full = "full",
    /// The target directory exists already or cannot be created.
    Place = "place",
    /// The first copy did not arrive completely or did not verify.
    Copy = "copy",
    /// The device was admitted, but never said that its copy is ready.
    Handover = "handover",
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Trouble {}
