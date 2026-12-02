# synap_web

Synap 的 Web 薄客户端，与 `app/`（Flutter 原生：桌面与手机，经 FFI 嵌本地内核）分离。
同时是 API 实验床：读取窗口、一次性查询、订阅推送、写入与元数据目录都在这里先跑通。

- 浏览器里**不运行内核**，不编译 wasm 后端，无 `flutter_rust_bridge` 依赖。
- 唯一后端是 `synap-node` 的 `synap-http`（默认 `http://127.0.0.1:8790`）：
  `GET /healthz, /version, /v1/status, /v1/rows, /v1/describe, /v1/catalog,
  /v1/schemas?id=, /v1/traits?id=, /v1/projections?id=, /v1/entities/{id}`，
  `POST /v1/entities, /v1/entities/{id}/calls, /v1/read, /v1/plugins`，
  `WS /v1/watch`。
- 构建产物是纯静态文件（`flutter build web --release` → `build/web`），由节点直接托管；
  节点侧的静态托管还没接，先用任意静态服务器或 `flutter run -d web-server` 直连节点验证。

## 四个页签

| 页签 | 接口 | 用途 |
| --- | --- | --- |
| 浏览 | `WS /v1/watch` + `POST /v1/read` + `GET /v1/entities/{id}` | 投影窗口（分页/续扫/固定 span，见下）；行只展示覆盖值，有类型化 `id` 才进详情；详情按实体实际返回的 Trait 值组织（标题/正文/状态/关系），不猜字段名；「新建」按所选 Schema 的 `construct.args` 生成表单，无签名时明确提示不可建；编辑只走宿主认识的标准动作（完成/标题/正文/标签） |
| 查询 | `POST /v1/read` | 裸 JSON 查询组，看 `snapshot`/`definition`/`next`、耗时与错误码 |
| 订阅 | `WS /v1/watch` | 手工订阅，按到达顺序记录首帧与后续帧的完整 JSON |
| 目录 | `GET /v1/catalog` 与按需详情 | 投影 / Schema / Trait / 插件一览，点开看完整定义 |

浏览页的窗口逻辑在 `lib/window_controller.dart`（task1 §4）：先订 40 条 `page`，
距尾部一屏时 HTTP 预读定新末端，再订阅覆盖已加载范围的 `span`；旧画面留到新订阅
首帧成功才整体替换；`stale_cursor` 从新首屏重来，`query_too_large` 缩小窗口重订阅。

## 实验床：独立测试库

不要拿记忆库（`~/.local/share/synap/memory`，8790/8791）当写实验的目标。
仓库里的 `lab/lab.lua` 是一个最小数据插件（`lab/task@1` + `lab/recent` / `lab/open`），
配一个独立 vault 与独立端口：

```bash
# 1. 建库并把插件放进收件箱（开库时装载）
synap-node init --data-dir ~/.local/share/synap/lab --server-name lab
mkdir -p ~/.local/share/synap/lab/plugins
cp web/lab/lab.lua ~/.local/share/synap/lab/plugins/

# 2. 起节点（App 8795，MCP 8796）
synap-node serve --data-dir ~/.local/share/synap/lab --server-name lab \
  --listen 127.0.0.1:8795 --mcp-listen 127.0.0.1:8796

# 3. 起 web，默认连测试节点
cd web && flutter pub get && flutter run -d web-server --web-port 8082 \
  --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8795
```

页面顶部的节点 URL 也可以随时改成 8790 去看记忆库（只读浏览同样可用）。

灌 60 条测试数据（分页与订阅都能跑到）：

```bash
for i in $(seq -w 1 60); do
  curl -s -X POST http://127.0.0.1:8795/v1/entities \
    -H 'content-type: application/json' \
    -d "{\"schema\":\"lab/task@1\",\"args\":{\"title\":\"lab task $i\",\"text\":\"实验数据 $i\"}}"
done
```

`WS /v1/watch` 的浏览器连接按 `Origin` 检查：回环开发源（`localhost` / `127.0.0.1` / `[::1]`）
放行，其它跨站来源拒绝；CORS 的 permissive 不作为授权。
