bool get canChooseVaultDirectory => false;
bool get canRevealVaultDirectory => false;
Future<String?> chooseVaultDirectory() async => null;
Future<Map<String, dynamic>> maintainVault(
  String directory,
  String action, {
  String? argument,
  String? destination,
  String? expectedRoot,
}) => Future.error(UnsupportedError('请在原生客户端管理本地库文件'));
Future<void> revealVaultDirectory(String directory) =>
    Future.error(UnsupportedError('浏览器无法打开本地库目录'));
