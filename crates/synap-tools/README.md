# synap-tools

节点与 agent 共用的工具契约。一个固定的小目录，八个工具：`status`、`describe`、`query`、
`get`、`construct`、`call`、`plugin`、`draft`。读写工具都有可选的 `draft`。先 `draft` action `open`，在草稿里改，看 `changeset`，再 `apply`。能力靠 `describe` 自省，不靠加工具。

节点 MCP 端点直接引用这里的参数结构与 `descriptions`，所以外部 agent 和
`synap-eval` 的 agent 会话看到的是同一套名字、说明和 schema。这里的 DTO 与 JSON Schema 是
**单一来源**：`synap-eval`（以及将来的 FFI 面板）和节点的 MCP 端点都从同一份
目录生成工具表，避免两份 schema 漂移。

依赖只有 `serde` / `schemars` / `async-trait`，不依赖运行时、存储或任何传输。
