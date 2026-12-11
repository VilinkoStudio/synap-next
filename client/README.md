# synap-client：单包多端

一个 Flutter 包，两种装配（`docs/007` §一、`docs/002` §二）：

| 构建 | 后端 | Rust | 说明 |
|---|---|---|---|
| `flutter build web --release` | `HttpBackend` 常驻远端 | 不编，无 wasm 后端 | 纯 Dart（`backend_factory.dart` 条件导出，Web 的 Dart 图里没有 FRB）；`synap-node` 托管 `build/web`（`docs/008` §二） |
| `android / ios / linux / macos / windows` | 默认 `FfiBackend` 本地内核 | `hook/build.dart` 随构建编 `synap-bridge` | 设置页可切远端节点（手机省空间模式，`docs/007` §一）；首次启动在应用目录建 `synap-vault` |

## 目录

```
client/
  lib/main.dart                    # 统一入口：接线 + WorkbenchShell + 浏览/设置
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
  lib/host/                        # 宿主壳：workbench_shell/slots/换肤门面/tokens
  lib/bridge_generated/            # FRB 产物（`just gen-client` 再生）
  hook/build.dart                  # 原生端随构建编 ../crates/synap-bridge
```

`app/lib/src/rust/` 的旧 codegen 输出（`greet` demo）没搬：已被
`bridge_generated/` 取代。`app/` 已删除（内容全部并入本包）。`web/`
暂留：`web/lab/sources/` 还有未落地的实验，先等它搬走再删；删时同步改
007/008/011 里指向 `web/` 的路径。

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
  `synap_surface::error_code`。缺口只剩 `sync_trigger`（同步传输进 bridge
  是下一步）与 `export_trigger`。
