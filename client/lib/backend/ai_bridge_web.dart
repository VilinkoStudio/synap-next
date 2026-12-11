import "synap_backend.dart";

Future<String> aiConfigure({
  required String dataDir,
  required bool enabled,
  required String baseUrl,
  required String apiKey,
  required String model,
}) => Future.error(UnsupportedError('Web 客户端暂不支持进程内 AI Worker'));

Future<String> aiStatus() =>
    Future.error(UnsupportedError('Web 客户端暂不支持进程内 AI Worker'));

Future<String> aiEnqueue({
  required String sceneId,
  String? sceneTitle,
  required String text,
  String? intentHint,
}) => Future.error(UnsupportedError('Web 客户端暂不支持进程内 AI Worker'));

Stream<String> aiWatchStart(BigInt subId) => const Stream.empty();

Future<void> aiWatchCancel(BigInt subId) async {}

Future<String> aiDraftAction({
  required String itemId,
  required String action,
  String? followUp,
}) => Future.error(UnsupportedError('Web 客户端暂不支持进程内 AI Worker'));

Future<SynapBackend> aiDraftBackend(String id) =>
    Future.error(UnsupportedError('当前平台没有本地草稿'));
