Future<Map<String, dynamic>> vaultProtection(String directory) async => {
  'custody': 'remote',
};
Future<Map<String, dynamic>> prepareVaultProtection(String directory) =>
    Future.error(UnsupportedError('请在原生客户端管理本地库保护'));
Future<void> activateVaultProtection(
  String directory,
  String code,
  String deviceId,
  String master,
) => Future.error(UnsupportedError('请在原生客户端管理本地库保护'));
Future<void> recoverVault(String directory, String code) =>
    Future.error(UnsupportedError('请在原生客户端恢复本地库'));
Future<void> verifyVaultRecovery(String directory, String code) =>
    Future.error(UnsupportedError('请在原生客户端验证恢复码'));
Future<void> backupVault(String directory, String code, String destination) =>
    Future.error(UnsupportedError('请在原生客户端备份本地库'));
Future<void> restoreVault(String source, String destination, String code) =>
    Future.error(UnsupportedError('请在原生客户端恢复本地库'));
