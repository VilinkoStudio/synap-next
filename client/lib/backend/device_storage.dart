import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// macOS 的 ad-hoc 签名没有开发团队分配的访问组。使用系统登录钥匙串，
/// 不申请共享组，也不在读写失败时退回到明文偏好。
const deviceStorage = FlutterSecureStorage(
  iOptions: IOSOptions(
    accessibility: KeychainAccessibility.unlocked_this_device,
  ),
  mOptions: MacOsOptions(
    accountName: 'dev.synap.synapApp',
    usesDataProtectionKeychain: false,
    accessibility: KeychainAccessibility.unlocked_this_device,
  ),
);
