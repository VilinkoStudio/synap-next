import '../bridge_generated/frb_generated.dart';
import 'ffi_backend.dart';
import 'synap_backend.dart';

/// 原生端启动时调一次：初始化 FRB（Web 分支是空操作，见 backend_factory_web）。
Future<void> initBundledBackend() => RustLib.init();

/// 原生端默认：内核嵌在本地（007 §一 FfiBackend）。
/// 设置页可一切到远端节点（HttpBackend，手机省空间模式）。
SynapBackend createDefaultBackend(String nodeUrl) => FfiBackend();

/// 是否随包内置后端：io 端 true；Web 端 false（见 backend_factory_web）。
bool get kBundledBackend => true;
