# synap-tools

节点与 agent 共用的工具契约。一个固定的小目录，八个工具：`status`、`describe`、`query`、
`get`、`construct`、`call`、`plugin`、`draft`。数据调用用可选的 `draft` 选择读写目标，不设置会话级当前草稿；`draft` 工具用 `action` 和（需要时的）`id` 管理生命周期。见 [006 §13.4](../../docs/006-synap-runtime.md#134-怎么用)。

节点 MCP 端点直接引用这里的参数结构与 `descriptions`，所以外部 agent 和
`synap-eval` 的 agent 会话看到的是同一套名字、说明和 schema。这里的 DTO 与 JSON Schema 是
**单一来源**：`synap-eval`（以及将来的 FFI 面板）和节点的 MCP 端点都从同一份
目录生成工具表，避免两份 schema 漂移。

工具契约不依赖运行时、存储或具体传输。`describe` 汇总 [App 的元数据目录与详情](../../docs/007-synap-app.md)，不维护另一份 Schema/Trait 词典。
