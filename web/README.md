# synap_web

Synap 的 Web 薄客户端，与 `app/`（Flutter 原生：桌面与手机，经 FFI 嵌本地内核）分离。

- 浏览器里**不运行内核**，不编译 wasm 后端，无 `flutter_rust_bridge` 依赖。
- 唯一后端是 `synap-node` 的 `synap-http`（默认 `http://127.0.0.1:8790`）：
  `GET /healthz, /version, /v1/status, /v1/rows, /v1/describe, /v1/catalog,
  /v1/schemas?id=, /v1/traits?id=, /v1/projections?id=, /v1/entities/{id}`，
  `POST /v1/entities, /v1/entities/{id}/calls, /v1/plugins`。
- `watch` 的 WebSocket 还没进 `synap-http`（见 `crates/synap-http`），当前用轮询刷新代替；
  `RangeStore` 的预取/窗口逻辑按 007 在 Dart 侧拼，数据源就是下面的 `SynapBackend.rows`。
- 构建产物是纯静态文件（`flutter build web --release` → `build/web`），由节点直接托管；
  节点侧的静态托管还没接，先用任意静态服务器或 `flutter run -d chrome` 直连节点验证。

跑：

```bash
cd web && flutter pub get && flutter run -d chrome --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790
```
