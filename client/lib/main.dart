import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:fluent_ui/fluent_ui.dart' show FluentLocalizations;
import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';

import 'backend/ai_controller.dart';
import 'store/ui_settings.dart';
import 'backend/backend_factory.dart';
import 'backend/live_session.dart';
import 'design/platform_style.dart';
import 'design/synap_tokens.dart';
import 'scene/scene_model.dart';
import 'shell/app_shell.dart';
import 'shell/workspace_history.dart';

/// synap-client：单包多端统一入口。
///
/// - 原生端（Android/iOS/Linux/macOS/Windows）：随构建内置 `synap-bridge`（FFI），
///   默认直连本地内置库（`~/.local/share/synap/client-vault`），可在设置里切远端节点或离线演示；
/// - Web（`dart.library.js_interop`）：纯 Dart 薄客户端，无 Rust/FRB，默认走 HTTP 远端节点。
///
/// 启动时可选预览参数：
///   `flutter run --dart-define=PREVIEW_PLATFORM=apple|windows|material|linux|web`
///   `flutter run --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790`
Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();

  String? bundledInitError;
  try {
    await initBundledBackend();
  } catch (e) {
    // 缺少动态库或初始化异常时不阻塞 UI 启动，自动降级到远端/演示模式。
    bundledInitError = '$e';
  }

  const preview = String.fromEnvironment('PREVIEW_PLATFORM', defaultValue: '');
  const nodeUrl = String.fromEnvironment(
    'SYNAP_NODE_URL',
    defaultValue: 'http://127.0.0.1:8790',
  );

  final settings = await UiSettings.open();
  runApp(
    SynapClientApp(
      settings: settings,
      nodeUrl: settings.connection?.url ?? nodeUrl,
      initialStyle:
          settings.choice('style', PlatformStyle.values) ??
          parsePreviewStyle(preview),
      bundledInitError: bundledInitError,
    ),
  );
}

class SynapClientApp extends StatefulWidget {
  const SynapClientApp({
    super.key,
    required this.nodeUrl,
    this.initialStyle = PlatformStyle.auto,
    this.initialBackendMode,
    this.settings,
    this.bundledInitError,
  });

  final UiSettings? settings;
  final String nodeUrl;
  final PlatformStyle initialStyle;
  final BackendMode? initialBackendMode;
  final String? bundledInitError;

  @override
  State<SynapClientApp> createState() => _SynapClientAppState();
}

class _SynapClientAppState extends State<SynapClientApp> {
  late final StyleController _styleController;
  late final WorkspaceState _workspaceState;
  late final LiveSessionController _liveSession;
  late final AiController _aiController;
  late final WorkspaceRouter _router;

  @override
  void initState() {
    super.initState();
    final settings = widget.settings;
    _styleController = StyleController(
      initialStyle: widget.initialStyle,
      initialAppearance:
          settings?.choice('appearance', ThemeAppearance.values) ??
          ThemeAppearance.system,
    );
    _styleController.addListener(_saveAppearance);
    _workspaceState = WorkspaceState(
      settings: settings,
      bundledBackendAvailable: kBundledBackend,
      bundledInitError: widget.bundledInitError,
      initialNodeUrl: widget.nodeUrl,
    );
    final preferredMode =
        widget.initialBackendMode ??
        BackendMode.values.asNameMap()[settings?.connection?.mode];
    final localAvailable = kBundledBackend && widget.bundledInitError == null;
    final defaultMode = localAvailable
        ? BackendMode.localFfi
        : BackendMode.remoteHttp;
    final resolvedMode =
        preferredMode == BackendMode.localFfi && !localAvailable
        ? BackendMode.remoteHttp
        : preferredMode ?? defaultMode;
    _liveSession = LiveSessionController(
      initialNodeUrl: widget.nodeUrl,
      settings: settings,
      initialLocalVaultDir: settings?.connection?.vault,
      initialMode: resolvedMode,
      autoConnect: resolvedMode != BackendMode.demo,
    );
    _aiController = AiController();
    _router = WorkspaceRouter(
      SynapAppShell(
        state: _workspaceState,
        liveSession: _liveSession,
        aiController: _aiController,
        styleController: _styleController,
      ),
    );
    _liveSession.addListener(_bindAi);
    _bindAi();
  }

  void _bindAi() => _aiController.bind(_liveSession);
  Future<void> _saveAppearance() async {
    final prefs = widget.settings;
    if (prefs == null) return;
    await Future.wait([
      prefs.setText('style', _styleController.style.name),
      prefs.setText('appearance', _styleController.appearance.name),
    ]);
  }

  @override
  void dispose() {
    _liveSession.removeListener(_bindAi);
    _router.dispose();
    _aiController.dispose();
    _liveSession.dispose();
    _styleController.dispose();
    _workspaceState.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: _styleController,
      builder: (context, _) {
        final effectiveStyle = _styleController.effectiveStyle;
        final appearance = _styleController.appearance;

        return MaterialApp.router(
          routerDelegate: _router,
          routeInformationParser: const WorkspaceLocationParser(),
          title: 'Synap',
          debugShowCheckedModeBanner: false,
          themeMode: appearance.themeMode,
          theme: buildSynapThemeData(effectiveStyle, Brightness.light),
          darkTheme: buildSynapThemeData(effectiveStyle, Brightness.dark),
          supportedLocales: const [Locale('zh'), Locale('en')],
          localizationsDelegates: const [
            ...GlobalMaterialLocalizations.delegates,
            FluentLocalizations.delegate,
          ],
          builder: (context, child) {
            final brightness = Theme.of(context).brightness;
            return adw.AdwTheme(
              data: buildSynapAdwTheme(brightness),
              child: fluent.FluentTheme(
                data: buildSynapFluentTheme(brightness),
                child: child ?? const SizedBox.shrink(),
              ),
            );
          },
        );
      },
    );
  }
}
