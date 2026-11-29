# synap-tools

节点与 agent 共用的工具契约。一个固定的小目录：`status`、`describe`、`query`、
`get`、`construct`、`call`、`plugin`。能力靠 `describe` 自省，不靠加工具。

节点 MCP 端点还没接过来（它仍定义自己的一份参数结构），等分支变基到带
`/v1/describe`、`/v1/entities/{id}`、`rows --key` 的节点改动后统一。这里的 DTO 与
JSON Schema 目标上是**单一来源**：`synap-agent`（以及将来的 FFI 面板）
拿它生成给模型的工具表；节点的 MCP 端点应逐步改为从同一份目录生成，避免两份
schema 漂移。

依赖只有 `serde` / `schemars` / `async-trait`，不依赖运行时、存储或任何传输。
