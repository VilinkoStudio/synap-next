import 'dart:async';
import 'dart:ui' show AppExitResponse;

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:fluent_ui/fluent_ui.dart' show FluentLocalizations;
import 'package:flutter/foundation.dart' show kIsWeb, kReleaseMode;
import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';

import 'backend/ai_controller.dart';
import 'store/ui_settings.dart';
import 'backend/backend_factory.dart';
import 'backend/live_session.dart';
import 'backend/sync_pool.dart';
import 'design/platform_style.dart';
import 'design/synap_tokens.dart';
import 'shell/app_shell.dart';
import 'shell/workspace_history.dart';

/// synap-client：单包多端统一入口。
///
/// - 原生端（Android/iOS/Linux/macOS/Windows）：随构建内置 `synap-bridge`（FFI），
///   默认直连本地内置库（`~/.local/share/synap/client-vault`），可在设置里切远端节点；
/// - Web（`dart.library.js_interop`）：纯 Dart 薄客户端，无 Rust/FRB，默认连托管它的节点。
///
/// 启动时可选预览参数：
///   `flutter run --dart-define=PREVIEW_PLATFORM=apple|windows|material|linux|web`
///   `flutter run --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790`
Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();

  final probe = launchProbe;
  if (probe != null) {
    await initBundledBackend();
    await probe((directory) async {
      final key = GlobalKey<_SynapClientAppState>();
      runApp(SynapClientApp(key: key, nodeUrl: '', initialVault: directory));
      await WidgetsBinding.instance.waitUntilFirstFrameRasterized;
      final session = key.currentState!._liveSession;
      if (session.connecting) {
        final ready = Completer<void>();
        void connected() {
          if (!session.connecting && !ready.isCompleted) ready.complete();
        }

        session.addListener(connected);
        await ready.future;
        session.removeListener(connected);
      }
      if (session.localVaultDir != directory || session.status == null) {
        throw StateError(session.error ?? '临时库未打开');
      }
      await session.backend!.close();
    });
    return;
  }

  String? bundledInitError;
  try {
    await initBundledBackend();
  } catch (e) {
    // 缺少动态库或初始化异常时不阻塞 UI 启动，自动降级到远端节点。
    bundledInitError = '$e';
  }

  const preview = String.fromEnvironment('PREVIEW_PLATFORM', defaultValue: '');
  const configuredNode = String.fromEnvironment('SYNAP_NODE_URL');
  // 发布的网页由节点托管，接口就在同一个地址上；别的设备打开时不能指向它自己的回环地址。
  final nodeUrl = configuredNode.isNotEmpty
      ? configuredNode
      : kIsWeb && kReleaseMode
      ? Uri.base.origin
      : 'http://127.0.0.1:8790';

  final settings = await UiSettings.open();
  runApp(
    SynapClientApp(
      settings: settings,
      nodeUrl: nodeUrl,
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
    this.initialVault,
    this.settings,
    this.bundledInitError,
  });

  final UiSettings? settings;
  final String nodeUrl;
  final PlatformStyle initialStyle;
  final BackendMode? initialBackendMode;
  final String? initialVault;
  final String? bundledInitError;

  @override
  State<SynapClientApp> createState() => _SynapClientAppState();
}

class _SynapClientAppState extends State<SynapClientApp> {
  late final StyleController _styleController;
  late final LiveSessionController _liveSession;
  late final AiController _aiController;
  late final WorkspaceRouter _router;
  late final AppLifecycleListener _lifecycle;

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
    final localAvailable = kBundledBackend && widget.bundledInitError == null;
    final defaultMode = localAvailable
        ? BackendMode.localFfi
        : BackendMode.remoteHttp;
    final preferredMode = widget.initialBackendMode;
    final resolvedMode =
        preferredMode == BackendMode.localFfi && !localAvailable
        ? BackendMode.remoteHttp
        : preferredMode ?? defaultMode;
    _liveSession = LiveSessionController(
      initialNodeUrl: widget.nodeUrl,
      initialLocalVaultDir: widget.initialVault,
      settings: settings,
      initialMode: resolvedMode,
      localBackendAvailable: localAvailable,
    );
    _aiController = AiController();
    _router = WorkspaceRouter(
      SynapAppShell(
        liveSession: _liveSession,
        aiController: _aiController,
        styleController: _styleController,
        bundledBackendAvailable: kBundledBackend,
        bundledInitError: widget.bundledInitError,
      ),
    );
    _liveSession.addListener(_bindAi);
    _bindAi();
    // 合上盖子、切到后台以后，连接多半已经断了。回来时马上去找，不等退避。
    _lifecycle = AppLifecycleListener(
      onResume: () {
        if (_liveSession.backend case final SyncPoolHost host) host.wakeSync();
      },
      // 切走以后系统可能随时把应用收掉，还没落盘的字趁现在存好。
      onHide: () => unawaited(_liveSession.flushWritings()),
      onExitRequested: () async {
        if (await _liveSession.flushWritings()) return AppExitResponse.exit;
        final overlay = _router.navigatorKey?.currentState?.overlay;
        if (overlay == null || !overlay.mounted) return AppExitResponse.cancel;
        final leave = await showDialog<bool>(
          context: overlay.context,
          builder: (context) => AlertDialog(
            title: const Text('有草稿还没有保存'),
            content: const Text('现在退出，未保存的文字可能丢失。请先检查连接或复制文字。'),
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(context, true),
                child: const Text('仍然退出'),
              ),
              FilledButton(
                onPressed: () => Navigator.pop(context, false),
                child: const Text('返回写作'),
              ),
            ],
          ),
        );
        return leave == true ? AppExitResponse.exit : AppExitResponse.cancel;
      },
    );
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
    _lifecycle.dispose();
    _liveSession.removeListener(_bindAi);
    _router.dispose();
    _aiController.dispose();
    _liveSession.dispose();
    _styleController.dispose();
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
            final theme = Theme.of(context);
            final brightness = theme.brightness;
            // 宽窗口里的提示条不横贯整个画布。
            final wide =
                MediaQuery.sizeOf(context).width >= SynapBreakpoints.padding;
            return adw.AdwTheme(
              data: buildSynapAdwTheme(brightness),
              child: fluent.FluentTheme(
                data: buildSynapFluentTheme(brightness),
                child: Theme(
                  data: wide
                      ? theme.copyWith(
                          snackBarTheme: theme.snackBarTheme.copyWith(
                            width: 420,
                          ),
                        )
                      : theme,
                  child: child ?? const SizedBox.shrink(),
                ),
              ),
            );
          },
        );
      },
    );
  }
}
