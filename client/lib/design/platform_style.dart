import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

/// 平台视觉规范：不强行发明品牌皮肤，而是让外壳与基础控件贴合各平台设计规范。
///
/// 内部场景与插件页面（`lib/scene/`）严禁读取此枚举；
/// 只有 `lib/design/` 与 `lib/shell/` 消费平台差异。
enum PlatformStyle {
  /// 跟随当前运行平台：Web 走中性扁平，其余按本机 OS 规范。
  auto,

  /// Apple HIG（macOS / iOS）：中性灰侧栏、细发丝线、Cupertino 控件、无水波纹。
  apple,

  /// Windows WinUI 3 / Fluent：Mica 层次底色、4–6px 圆角、左侧强调竖条选中态。
  windows,

  /// Android Material 3：Tonal 色面分层、药丸导航选中态、真实水波纹。
  material,

  /// Linux GNOME / Yaru：Yaru 标准主题色阶、结构化边框与紧凑信息密度。
  linux,

  /// Web 端：中性克制扁平（无投影、1px 细边、即时 hover，常驻 HTTP 远端节点）。
  web,
}

extension PlatformStyleMeta on PlatformStyle {
  String get label => switch (this) {
        PlatformStyle.auto => '跟随本机',
        PlatformStyle.apple => 'Apple (HIG)',
        PlatformStyle.windows => 'Windows (Fluent)',
        PlatformStyle.material => 'Android (M3)',
        PlatformStyle.linux => 'Linux (Adwaitter · GTK4)',
        PlatformStyle.web => 'Web (扁平)',
      };

  String get shortLabel => switch (this) {
        PlatformStyle.auto => '本机规范',
        PlatformStyle.apple => 'Apple',
        PlatformStyle.windows => 'Windows',
        PlatformStyle.material => 'Material 3',
        PlatformStyle.linux => 'Linux',
        PlatformStyle.web => 'Web',
      };

  String get description => switch (this) {
        PlatformStyle.auto => '自动采用当前设备对应的平台设计规范',
        PlatformStyle.apple => 'macOS / iOS 规范 · 中性侧栏、极细分割线与 Cupertino 控件',
        PlatformStyle.windows => 'WinUI 3 规范 · Mica 层次、小圆角与左侧强调竖条',
        PlatformStyle.material => 'Material 3 规范 · Tonal 色面、药丸导航与柔和圆角',
        PlatformStyle.linux => 'GNOME / GTK4 Libadwaita 规范 · 柔和层次卡片、平铺顶栏与中性选中态',
        PlatformStyle.web => 'Web 薄客户端规范 · 零阴影、1px 细线与即时交互',
      };

  IconData get icon => switch (this) {
        PlatformStyle.auto => Icons.devices_outlined,
        PlatformStyle.apple => Icons.laptop_mac_outlined,
        PlatformStyle.windows => Icons.desktop_windows_outlined,
        PlatformStyle.material => Icons.phone_android_outlined,
        PlatformStyle.linux => Icons.terminal_outlined,
        PlatformStyle.web => Icons.language_outlined,
      };
}

/// 明暗外观模式，与平台规范正交组合。
enum ThemeAppearance { system, light, dark }

extension ThemeAppearanceMeta on ThemeAppearance {
  String get label => switch (this) {
        ThemeAppearance.system => '跟随系统',
        ThemeAppearance.light => '浅色',
        ThemeAppearance.dark => '深色',
      };

  ThemeMode get themeMode => switch (this) {
        ThemeAppearance.system => ThemeMode.system,
        ThemeAppearance.light => ThemeMode.light,
        ThemeAppearance.dark => ThemeMode.dark,
      };

  IconData get icon => switch (this) {
        ThemeAppearance.system => Icons.brightness_auto_outlined,
        ThemeAppearance.light => Icons.light_mode_outlined,
        ThemeAppearance.dark => Icons.dark_mode_outlined,
      };
}

/// 全局视觉规范控制器：可在运行时实时切换平台规范与明暗模式，用于调试与用户偏好。
class StyleController extends ChangeNotifier {
  StyleController({
    PlatformStyle initialStyle = PlatformStyle.auto,
    ThemeAppearance initialAppearance = ThemeAppearance.system,
  })  : _style = initialStyle,
        _appearance = initialAppearance;

  PlatformStyle _style;
  ThemeAppearance _appearance;

  PlatformStyle get style => _style;
  ThemeAppearance get appearance => _appearance;

  /// 解析当前实际生效的具体规范（永不返回 `auto`）。
  PlatformStyle get effectiveStyle {
    if (_style != PlatformStyle.auto) return _style;
    if (kIsWeb) return PlatformStyle.web;
    return switch (defaultTargetPlatform) {
      TargetPlatform.macOS || TargetPlatform.iOS => PlatformStyle.apple,
      TargetPlatform.windows => PlatformStyle.windows,
      TargetPlatform.linux => PlatformStyle.linux,
      TargetPlatform.android || TargetPlatform.fuchsia => PlatformStyle.material,
    };
  }

  /// 本机真实平台规范（用于设置页展示“当前本机”）。
  PlatformStyle get nativeStyle {
    if (kIsWeb) return PlatformStyle.web;
    return switch (defaultTargetPlatform) {
      TargetPlatform.macOS || TargetPlatform.iOS => PlatformStyle.apple,
      TargetPlatform.windows => PlatformStyle.windows,
      TargetPlatform.linux => PlatformStyle.linux,
      TargetPlatform.android || TargetPlatform.fuchsia => PlatformStyle.material,
    };
  }

  void setStyle(PlatformStyle next) {
    if (_style == next) return;
    _style = next;
    notifyListeners();
  }

  void setAppearance(ThemeAppearance next) {
    if (_appearance == next) return;
    _appearance = next;
    notifyListeners();
  }

  void cycleAppearance() {
    final next = switch (_appearance) {
      ThemeAppearance.system => ThemeAppearance.light,
      ThemeAppearance.light => ThemeAppearance.dark,
      ThemeAppearance.dark => ThemeAppearance.system,
    };
    setAppearance(next);
  }
}

/// 解析启动参数 `--dart-define=PREVIEW_PLATFORM=...` 到 `PlatformStyle`。
PlatformStyle parsePreviewStyle(String raw) {
  return switch (raw.toLowerCase()) {
    'apple' || 'macos' || 'ios' => PlatformStyle.apple,
    'windows' || 'fluent' => PlatformStyle.windows,
    'material' || 'android' => PlatformStyle.material,
    'linux' || 'yaru' => PlatformStyle.linux,
    'web' || 'flat' => PlatformStyle.web,
    _ => PlatformStyle.auto,
  };
}
