//! Local administration and direct synchronization for one open vault.
//! No HTTP, MCP or plugin surface can issue a device invitation.
#![forbid(unsafe_code)]

mod authority;
mod bootstrap;
mod coordinator;
mod identity;
mod meter;
mod pairing;
mod reach;
mod replicate;

pub use authority::{authenticate, AdmissionError, Device, Membership, Pool, Role, ALPN};
pub use coordinator::Coordinator;
pub use meter::Reading;
pub use reach::{Conditions, Outcome, Pace, Reach, Step};
