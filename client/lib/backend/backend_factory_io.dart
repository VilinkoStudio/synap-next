import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show ExternalLibraryLoaderConfig;

import '../bridge_generated/frb_generated.dart';
import 'device_storage.dart';
import 'ffi_backend.dart';
import 'synap_backend.dart';

/// 仅供发布验收。目录由应用在沙箱中创建，外部不能指定已有资料库或钥匙串项。
Future<void> Function(Future<void> Function(String))? get launchProbe =>
    Platform.isMacOS && Platform.environment['SYNAP_LAUNCH_PROBE'] == '1'
    ? _probeLaunch
    : null;

Future<void> _probeLaunch(Future<void> Function(String) render) async {
  final temp = await Directory.systemTemp.createTemp('synap-launch-');
  final key = 'synap.probe.${temp.path.split('/').last}';
  try {
    await render('${temp.path}/vault');
    await deviceStorage.write(key: key, value: 'probe');
    try {
      if (await deviceStorage.read(key: key) != 'probe') {
        throw StateError('登录钥匙串读回失败');
      }
    } finally {
      await deviceStorage.delete(key: key);
    }
    if (await deviceStorage.read(key: key) != null) {
      throw StateError('登录钥匙串清理失败');
    }
  } finally {
    await temp.delete(recursive: true);
  }
  stdout.writeln('SYNAP_LAUNCH_OK');
  await stdout.flush();
  exit(0);
}

/// 原生端启动时调一次：初始化 FRB（Web 分支是空操作，见 backend_factory_web）。
Future<void> initBundledBackend() async {
  final library = await loadExternalLibrary(
    ExternalLibraryLoaderConfig(
      stem: 'synap_bridge',
      ioDirectory: 'build/native_assets/${Platform.operatingSystem}/',
      webPrefix: 'pkg/',
    ),
  );
  await RustLib.init(externalLibrary: library);
}

/// 原生端默认：内核嵌在本地（007 §一 FfiBackend）。
/// 设置页可一键切到远端节点（HttpBackend，手机省空间模式）。
SynapBackend createDefaultBackend(String nodeUrl, {String? dataDir}) =>
    FfiBackend(dataDir: dataDir);

/// 默认本地库路径（Web 端为空字符串）。
String get defaultBundledVaultDir => defaultLocalVaultDir();

/// 是否随包内置后端：io 端 true；Web 端 false（见 backend_factory_web）。
bool get kBundledBackend => true;
