import 'http_backend.dart';
import 'synap_backend.dart';

/// 网页没有原生安装包或本机钥匙串。
Future<void> Function(Future<void> Function(String))? get launchProbe => null;

/// Web 无 FRB：空操作（io 分支调 RustLib.init，见 backend_factory_io）。
Future<void> initBundledBackend() async {}

/// Web 端：常驻远端连接，无本地库、无 wasm 后端（008 §二）。
/// 本文件是 `backend_factory.dart` 在 `dart.library.js_interop` 下的分支，
/// 永不 import `ffi_backend.dart` / `bridge_generated`，Web 构建纯 Dart。
SynapBackend createDefaultBackend(String nodeUrl, {String? dataDir}) =>
    HttpBackend(baseUrl: nodeUrl);

/// Web 端无本地库路径。
String get defaultBundledVaultDir => '';

/// Web 不随包内置后端：经 HTTP 连节点，节点托管 `build/web`（008 §二）。
bool get kBundledBackend => false;
