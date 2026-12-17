/// 后端装配点：同一 UI，两种接线（007 §一）。
///
/// - io（Android/iOS/Linux/macOS/Windows）：`FfiBackend`，内核嵌在本地，
///   `hook/build.dart` 随构建编 `synap-bridge`；可切远端节点。
/// - Web：`HttpBackend`，常驻远端连接，不编 Rust、不含 wasm 后端。
///
/// 条件导出保证 Web 构建的 Dart 图里没有 FRB：`frb_generated.web.dart`
/// 残留已删除，不得接 `RustLib.init`。
library;
export 'backend_factory_io.dart' if (dart.library.js_interop) 'backend_factory_web.dart';
