//! `synap-engine`: the opened vault both surfaces share.
//!
//! `synap-node` (serve/CLI/sync) and `synap-bridge` (FFI) open the same
//! [`EngineLibrary`]: one library thread owns the `Engine` (Lua is not
//! `Send`), every call is a `Job` sent over `mpsc`, main-root changes are
//! broadcast to [`MainWatcher`] subscribers. HTTP's `/v1/watch` and FFI
//! subscriptions both read from that broadcast; neither writes its own
//! listener. New semantics land here once, never once per transport.

pub mod config;
mod gc;
pub mod library;
pub mod maintenance;
pub mod security;
pub mod vault;

/// Engine version for diagnostics and native clients, independent of an open vault.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use library::{
    open_session, open_session_with_key, with_engine, EngineLibrary, MainWatcher, Session,
    SessionError,
};
