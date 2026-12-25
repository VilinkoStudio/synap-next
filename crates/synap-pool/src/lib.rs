//! Local administration and direct synchronization for one open vault.
//! No HTTP, MCP or plugin surface can issue a device invitation.
#![forbid(unsafe_code)]

mod authority;
mod bootstrap;
mod coordinator;
mod directory;
mod evidence;
mod identity;
mod links;
mod meter;
mod pairing;
mod reach;
mod sealed;
mod session;
mod status;
mod trouble;
mod wire;

pub use authority::{authenticate, AdmissionError, Device, Membership, Pool, Role, ALPN};
pub use coordinator::Coordinator;
pub use meter::Reading;
pub use reach::{Conditions, Outcome, Pace, Reach, Step};
pub use trouble::Trouble;
