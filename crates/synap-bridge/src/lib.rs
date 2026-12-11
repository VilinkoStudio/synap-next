//! synap-bridge:唯一的 FFI 薄层.
//!
//! flutter_rust_bridge 的 codegen 只扫这里。业务不写在这里，
//! 只做类型翻译 + 转发到 `synap-engine`，订阅走 `StreamSink<String>`。

mod api;
mod frb_generated; /* AUTO INJECTED BY flutter_rust_bridge. This line may not be auto accurate, you can change it according to your needs. */

pub use api::{
    bridge_call_entity, bridge_close_vault, bridge_create_entity, bridge_draft, bridge_get_entity,
    bridge_metadata, bridge_open_vault, bridge_ping, bridge_plugin, bridge_read, bridge_rows,
    bridge_status, bridge_version, bridge_watch_cancel, bridge_watch_start,
};
