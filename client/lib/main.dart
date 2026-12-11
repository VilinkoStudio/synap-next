import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:fluent_ui/fluent_ui.dart' show FluentLocalizations;
import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';

import 'backend/backend_factory.dart';
import 'design/platform_style.dart';
import 'design/synap_tokens.dart';
import 'scene/scene_model.dart';
import 'shell/app_shell.dart';

/// synap-client：单包多端统一入口。
///
/// - Web（`dart.library.js_interop`）：纯 Dart 薄客户端，常驻 HTTP 远端节点，无 Rust/FRB；
/// - 原生端（Android/iOS/Linux/macOS/Windows）：随构建内置 `synap-bridge`（FFI），
///   可切换远端节点；若 bridge 仍在开发中导致初始化失败，自动安全降级进入 UI 演示模式。
///
/// 启动时可选预览参数：
///   `flutter run --dart-define=PREVIEW_PLATFORM=apple|windows|material|linux|web`
Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();

  String? bundledInitError;
  try {
    await initBundledBackend();
  } catch (e) {
    // bridge 仍在开发或缺少动态库时不阻塞 UI 壳启动。
    bundledInitError = '$e';
  }

  const preview = String.fromEnvironment('PREVIEW_PLATFORM', defaultValue: '');
  const nodeUrl = String.fromEnvironment(
    'SYNAP_NODE_URL',
    defaultValue: 'http://127.0.0.1:8790',
  );

  runApp(
    SynapClientApp(
      nodeUrl: nodeUrl,
      initialStyle: parsePreviewStyle(preview),
      bundledInitError: bundledInitError,
    ),
  );
}

class SynapClientApp extends StatefulWidget {
  const SynapClientApp({
    super.key,
    required this.nodeUrl,
    this.initialStyle = PlatformStyle.auto,
    this.bundledInitError,
  });

  final String nodeUrl;
  final PlatformStyle initialStyle;
  final String? bundledInitError;

  @override
  State<SynapClientApp> createState() => _SynapClientAppState();
}

class _SynapClientAppState extends State<SynapClientApp> {
  late final StyleController _styleController;
  late final WorkspaceState _workspaceState;

  @override
  void initState() {
    super.initState();
    _styleController = StyleController(initialStyle: widget.initialStyle);
    _workspaceState = WorkspaceState(
      bundledBackendAvailable: kBundledBackend,
      bundledInitError: widget.bundledInitError,
      initialNodeUrl: widget.nodeUrl,
    );
  }

  @override
  void dispose() {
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

        return MaterialApp(
          title: 'Synap',
          debugShowCheckedModeBanner: false,
          themeMode: appearance.themeMode,
          theme: buildSynapThemeData(effectiveStyle, Brightness.light),
          darkTheme: buildSynapThemeData(effectiveStyle, Brightness.dark),
          localizationsDelegates: const [
            ...GlobalMaterialLocalizations.delegates,
            FluentLocalizations.delegate,
          ],
          builder: (context, child) {
            final brightness = Theme.of(context).brightness;
            // 将轻量 AdwTheme / FluentTheme 同步明暗挂在顶层，仅供对应平台规范的薄控件使用。
            return adw.AdwTheme(
              data: buildSynapAdwTheme(brightness),
              child: fluent.FluentTheme(
                data: buildSynapFluentTheme(brightness),
                child: child ?? const SizedBox.shrink(),
              ),
            );
          },
          home: SynapAppShell(
            state: _workspaceState,
            styleController: _styleController,
          ),
        );
      },
    );
  }
}
