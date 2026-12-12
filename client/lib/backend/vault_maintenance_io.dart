import 'dart:convert';
import 'dart:io';
import 'package:file_selector/file_selector.dart';
import '../bridge_generated/api.dart' as bridge;

bool get canChooseVaultDirectory => !Platform.isIOS;
bool get canRevealVaultDirectory =>
    Platform.isLinux || Platform.isMacOS || Platform.isWindows;

Future<String?> chooseVaultDirectory() => getDirectoryPath();

Future<Map<String, dynamic>> maintainVault(
  String directory,
  String action, {
  String? argument,
  String? destination,
  String? expectedRoot,
}) async {
  final paths = [
    directory,
    if (['export', 'import', 'backup'].contains(action)) argument ?? '',
    if (action == 'restore') destination ?? '',
  ];
  if (paths.any((path) => path.isEmpty || !Directory(path).isAbsolute)) {
    throw ArgumentError('请使用完整的本地目录路径');
  }
  return jsonDecode(
        await bridge.bridgeVaultMaintenance(
          dataDir: directory,
          action: action,
          argument: argument,
          destination: destination,
          expectedRoot: expectedRoot,
        ),
      )
      as Map<String, dynamic>;
}

Future<void> revealVaultDirectory(String directory) async {
  final command = Platform.isMacOS
      ? 'open'
      : Platform.isWindows
      ? 'explorer.exe'
      : 'xdg-open';
  final result = await Process.run(command, [directory]);
  if (result.exitCode != 0) throw StateError('无法打开文件管理器');
}
