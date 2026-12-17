# synap-client：单包多端

一个 Flutter 包，两种装配（`docs/007` §一、`docs/002` §二）：

| 构建 | 后端 | Rust | 说明 |
|---|---|---|---|
| `flutter build web --release` | `HttpBackend` 常驻远端 | 不编，无 wasm 后端 | 纯 Dart（`backend_factory.dart` 条件导出，Web 的 Dart 图里没有 FRB）；`synap-node` 托管 `build/web`（`docs/008` §二） |
| `android / ios / linux / macos / windows` | 默认 `FfiBackend` 本地内核 | `hook/build.dart` 随构建编 `synap-bridge` | 设置页可切远端节点（手机省空间模式，`docs/007` §一）；首次启动在应用目录建 `synap-vault` |

## 目录

```
client/
  lib/main.dart                    # 统一入口：接线 + SynapAppShell + 浏览/设置
  lib/backend/
    synap_backend.dart             # 窄腰抽象（007 §一 6 类）
    http_backend.dart              # 远端实现：HTTP read + WS watch（web/升级，
                                   #   dart:html → web_socket_channel）
    ffi_backend.dart               # 本地实现：转调 bridge_generated
    backend_factory{,_io,_web}.dart # 条件装配 + initBundledBackend
  lib/store/range_store.dart       # 通用行窗口（web WindowController 升级）
  lib/views/view.dart              # View 契约（007 §二.2）
  lib/views/generic_trait_view.dart # 通用 Trait 视图（web fallback_view 转正，011）
  lib/views/create_form.dart       # 按 construct.args 的新建表单
  lib/views/lab_pages.dart         # 查询/订阅/目录检查器（调试入口）
  lib/shell/                       # 应用壳、共享投影目录、移动导航和录入、连接页/检查器/终端
  lib/bridge_generated/            # FRB 产物（`just gen-client` 再生）
  hook/build.dart                  # 原生端随构建编 ../crates/synap-bridge
```

`app/lib/src/rust/` 的旧 codegen 输出（`greet` demo）没搬：已被
`bridge_generated/` 取代。`app/` 已删除（内容全部并入本包）。`web/`
暂留：`web/lab/sources/` 还有未落地的实验，先等它搬走再删；删时同步改
007/008/011 里指向 `web/` 的路径。

## 导航

桌面侧栏列出当前库可浏览的页面，每个页面由对应投影提供数据。Linux 的 GTK3 标题栏、macOS 工具栏和 Windows 标题栏都可以打开目录搜索。Web 将投影与记录路径写入地址栏，支持刷新、前进和后退。

iOS 和 Android 共用「今天」「情景」「浏览」三个入口，每个入口保留自己的返回路径。投影从「浏览」进入。「记一条」允许只为本次录入选择情景。记录与情景成员关系在同一草稿中提交。页面和投影渲染器由桌面、移动端共用。

## 构建

```bash
# Web 薄客户端（纯 Dart）
flutter build web --release --dart-define=SYNAP_NODE_URL=https://node.example.com

# 桌面 / 手机（含后端）
flutter build linux --release        # / windows / macos / apk / ipa
flutter run -d linux --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790

# FRB 再生（读 app/flutter_rust_bridge.yaml 同源配置）
just gen-client
```

`hook/build.dart` 的 native-assets 钩子在 Web 构建不执行（Web 不支持
native assets），Web 产物天然无 Rust。`SYNAP_NODE_URL` 也可在设置页里改。

## 现状与缺口

- Web + 远端节点：全链路可用（浏览 / 新建 / 详情 / 标准动作 / 检查器）。
- io 本地模式：`open/status/rows/read/get/create/call/metadata/plugin/draft/
  watch` 全通——`synap-bridge` 是 HTTP 路由表的 1:1 镜像（对照表见
  `crates/synap-bridge/src/api.rs` 头注释），进出同 JSON 字节，错误码共用
  `synap_surface::error_code`。

## 同步对端

本地库在「设置 → 同步」添加 `synap-relay` 的 WebSocket 地址，例如
`ws://127.0.0.1:8787/v1/sync/ws`。跨网络使用 `wss://`，否则 API Key 会以明文传输。
地址和启停状态仅保存在本机，API Key 交给系统密钥库。打开库时自动重连已启用的对端，
关库时断开。移除对端不会删除中继上已有的数据。

同一个中继存储空间只给一个库使用。另一台设备应先恢复该库的完整备份，再连接同一个中继；
新建同名库或导入明文不会得到相同的内容密钥。同步覆盖整个主库的加密历史，包含插件和
保存在库内的模型服务配置。远端 HTTP 模式不在客户端复制库，由 `synap-node serve --relay`
管理同步；节点的 HTTP 地址不是中继地址。

## 本地库保护

新建库默认不启用加密保护，用户可在设置中主动开启。默认沿用 `Embedded` 存储格式，主密钥随库保存，持有完整库文件即可读取。开启后改为 `External`，从库内移除主密钥并交由系统密钥库保管。

设置中的「安全与恢复」支持生成与验证恢复码、系统密钥库保管主密钥、更换恢复码、创建完整加密备份及恢复到新目录。目录输入采用完整路径，备份与恢复目标必须尚不存在。恢复记录随备份目录保存，恢复码应另存到密码管理器或离线记录中。

Linux 需要 `libsecret` 及正在运行的 Secret Service。平台密钥库写入和读回验证成功后才启用保护。系统密钥库丢失时，可在同一页面输入恢复码重新解锁。Apple 构建包含 Keychain entitlements，Android 自动备份排除设备密钥库的共享偏好。具体存储格式与兼容性见 `docs/005-synap-store.md` 的库保护与离线恢复章节。

`flutter test test/vault_recovery_test.dart` 使用真实 Rust 引擎和 FFI，平台密钥库由内存替身模拟，覆盖重启、丢失密钥库和恢复记录。平台授权弹窗和钥匙串访问策略需要在目标设备验收。

## 库管理、数据与诊断

设置中的「连接与库」支持创建新库、打开已有库和最近使用列表。创建使用尚不存在的目录，打开会先检查库配置与卷文件。连接失败会尝试恢复原连接，成功后才保存新的默认连接。本机最近使用列表保留 10 项。

「数据与备份」提供明文目录导出、导入草稿预览、确认应用、丢弃，以及未启用保护库的完整备份和恢复。导出包含当前记录与插件源码，可能包含模型服务凭据。导入会先在草稿中安装目录内的插件，再按草稿定义校验记录。文件错误会丢弃整份导入草稿，错误明细保留在界面。完整备份包括历史与设备身份，目标必须为新目录，复制后验证页数据。受保护库继续使用「安全与恢复」中的恢复码流程。

「关于与调试」提供应用版本、内核版本、库配置格式、卷文件大小和加载问题。可复制的诊断报告只包含明确列出的版本、状态和数量字段。目录选择由 `file_selector` 提供，桌面端可打开所在文件夹，iOS 使用路径输入。系统文件访问权限及持久访问能力仍需在各目标设备验收。
