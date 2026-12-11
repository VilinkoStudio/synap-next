import '../bridge_generated/api.dart' as bridge;

Future<String> aiConfigure({
  required String dataDir,
  required bool enabled,
  required String baseUrl,
  required String apiKey,
  required String model,
}) =>
    bridge.bridgeAiConfigure(
      dataDir: dataDir,
      enabled: enabled,
      baseUrl: baseUrl,
      apiKey: apiKey,
      model: model,
    );

Future<String> aiStatus() => bridge.bridgeAiStatus();

Future<String> aiEnqueue({
  required String sceneId,
  String? sceneTitle,
  required String text,
  String? intentHint,
}) =>
    bridge.bridgeAiEnqueue(
      sceneId: sceneId,
      sceneTitle: sceneTitle,
      text: text,
      intentHint: intentHint,
    );

Stream<String> aiWatchStart(BigInt subId) =>
    bridge.bridgeAiWatchStart(subId: subId);

Future<void> aiWatchCancel(BigInt subId) =>
    bridge.bridgeAiWatchCancel(subId: subId);

Future<String> aiDraftAction({
  required String itemId,
  required String action,
  String? followUp,
}) =>
    bridge.bridgeAiDraftAction(
      itemId: itemId,
      action: action,
      followUp: followUp,
    );
