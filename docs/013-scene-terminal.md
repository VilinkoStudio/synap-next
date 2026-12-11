# 013 场景终端与异步 AI 输入队列

> 状态：产品设计与分期目标。本地原生客户端已接入持久输入队列、后台意图判断、场景问答与草稿试用。远端节点消费和跨设备接力属后续阶段。内置 AI 的总体定位见 [003 §八](003-product-shape.md#八ai-的位置)，草稿机制见 [006 §13](006-synap-runtime.md#13-草稿先做看过再应用)，UI 组合与声明式视图见 [012](012-ui-composition.md)。

本文定义 Synap 中内置 AI Agent 与用户的日常交互主面：**每个场景内置一个常驻终端（Scene Terminal），以异步持久化队列承接所有自由输入，后台由场景特化的 AI Harness 慢慢消化并经草稿沉淀为结构化实体。**

---

## 一、核心定位：场景的终端，而不是聊天主页

[003](003-product-shape.md) 确立了“不把大模型对话框做成主页”的原则。原因很简单：在 Synap 里，用户打开一个场景（一次旅行、一个项目、一个读书架、一张默认视图），目的不是为了攒聊天记录，而是为了让想法、记录和结构调整沉淀成库里的实体。

因此，AI 的主入口不是角落里的独立聊天窗，而是**挂在每个场景上的常驻终端输入框**：

* **任何场景都有这个终端：** 不管当前场景是 `std/context` 情景页、某个专门工具页、视图实例，还是卸掉所有 UI 插件后的默认视图（[011](011-default-view.md)），宿主都在底部（或固定快捷槽位）保留同一副终端输入框。它隐式绑定当前所在场景作为上下文与归属目标。
* **确定性与 AI 共用同一入口：**
  * **直达构造（确定性，0ms）：** 用户随时可以在终端里显式调出构造函数（如 `/` 命令、类型选择或 `std/Capturable` 确定性快筛），直接填表或落库，完全不经过队列与模型。
  * **自由输入（异步入队，0ms 阻塞）：** 直接敲一段话、连发几条想法、贴一段报表/对话，或者提一句“以后我要记录卧推组数”“把旧评分从 10 分制迁成 5 星”，按下回车立刻入队，终端瞬间清空准备接下一条。
* **输入绝不阻塞：** AI 离线、断网、模型限流、额度耗尽、正在跑长任务，或者压根还没配模型，都不会卡住输入框。用户的每一句话先变成库里一条确定的待处理记录，等 AI 恢复在线后再慢慢消化。
* **新建即留在当前场景（不扩充底层 Entity）：** 无论是 `/` 确定性构造还是后台 AI 消化，若当前场景是**投影视图**（如待办、某标签页），默认预填满足该投影的 Trait/筛选条件；若当前场景是**情景实体**（`std/context`），则自动追加一笔 `std/Context@1 / add_member(new_id)` 把新实体挂入情景成员侧，任何插件 Schema 均无需增加额外分类字段。

---

### 本地客户端的输入与回看

桌面终端用 Enter 发送，用 Shift+Enter 插入换行。中文输入法组词时，回车交给输入法确认候选词。输入 `/` 打开命令菜单，用方向键选择、回车确认。Esc 依次关闭命令菜单、取消追问、收起记录面板。

| 命令 | 动作 |
| --- | --- |
| `/new 买咖啡` | 打开按类型新建表单，关键词可预填文本参数，确认后直接创建 |
| `/ask 这周花了多少？` | 使用只读问答模式 |
| `/ingest 午饭 35 元` | 用已有类型记入 |
| `/create 做一个咖啡记录工具` | 在草稿里创建工具或视图 |
| `/migrate 整理旧评分` | 在草稿里批量整理或迁移 |

自由输入由当前场景的 Worker 根据场景、近期输入和可用 Schema 分类。显式命令与追问直接进入选定模式。分类超时、请求失败或返回未知类别时，条目退避后重新分类，超过上限进入失败状态。「重新整理」会重置重试次数。

底部状态胶囊显示输入摘要和最新步骤，点开可看工具结果及相对耗时。「后台任务」汇集同一库中各场景运行中、失败和待审阅的输入。完成提示保留三秒，最新回答可收起或关闭，之后可以从「输入记录」打开原回答、引用或继续追问。主时间线收录工作区笔记和用户实体，终端队列、客户端设置及页面登记通过各自的投影读取。

草稿审阅使用草稿自己的目录和投影。可以切换列表与卡片查看声明式视图，点进样本后用「返回草稿列表」回到原页面与密度。继续修正沿用同一草稿，并实时显示执行步骤。应用产生输出或定义变化时，客户端刷新当前库的目录。

## 二、数据结构：每个场景的异步输入队列（不新增内核原语）

队列不藏在客户端内存或宿主私有表里，而是**直接用 Synap 现有的 Entity + Trait + Projection 原语表达**，内核零新增概念。

### 1. 队列项实体与状态机

每个场景都有属于自己的未处理输入队列，逻辑上由指向该场景的队列项实体组成（例如第一方标准插件提供的 `std/terminal_entry@1`）：

| 字段 / 组件 | 类型 | 语义 |
| --- | --- | --- |
| `scene` | `ref` | 归属的目标场景实体（情景、视图实例或当前焦点实体）；队列按此分场景 |
| `body`（`std/Text@1`） | `text` | 用户输入的原始文本（可保留多行） |
| `attachments`（可选） | `[blob]` / `[ref]` | 粘贴或附带的截图、文档与引用 |
| `created_at`（`std/Time@1`） | `hlc` | 入队时间，用于按场景 FIFO 排序与短窗口上下文聚合 |
| `status` | `text` | 队列状态，见下表 |
| `intent_hint` | `text?` | 可选的显式提示（如用户主动点的“记入 / 造工具 / 迁移”），默认空由 AI 判断 |
| `worker` | `text?` | 正在处理或生成草稿的设备/节点标识 |
| `draft_id` | `text?` | 关联的本机草稿 ID（见 §二.3 跨设备边界） |
| `outputs` | `[ref]` | 消化完成后产出或修改的目标实体引用，供溯源与回看 |
| `summary` / `error` | `text?` | 给人的简短处理摘要（如“已记入记账 ¥35”）或失败原因 |
| `attempts` | `u16` | 自动重试次数 |

单条队列项按下图流转：

```mermaid
stateDiagram-v2
  [*] --> pending: 用户回车入队（0ms 落盘）
  pending --> processing: AI Worker 认领
  processing --> answered: 只读回答，附摘要与来源
  processing --> applied: 低风险直通，已应用到 main
  processing --> awaiting_review: 产出草稿，等待人审阅
  processing --> pending: 临时故障（断网/限流），退避重试
  processing --> failed: 超过重试上限或无法解析
  awaiting_review --> applied: 用户在草稿审阅中点应用
  awaiting_review --> pending: 用户追加修正意见，重新进入处理
  awaiting_review --> dismissed: 用户丢弃草稿或手动接管
  failed --> pending: 用户点重试或 AI 恢复后手动重跑
  pending --> dismissed: 用户手动删除或自行转构造
```

### 2. 按场景分区的投影与零开销订阅

通过一条标准投影将所有未完成队列项按场景排好序（示意）：

```lua
projection "std/scene_queue" {
  from   = "std/TerminalEntry@1",
  filter = function(t)
    local s = t.TerminalEntry.status
    return s == "pending" or s == "processing" or s == "awaiting_review" or s == "failed"
  end,
  map    = function(t)
    return { t.TerminalEntry.scene, t.Temporal.at }, {
      id       = t.id,
      status   = t.TerminalEntry.status,
      excerpt  = t.HasText.body:sub(1, 120),
      worker   = t.TerminalEntry.worker,
      draft_id = t.TerminalEntry.draft_id,
      summary  = t.TerminalEntry.summary,
      error    = t.TerminalEntry.error,
    }
  end,
  index  = true,
}
```

这套建模直接复用底座已有的全部能力：

* **前端零特殊协议：** 场景页底部终端只需用 `RangeStore` 对 `std/scene_queue` 的前缀 `{ current_scene_id }` 做 `range + watch`，即可实时看到本场景有多少条在排队、哪条正在处理、哪条出了草稿待审阅。
* **自然接入“待处理”接缝：** `std/terminal_entry@1` 动态实现 `std/Attention@1`——仅当 `status == "awaiting_review"` 或 `"failed"` 时 `extract` 返回非空，其余状态返回 `nil`。用户切走去干别的事，后台 AI 慢慢跑完出草稿后，审阅提醒会自动浮现在宿主的「待处理」入口里。
* **无 AI 也能用、离线不丢：** 队列项本身是合法的 `HasText + Temporal` 实体，走标准 CoW 块落盘与多端同步。关掉 AI 或长期离线时，它就是留在场景里的一条可读备忘；用户随时可以自己读、搜索或手动点击“基于此新建”转成目标实体。

### 3. 跨端接力与草稿本地性边界

按 [005 §3](005-synap-store.md#3-sans-io-同步引擎) 与 [006 §13.4](006-synap-runtime.md#134-怎么用)，**实体块跨端同步，草稿只在本机不跨端同步**。队列建模必须严格尊重这一边界：

1. **离线入队、在线端接力：** 手机离线在某场景里敲了 5 条 `pending` 队列项；恢复联网同步给家里常驻的 `synap-node`（或桌面端）后，在线且启用了 AI Worker 的那一端自动消费这 5 条。
2. **避免双端重复消费：** 同一库通常只指定一个主消费端（优先常驻可信节点，无节点时由当前激活的本机端消费）；认领时写入 `status = "processing", worker = <node_id>`，其他端看到已认领且未超时便不重复跑模型。
3. **草稿归属可见：** 当 `node-A` 生成了 `draft_id = "d7"` 并将队列项置为 `awaiting_review` 时，连到 `node-A` 的客户端（包括 Web 薄客户端）可直接用 `draft=d7` 预览变更集与新界面；在没有 `d7` 本机草稿的另一台设备上打开该条目时，宿主明确提示“草稿位于 `node-A`，需在对应端审阅或在本机重新生成”，不静默报错。

---

## 三、后台异步消费流水线

终端把用户输入写进队列就结束了；真正驱动 AI 的是后台的 **Queue Worker**，它持续订阅未处理队列，按以下规则慢慢消费：

```mermaid
flowchart LR
  IN["场景终端输入"] -->|"0ms 落盘"| Q["std/scene_queue<br/>(按 scene 分桶)"]
  Q -->|"同场景串行 / 跨场景并发"| W["Queue Worker<br/>(离线暂停 · 恢复续跑)"]
  W -->|"装配场景上下文与 Profile"| AG["synap-ai 循环<br/>(固定 8 工具 + ToolHost 护栏)"]
  AG -->|"写进本机 draft"| D["Draft 变更集"]
  D -->|"低风险纯新增"| APP["自动 apply<br/>条目 → applied + 关联 outputs"]
  D -->|"新 Schema / 迁移 / 批量 / 删除 / 低置信"| REV["停在 awaiting_review<br/>原位浮出草稿预览卡 + 进 Attention"]
  REV -->|"人点应用"| APP
  REV -->|"人追加修正"| AG
```

面向用户的新工具在同一草稿里登记 `synap.workspace/page@1`。创造模式先查 `synap.workspace/pages` 复用已有入口，交付前同时查询页面目录和目标投影。预览使用草稿下的行和视图定义，应用后工作区订阅收到页面。只新增中间投影或调整已有记录卡片时可以仅提交定义。

### 1. 同场景串行、跨场景并发与短窗口合并

* **同场景串行：** 同一个场景下的 `pending` 队列项按 `created_at` 顺序逐条（或合批）处理，避免两条相互关联的输入并发开出两份互相打架的草稿。不同场景的队列彼此独立，可以并发消化。
* **碎片上下文自然衔接：** 人在场景里常会连发多条补充（例如第 1 条“午饭 35”，几秒后第 2 条“对了是和小王一起，算日本旅行”）。异步队列允许 Worker 做极短的静默聚合窗口（如 1～3 秒内仍在继续输入时略等），或在处理第 2 条时把前一条刚落盘的 `outputs` 摘要带进上下文，天然比同步一问一答更贴近真实记录习惯。
* **优雅退避与恢复：** 模型 API 超时、429 限流或网络中断时，Worker 保留条目为 `pending` 并指数退避，绝不丢弃用户输入；AI 恢复可用后自动从断点接着消化。

### 2. 场景特化 Harness：同一副循环，三种装配

内核保持无头、工具面保持 [`synap-tools`](file:///data/projects/synap-next/crates/synap-tools/README.md) 固定的 8 个通用工具；[`synap-ai`](file:///data/projects/synap-next/crates/synap-ai/src/agent.rs) 的极简 `Turn → Model → ToolCall → ToolResult` 循环也不必换成复杂的多 Agent 框架。场景差异全部通过 **Harness Profile（预注入上下文 + 工具子集 + `ToolHost` 提交门禁）** 收敛成三种模式：

| 模式 | 触发条件 | 预注入上下文 | 工具与 `apply` 策略 | 交付物 |
| --- | --- | --- | --- | --- |
| **1. 归类沉淀（Ingest / Update）** | 默认路径：自由记录、杂乱文本、粘贴资料、修改已有实体 | 当前场景标题与最近成员摘要 + 轻量 `catalog`（已有 Schema 与 `construct.args` 签名），争取 **1 轮调用**直出 `draft.batch` | **默认收窄掉 `plugin` 工具**（防随口一句话乱造 Schema）；`ToolHost` 自动保证新实体挂入当前 `scene`；仅对低风险纯新增放行自动 `apply`，涉及修改/删除/大批量一律拦截 `apply` 转 `awaiting_review` | 沉淀进场景的实体（或待审阅变更集） |
| **2. 创造模式（Create）** | 摄入模式判定现有 Schema（含可选组件）装不下且具备持续追踪价值，或用户明确要求建工具/改视图 | 完整 `describe` + 插件语法规范（[010](010-plugin-quickstart.md)）+ 声明式 `view` 词表（[012 §六](012-ui-composition.md#六声明式-view-语法与安装期校验)） | 开放 `plugin` 工具，但 **`ToolHost` 强制禁用 `draft.apply`**；要求在同一份 `draft` 中完成「装定义 → 构造当前输入作为样本实体 → `query` 验算投影」后交回草稿 | 含新 `schema / projection / view` 与首批样本数据的草稿预览卡（用户点开直接看新渲染效果） |
| **3. 迁移与整理（Migrate / Curate）** | 用户发出结构调整、字段迁移、批量清洗或归并指令 | 相关 Schema 当前定义 + 真实实体样本 | 开放 `plugin` 与 `draft.batch`（未来接入 `pipeline + ask`，见 [006 §10.7](006-synap-runtime.md#107-换一个出口写回去的管线)）；**强制禁用自动 `apply`**；变更集显式暴露迁移数量、失败项与原始记录 | 待审阅迁移草稿；应用期间若 `main` 移动则按 [006 §13.3](006-synap-runtime.md#133-应用只做快进) 重放并停下提醒 |

**从摄入到创造的升级门槛（防 Schema 膨胀）：**
当摄入模式遇到现有 Schema 表达不了的输入时，不直接私自新建 Schema，而是按两条规则处理：
* 一次性零散内容 → 退回当前场景通用的笔记/随手记实体（可附带标签），不制造垃圾 Schema；
* 带有明确结构化追踪意图（如“以后我要记卧推重量和组数”）→ 自动切入创造模式生成一份 `awaiting_review` 草稿，或给出极简二选一（“按普通笔记记下 / 预览新建『训练记录』小工具”），最终安装权始终在人手里。

### 3. 粘性草稿上的多轮修正

当队列项停在 `awaiting_review` 时，用户不需要丢掉重来：
* 用户点开草稿预览卡（直接渲染 `draft=<id>` 下的实体与声明式 `view`），可以直接点**应用**、**丢弃**，或就地追加一句修正（如“再加一个组间休息秒数，把评分放右上角”）；
* 追加的修正直接绑定同一份 `draft_id`，把队列项重新推回 `pending`；Worker 接着在这份**粘性草稿**上继续改插件与数据（必要时用 `draft undo` 回退），直到用户满意点应用。

---

## 四、对现有 `synap-ai` 的最小增量

目前 [`crates/synap-ai`](file:///data/projects/synap-next/crates/synap-ai/README.md) 已经验证了评测场景的单次任务循环。为了承接上述异步场景终端，**内核（`synap-core / store / runtime`）不需要新增原语**，只需在 `synap-ai` 与宿主侧补四块薄能力：

1. **进程内 `ToolHost` 与策略装饰器：** 原生端与节点内直接调 `synap-surface`（无需走 HTTP 回环），并在 `ToolHost` 包装层统一执行权限收窄（例如按 Profile 禁用 `plugin` 或拦截 `draft.apply`、限制读取范围为指定场景、自动记录工具调用轨迹）。
2. **粘性草稿会话（Sticky Draft Session）：** 在单次 `Agent::run_with_events` 之外，支持按 `draft_id` 续接消息历史与草稿上下文，以便用户在 `awaiting_review` 上多轮迭代。
3. **轻量上下文预热器：** 读当前场景摘要 + `GET /v1/catalog`（及关键 Schema 的 `construct.args`）拼入摄入 Profile 的首轮提示，把日常归类从 3～5 轮压缩到 1 轮，同时保留创造/迁移模式按需调完整 `describe` 的自省路径。
4. **Queue Worker 调度器：** 监听 `std/scene_queue` 投影变化，负责按场景串行认领、断网退避与恢复重跑、以及向宿主推送流式进度事件。在有常驻 `synap-node` 时可运行在节点侧，让 Web 薄客户端与多端手机共享同一条异步消化管道；无节点时运行在原生客户端本地。

---

## 五、与长期演化（RSI）的衔接

这套“场景终端 + 异步队列 + 草稿沉淀”一旦投入真实日常使用，天然兼作 Synap 的真实场景演化回路（延续 [009 评测](009-evaluation.md)“看真实行为，不靠空想”的思路）：

1. **向上沉淀标准库（`std/*`）：** 允许创造模式在真实使用中先于个人命名空间（如 `me.*`）自由长出野生定义。积累一段时间后，定期运行离线蒸馏任务，直接统计库内 `sys/definition` 的结构重复度——被多个场景反复造轮子的字段+合并组合、因命名割裂而无法进入同一公共投影的能力、高频复写的声明式 `view` 片段——产出一份结构化的标准库晋升提案，由人决定哪些进入小而稳的 `std/` 词汇表（[006 §2](006-synap-runtime.md#2-trait能力契约)）。
2. **向下暴露数据库真实摩擦：** 真实连续长跑（跨天累积、数据上千、反复改 Schema 迁移）中，Worker 在工具失败、重试超限或绕路过多时，同步按既有协议落一条 `mem/note (kind="friction")`（含原始报错、轨迹与代价）。这些真实摩擦与离线评测结果汇入同一套聚类流程：**AI 提供现象、重复模式与提案，人守住原语克制并决定改动什么**。

---

## 六、分期落地建议

1. **队列插件与终端骨架（零内核改动）：** 先写出第一方 `terminal` 插件（`std/terminal_entry@1` + `std/scene_queue` 投影），在当前 [`client/`](file:///data/projects/synap-next/client/README.md) 场景页底部挂上零阻塞输入框与队列状态条，验证“离线/无 AI 时照常输入、查看与手动转构造”。
2. **单场景异步消费闭环（摄入模式）：** 补齐 `Queue Worker` + 摄入 Profile + `ToolHost` 的 `apply` 门禁，跑通「敲一句话立刻入队 → 后台 1 轮归类进草稿 → 低风险自动落盘 / 高风险原位审阅」。
3. **创造与迁移模式接通草稿预览：** 配合 [012](012-ui-composition.md) 的声明式 `view` 落地，跑通「输入库里没有的新需求 → 后台在草稿里造出 `schema + view` + 样本实体 → 原位渲染预览 → 追加一句修改 → 点应用生效」。
4. **真实场景长跑与 RSI 蒸馏：** 投入日常使用，沉淀 `me.*` 野生定义与真实 `friction`，定期回馈 `std/` 标准库与引擎小设计迭代。
