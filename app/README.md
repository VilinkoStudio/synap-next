# Synap Android 客户端

本目录是采用 Material 组件和 `.synap` 插件的 Flutter 工程。用 Android Studio 打开 `app/`，通过 Flutter 运行配置启动 `lib/main.dart`。

| 路径 | 内容 |
| --- | --- |
| `lib/main.dart`、`lib/synap_app.dart` | 启动、偏好设置和应用主题 |
| `lib/shell/`、`lib/screens/` | 自适应导航、看板和设置页面 |
| `lib/theme/`、`lib/ai/` | 主题方案和 AI 服务商配置 |
| `lib/plugins/`、`assets/plugins/` | 声明式插件的解析、管理、渲染、编辑器和随包示例 |
| `lib/backend/`、[`synap-app-bridge`](../crates/synap-app-bridge/) | Dart 数据接口及本客户端使用的 Rust JSON 桥接 |
| `android/`、`hook/` | Android 原生工程和 Rust 构建脚本 |
| `test/` | 页面、插件和本地数据读写测试 |

## 运行与调试

在本目录使用 Flutter 3.50.1 和已配置的 Android SDK 运行。

~~~powershell
flutter pub get
flutter run
~~~

紧凑窗口使用底部导航，600 逻辑像素起使用默认收起的全高侧栏。设置页支持主题设置、AI 服务商和插件管理。

看板提供 To do、Note List、日历三个声明式 UI 插件。笔记和任务通过 Rust runtime 写入本地 redb 卷，UI 描述通过宿主映射为 Material 组件。插件导入和分享统一使用 UTF-8 JSON 内容的 `.synap` 文件，必须声明名称、版本和 UI / 数据库类型。数据库类包在 `source` 字段中携带 Lua 源码。

制作自己的看板插件只需一个文本编辑器和已安装的 Android 客户端。完整示例、控件说明和导入步骤见[前端插件开发指南](docs/ui-plugins.md)。

构建需要 Rust stable，以及目标平台的工具链。Android 需要 Android SDK / NDK，首次运行前安装设备对应的 Rust target。

~~~powershell
rustup target add aarch64-linux-android x86_64-linux-android
flutter run -d <device-id>
~~~

`hook/build.dart` 使用 Flutter 提供的 NDK 编译器构建 Rust 桥接，并将动态库作为 native asset 打包。在 `app/` 下运行 `flutter analyze` 和 `flutter test`，在仓库根目录运行 `cargo test --locked -p synap-app-bridge`。

Android 工程使用 AGP 9 的 Built-in Kotlin，`share_plus` 固定为支持该机制的 13.3.1。

ARM 构建在最终原生库中链接 NDK compiler runtime，以提供 LuaJIT 所需的指令缓存刷新实现。LuaJIT GC64 使用 47 位指针，Android 应用清单设置 `allowNativeHeapPointerTagging=false`，使 mlua 的受限内存分配器在 ARM64 上正常创建虚拟机。后续替换 LuaJIT 或其分配器时应重新评估这一兼容设置。

Windows 主机交叉编译 Android 的 LuaJIT 还需要 PATH 中提供 GCC、GNU make 和 POSIX shell，可使用 w64devkit。请让终端或 Android Studio 继承该工具链的 bin 路径。NDK 的 clang、llvm-ar、llvm-strip 由 build hook 自动配置。
