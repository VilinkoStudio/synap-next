import 'dart:convert';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import '../bridge_generated/api.dart' as bridge;

const _storage = FlutterSecureStorage(
  iOptions: IOSOptions(
    accessibility: KeychainAccessibility.unlocked_this_device,
  ),
  mOptions: MacOsOptions(
    accessibility: KeychainAccessibility.unlocked_this_device,
  ),
);
String _key(String deviceId) => 'synap.vault.master.$deviceId';

Future<Map<String, dynamic>> vaultProtection(String directory) async =>
    jsonDecode(await bridge.bridgeVaultProtection(dataDir: directory))
        as Map<String, dynamic>;

Future<String?> vaultMaster(String deviceId) =>
    _storage.read(key: _key(deviceId));

Future<void> _saveMaster(String deviceId, String master) async {
  await _storage.write(key: _key(deviceId), value: master);
  if (await _storage.read(key: _key(deviceId)) != master) {
    throw StateError('系统密钥库读回验证失败，请重试');
  }
}

Future<Map<String, dynamic>> prepareVaultProtection(String directory) async {
  final protection = await vaultProtection(directory);
  String? master;
  if (protection['custody'] == 'external') {
    master = await vaultMaster(protection['device_id'] as String);
    if (master == null) throw StateError('请先用恢复码重新解锁');
  }
  return jsonDecode(
        await bridge.bridgeVaultSecurity(
          dataDir: directory,
          action: 'prepare',
          masterKey: master,
        ),
      )
      as Map<String, dynamic>;
}

Future<void> activateVaultProtection(
  String directory,
  String code,
  String deviceId,
  String master,
) async {
  await _saveMaster(deviceId, master);
  final stored = await vaultMaster(deviceId);
  await bridge.bridgeVaultSecurity(
    dataDir: directory,
    action: 'activate',
    recoveryCode: code,
    masterKey: stored,
  );
}

Future<void> recoverVault(String directory, String code) async {
  final master = await bridge.bridgeRecoverVault(
    dataDir: directory,
    recoveryCode: code,
  );
  final state = await vaultProtection(directory);
  await _saveMaster(state['device_id'] as String, master);
}

Future<void> verifyVaultRecovery(String directory, String code) async {
  await bridge.bridgeVaultSecurity(
    dataDir: directory,
    action: 'verify',
    recoveryCode: code,
  );
}

Future<void> backupVault(
  String directory,
  String code,
  String destination,
) async {
  await bridge.bridgeVaultSecurity(
    dataDir: directory,
    action: 'backup',
    recoveryCode: code,
    destination: destination,
  );
}

Future<void> restoreVault(
  String source,
  String destination,
  String code,
) async {
  await bridge.bridgeRestoreVault(
    source: source,
    destination: destination,
    recoveryCode: code,
  );
  await recoverVault(destination, code);
}
