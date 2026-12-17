# synap-tools

节点与 agent 共用的工具契约。一个固定的小目录，十个工具：`status`、`describe`、`search`、
`query`、`get`、`construct`、`attach`、`call`、`plugin`、`draft`。`construct` 用于独立实体（例如带标题、可选来源的 `synap.workspace/todo@1`）；`attach` 基于已有来源 A 创建声明了 `construct.entry.provides` 的独立能力实体 B（如最小勾选载体 `std/check@1` 面向 `std/Checkable@1`），由宿主绑定 `entry.subject` 指向 A，返回 B 的 id 而不改 A。`schema` 在多个 provider 间消歧，策略受限时须显式给出；向 `std/Context@1` 添加成员应调用其 `add_member`，不要用 `attach`。新插件作者组合 `std/Attachment@1` 与自有组件即可获得可改挂、可解除的 `std/AttachedTo@1`。数据调用用可选的 `draft` 选择读写目标，不设置会话级当前草稿；`draft` 工具用 `action` 和（需要时的）`id` 管理生命周期。见 [006 §13.4](../../docs/006-synap-runtime.md#134-怎么用)。

节点 MCP 端点直接引用这里的参数结构与 `descriptions`，所以外部 agent 和
`synap-eval` 的 agent 会话看到的是同一套名字、说明和 schema。这里的 DTO 与 JSON Schema 是
**单一来源**：`synap-eval`（以及将来的 FFI 面板）和节点的 MCP 端点都从同一份
目录生成工具表，避免两份 schema 漂移。

工具契约不依赖运行时、存储或具体传输。`describe` 汇总 [App 的元数据目录与详情](../../docs/007-synap-app.md)，不维护另一份 Schema/Trait 词典。
