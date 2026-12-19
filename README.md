<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="design/output/synap-lockup-horizontal-dark.svg">
  <img src="design/output/synap-lockup-horizontal.svg" alt="Synap" width="400">
</picture>

**本地优先的个人资料库**

把散落的文字、对话和日常记录保存在自己手里。可以用不同的小工具接着使用这些资料，也可以让 AI 先在草稿里整理，自己看过再应用。

[![status](https://img.shields.io/badge/status-prototype-d97706?style=flat-square)](#当前状态)
[![license](https://img.shields.io/github/license/VilinkoStudio/synap-next?style=flat-square&color=2563eb)](LICENSE)
[![last commit](https://img.shields.io/github/last-commit/VilinkoStudio/synap-next?style=flat-square&color=475569)](https://github.com/VilinkoStudio/synap-next/commits)
![stack](https://img.shields.io/badge/stack-Rust%20%2B%20Flutter%20%2B%20WinUI%203-0b1626?style=flat-square)

[为什么做 Synap](#为什么做-synap) · [数据与响应式底座](#抛开表和-sql按对象组织数据) · [草稿与 AI](#先在草稿里做看过再应用) · [日常形态](#日常用起来是什么样子) · [架构](#整体架构) · [先跑起来](#先跑起来) · [设计文档](#设计文档)

</div>

---

> [!NOTE]
> Synap 目前处于原型阶段，接口与库格式尚未定型（`format = 0`，暂无向下兼容承诺）。下文的“已可用”对应当前开发线的真实能力，标为“在建 / 设计稿”的部分还在陆续合入。

## 为什么做 Synap

一个人的日常记录往往分散在好几个软件里：待办、记账、日记、读书笔记各用一个。每个软件单看都顺手，但数据彼此隔开。想回顾一次旅行或一个项目，只能在几个软件之间来回翻找。

还有一些东西，保存时根本不知道将来会拿来做什么。比如一段值得留下的 AI 对话，当时只想记住一句话。几个月后重读，才想把其中一个点子列为待办，或者拿它和后来做的实验比较。

Synap 的设计目标是让两种记录方式都顺手。知道要记一笔账，就直接记账。只想留下一段话，也能先保留原文和已有的字段，等有了新用途再接上工具。具体设计见 [015 开放记录、独立挂载与关系投影](docs/015-records-and-attachments.md)。

但要同时满足“随时长出各种小工具、不同记录自动聚进情景、多设备离线同步、还敢让 AI 动库里的数据”，传统按表存数据、靠 SQL 拼接查询的做法会处处受阻。所以 Synap 从底层重新设计了一套面向个人应用的数据底座。

---

## 抛开表和 SQL，按对象组织数据

Synap 没有传统意义上的数据表，也没有 SQL。底层的做法可以拆成两件事。

### 1. 用组合拼出对象，十几行定义就是一个工具

在 Synap 里，每一条记录都是一个独立的**实体（Entity）**，自带完整的修改历史。定义一个新类型不需要建表，也不用写迁移脚本：直接把现成的标准组件（标题、正文、勾选、时间、标签等）拼在一起，它就自动获得了对应的通用能力（Trait）。

下面是一个完整、可以直接装进库里运行的最小插件（一个 `.lua` 文件）：

```lua
plugin "demo" { api = 1 }

-- 用标准组件拼出一个待办对象：自动具备“有标题”和“可勾选”两种能力
schema "demo/task" {
  compose = { title = "std/Title@1", check = "std/Check@1" },
  args = { title = "text" },
  construct = function(args)
    return { title = args.title, done = false }
  end,
}

-- 一条只认“可勾选”能力的有序索引：不管以后谁新增了带勾选的类型，都会自动进来
projection "demo/open" {
  from = "std/Checkable@1",
  filter = function(t) return t.Checkable ~= nil and not t.Checkable.done end,
  map = function(t)
    local title = t.Titled and t.Titled.title or ""
    return { title }, { id = t.id, title = title }
  end,
  index = true,
}
```

这种写法带来了几个直接的好处：

- **长尾小需求极易落地**：记吃药、记健身组数、记咖啡冲煮、整理收藏，不需要专门开发一个独立的 App。写完十几行定义，它就自动具备存储、加密、同步、历史版本与检索能力；AI 也能在几秒内帮你搭好这样一套数据结构。
- **公共清单按能力组织**：上面的投影接纳所有可勾选且未完成的事项。一个待办可以显示在多处，勾选时改的仍是同一个实体。它是否属于某个情景，由情景的成员关系决定。
- **插件源码随数据一起保存**：定义本身作为数据块存进库里并随多端同步。版本与迁移的规则及已知限制见 [006 §6](docs/006-synap-runtime.md)。

### 2. 查询、索引与实时刷新是同一件事

在传统应用里，存储、同步、缓存失效、界面状态刷新往往是四套互相牵扯的代码。Synap 把它们压成了同一条链路：

- **只追加、不覆盖的块存储**：每次修改都会追加一个新的不可变块（自动压缩与加密），产生一个新的库状态根，旧状态完整保留。多设备同步时，两端只需要比对缺少了哪些块并补齐，存储层不会出现写坏旧数据的冲突。
- **保留离线分叉**：两台设备改了同一条记录，可能产生多个 Head。合并策略留给同步专题，当前还不能依赖自动合并。
- **增量更新的响应式索引**：`projection` 把一条条记录组织成有序索引。一次查看和持续订阅读的是同一个具名投影的窗口。要换一种组织方式，在插件里声明新的投影。

---

## 先在草稿里做，看过再应用

正因为每次写入都不破坏旧状态，把整个库分出一份**草稿（Draft）**几乎没有额外成本——草稿本质上只是库里的另一个根，和主库共享所有未改动的数据。

任何批量操作、插件升级、明文导入或 AI 修改，都可以先落在草稿里：

```bash
# 1. 开一份草稿（后续读写都只作用于这份分身）
D=$(synap-node draft open | jq -r .id)

# 2. 在草稿里试装上面的插件、创建一条记录并查询索引
synap-node plugin --draft "$D" --install --file demo.lua
synap-node create --draft "$D" --schema demo/task@1 --args '{"title":"买咖啡"}'
synap-node rows   --draft "$D" --projection demo/open

# 3. 查看完整的变更清单：新建了什么、改了什么、有没有迁移失败
synap-node draft changeset --id "$D"

# 4. 满意就应用到主库；不要就丢弃，主库什么都没发生过
synap-node draft apply --id "$D"
# synap-node draft discard --id "$D"
```

如果草稿打开期间主库又有了新改动，应用时会自动在最新状态上重放草稿里的操作；一旦碰到人刚刚改过的记录，就停下来交给用户确认。

### AI 在 Synap 里的位置

有了带结构的对象模型和草稿机制，AI 不必被做成占据整个屏幕的聊天主页：

- **场景底部的常驻终端**：确定性的输入（命令、填表）立刻落库；自由的一句话、随手贴进来的资料直接入队保存，不等待网络，离线也不会丢失。AI 在后台按场景慢慢消化，整理结果先进草稿，确认后再进入主库。
- **内置与外接走同一套工具**：客户端带一个可以关闭的 AI 面板，模型和密钥由用户自己选；如果你已经有顺手的 Agent，也可以通过 MCP 直接连上无头节点。两者共用读写工具和草稿契约。节点 MCP 还可用 `recall` 从关联记录中寻找原文，默认不调用模型。模型调用不进内核。
- **按情景划清范围**：一个情景本身就是一份现成的上下文，不必每次手动复制粘贴材料；也可以只授权 AI 读取某一个情景，而不开放整个库。

---

## 日常用起来是什么样子

底座把存储、同步、索引和草稿消化掉之后，上层的产品形态保持得比较克制，由三部分组成：

### 专注的小工具，加上共用的入口

待办、记账、日记各自是完整、专注的工具，有自己的页面和交互，不会为了“打通”而把无关内容塞进同一张列表。所有工具只共用几样最常跨领域用到的入口：

- **一个输入框**：输入“午饭 35，和小王”，可以直接保存原话，也可以接受记账工具的建议，创建一笔支出。
- **三个默认页面**：「最近」按最后修改时间列出记录；「今日」只看本地今天新建或改过的记录；「待办」汇总各工具里还没勾完的事项。页面都能移动、隐藏和恢复。「待处理」汇总待核实、待复习等提醒，默认隐藏。
- **统一的搜索、反向链接与历史**：按插件公开的语料搜索，查看谁引用了一条记录，追溯它的修改历史。

### 情景：一份活的文档，而不是看板

一次旅行、一个项目、一门课，天然包含多种类型的记录。点「新建情景」，它就和「最近」「今日」「待办」排在一起。在情景页上记一条，记录会自动加入这个情景。移出导航不会删掉情景或成员。普通笔记也能固定为页面，不必先建情景。

```mermaid
flowchart LR
  T["待办<br/>订酒店 · 办签证"] --> C
  L["记账<br/>机票 · 餐饮 · 交通"] --> C
  D["日记<br/>每天的见闻"] --> C
  N["笔记<br/>行程攻略"] --> C
  C(("情景<br/>日本旅行"))
  C --> P1["按时间排开的经过"]
  C --> P2["各工具给出的实时摘要<br/>总花费 · 未完成事项"]
  C --> P3["你自己写的回顾"]
```

情景页不是堆满数字的仪表盘，而是一份可以顺着读下来的文档：按真实时间顺序排开的经过，加上嵌在文中的工具摘要，以及你自己写的复盘。做过的情景可以直接拿来当下一次的起点，比如“像上次旅行那样准备”。

### 不写界面也能立刻用起来

新定义的数据类型——包括 AI 刚按你的描述生成的小工具——不需要先写一套前端页面才能使用。宿主提供了一套统一的默认卡片与标准列表，能根据内容自动渲染，并按显示位置自适应为内联标签、紧凑列表行、卡片或整页详情。等真的需要更顺手的专属排版时，再按需补充视图定义；日后停用或卸载任何视图插件，数据都毫发无损，自动退回默认界面。

---

## 整体架构

整体采用**上下宽、中间窄**的结构：底层纯 Rust 无头内核负责所有重工程，中间收束为极窄的读写契约，上层四个接入面语义完全一致。

```text
┌─ 桌面 / 手机 ────┐  ┌─ 浏览器 ─────────┐  ┌─ AI Agent ───────┐  ┌─ 命令行 / 脚本 ──┐
│ Flutter 原生     │  │ Flutter Web      │  │ MCP 检索与读写     │  │ CLI · 导入导出   │
│ 本地嵌入 (FFI)   │  │ HTTP / WebSocket │  │ 自省发现能力     │  │ 明文 Markdown    │
└─────────┬────────┘  └─────────┬────────┘  └─────────┬────────┘  └─────────┬────────┘
          └─────────────────────┴──────────┬──────────┴─────────────────────┘
                                           ▼
           ┌─ 统一窄接口 (synap-surface) ─────────────────────────────────┐
           │ 读：有序索引（查询 / 范围翻页 / 实时订阅）                   │
           │ 写：构造对象 / 调用能力方法 · 改库默认先进草稿               │
           └───────────────────────────────┬──────────────────────────────┘
                                           ▼
┌─ Rust 无头内核（不含界面代码，不含具体业务） ──────────────────────────────────────┐
│ synap-runtime · engine   对象类型系统 / LuaJIT 沙箱 / 增量投影 / 草稿              │
│ synap-store   · sync     不可变加密块 / redb / 状态树 / 无冲突同步与中继           │
│ synap-core               底层原语、编解码、时钟、变更增量与冲突定义                │
└────────────────────────────────────────────────────────────────────────────────────┘
```

- **数据归属与兜底**：本地数据默认静态加密；多端同步可以经由不持有密钥的**盲中继**完成（中继只保存密文并参与对账）；任何时候都能把整库导出为“一个文件一条记录”的明文 Markdown 目录，用别的编辑器改完后再导回，历史不会丢失。
- **自己先用起来**：这个仓库自身的跨会话开发记忆库，日常就常驻运行在 `synap-node` 上，经 MCP 供开发 Agent 读写（详见 [AGENTS.md](AGENTS.md)）。
- **用真实任务检验内核**：仓库内置了容器评测工具（[`evals/`](evals/)），批量让 AI 在隔离的临时库里写插件、迁移数据、查索引，通过真实的失败轨迹和报错统计来反推接口与报错文案的改进（见 [`docs/009`](docs/009-evaluation.md)）。

<details>
<summary><strong>补充说明：与 CouchDB 等前人方案的对照</strong></summary>

<br>

Synap 的底层模型并不是凭空发明的。回头看，CouchDB 在二十年前就走到了很近的方向（文档 + 随数据复制的 design document + 增量视图 + 多主复制），Convex、Cloudflare Durable Objects 也各自走通了其中一段。

两者主要的区别在于：

| 维度 | CouchDB | Synap |
| --- | --- | --- |
| 代码随数据同步 / 增量视图 | 成熟实现 | 沿用同一思路（插件源码即数据块，投影增量更新） |
| 界面实时订阅 | `_changes` 按文档过滤 | 监听有序索引的一段区间，只推送变化行 |
| 离线冲突处理 | 保留冲突修订交由应用处理 | 按组件逐字段合并，合并不了才精确到字段报告 |
| 跨工具互通 | 文档无 Schema，视图各自约定形状 | 通过显式声明的 Trait 契约跨插件协作（核心差异） |
| 加密与运行形态 | 服务端进程，加密通常在应用层处理 | 嵌入存储管道，既是可嵌入客户端的 Rust 库，也是单二进制无头节点 |

更详细的对照与取舍见 [`docs/001 哲学`](docs/001-philosophy.md#参照couchdb-与同路人)。

</details>

---

## 先跑起来

### 1. 无头节点（当前最稳的一条路）

需要 Rust 工具链与 C 编译器（LuaJIT 随源码编译）：

```bash
cargo install --locked --git https://github.com/VilinkoStudio/synap-next.git synap-node
synap-node init  --data-dir ./data
synap-node serve --data-dir ./data
```

启动后默认监听两个回环端口，共享同一个库：

- **App 接口（REST + WebSocket）**：`http://127.0.0.1:8790`
- **AI 接口（MCP）**：`http://127.0.0.1:8791/mcp`
- **Docker 运行**：`docker compose up --build`（数据落盘在 `./data`）。详情见 [`docs/008`](docs/008-synap-node.md)。

在仓库根目录也可以执行 `cargo install --locked --path crates/synap-node` 或 `just install-node`。

### 2. 接入你的 AI Agent（MCP）

任何支持 Streamable HTTP MCP 的客户端都可以直接连接 `http://127.0.0.1:8791/mcp`；只支持 stdio 的客户端可以用仓库里的 `synap-cli` 做转发。节点提供固定工具（`describe / search / recall / query / get / construct / attach / call / plugin / draft / status`），Agent 通过 `describe` 自省库里的全部类型、索引与插件语法，工具列表不会随着插件增多而膨胀。

### 3. 多端客户端（预览）

```bash
cd client
flutter run -d chrome --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790  # 浏览器薄客户端（纯 Dart）
flutter run -d linux                                                        # 桌面端（本地内核经 FFI）
```

- **浏览器端**是纯 Dart 薄客户端（不编译 Rust / Wasm），通过 HTTP / WebSocket 连接个人节点。
- **桌面与手机端**默认通过 FFI 在本地运行内核，也可在设置页切换到远端节点；目前本地内核读写、零插件默认渲染、实时节点工作台与进程内 AI 场景队列已接通。构建细节见 [`client/README.md`](client/README.md)。

---

### 4. Windows 原生客户端（独立预览）

[Synap Windows](client-windows/README.md) 使用 C#、.NET 10 和 WinUI 3，直接加载 Rust 内核。当前支持本地笔记、待办、搜索和列表视图。请使用独立的测试库，避免多个客户端同时打开同一个库。远程节点和同步尚未接入此客户端。

在 Windows x64 上按[开发说明](client-windows/README.md#开发)准备工具链，从仓库根执行 `dotnet run --project client-windows/Synap.Desktop`。现有 Flutter Windows 构建与 GitHub Release 产物保持不变。

## 当前状态

Synap 是[旧 Synap](https://github.com/VilinkoStudio/Synap) 之后的一次重新设计。旧版以碎片记录为核心，在扩展到待办、知识库等用途时遇到结构限制，因此从更底层重新开始。

- **已可用**（日常已在用真实记忆库）：加密不可变块存储、插件加载与严格类型校验、增量读投影、能力写方法、草稿完整生命周期（open / changeset / undo / apply / discard / batch）、[CLI / HTTP / MCP / FFI 的共享读写契约与接口差异](docs/008-synap-node.md#同一个库各入口能做什么)、明文 Markdown 导出与导入、盲中继同步、容器评测回路、客户端本地 FFI 与默认兜底渲染。
- **在建**：场景驱动的客户端壳与真实入库接线、场景终端与后台队列交互打磨、写回管线、预设包与情景推断。
- **试验中**：自研 Lua 声明式 UI 已有可运行原型，是否长期保留未定。默认显示和视图匹配的设计见 [012](docs/012-ui-composition.md)。
- **还没做**：认证与 HTTPS（HTTP 默认只听回环地址）、多用户、单节点多库、物理删除（当前删除为逻辑删除标记）、`format = 1` 兼容承诺。

- [x] 底层存储、类型系统与产品形态设计
- [x] 无头节点、命令行与 MCP 接口（已用于日常记忆）
- [x] 明文 Markdown 导出与导入
- [x] 草稿机制：写入先落草稿，看过变更集再应用
- [x] 个人节点与本地客户端同步（[配置盲中继](client/README.md#同步对端)）
- [ ] 网页版客户端（由个人节点托管）
- [ ] 桌面与手机客户端（本地内核已接通，场景壳与入库接线中）
- [ ] 首批内置工具：随手记、待办，以及记账或读书之一
- [x] 页面导航（最近 / 今日 / 待办）、情景创建与随手记
- [ ] 对话生成长尾小工具的完整端到端体验

---

## 仓库结构

| 路径 | 说明 |
| --- | --- |
| `crates/synap-core` | 块、ID、编解码、时钟、变更增量与冲突原语（零重依赖） |
| `crates/synap-store` | `redb` 落盘、压缩加密管道、内容寻址状态树、GC 与同步状态机 |
| `crates/synap-sync` · `synap-net` | 块集合对账与交换协议 · 节点与客户端共用的中继连接 |
| `crates/synap-runtime` | LuaJIT 沙箱、对象类型系统、增量投影、草稿与明文导入导出 |
| `crates/synap-engine` · `synap-surface` | 多接入面共享的库会话引擎与中立契约层 |
| `crates/synap-http` · `synap-mcp` · `synap-bridge` | 同一语义的三个接入面：App REST / AI MCP / Flutter FFI |
| `crates/synap-node` · `synap-relay` · `synap-cli` | 个人无头节点 · 盲中继 · MCP stdio 转发器 |
| `crates/synap-ai` · `synap-tools` · `evals/` | 场景 AI 循环、策略门禁与容器批量评测 |
| `client/` | Flutter 单包多端（Android / iOS / Linux / macOS / Windows / Web） |
| `client-windows/` | Windows 原生客户端预览（WinUI 3 / .NET 10） |
| `crates/synap-native` | Windows 客户端使用的进程内 Rust C ABI |
| `design/` | 品牌标识：`source/` 为参数化生成脚本，`output/` 为产物（CI 校验一致性） |
| `docs/` | 编号设计文档，按顺序阅读 |

---

## 设计文档

原型阶段以 [`docs/`](docs/) 为规格说明，按编号顺序阅读；标明“设计稿”的尚未成为默认行为。

| 文档 | 内容 |
| --- | --- |
| [000](docs/000-from-synap.md) | 与旧 Synap 的关系 |
| [001](docs/001-philosophy.md) | 设计理念、核心术语，以及与 CouchDB 等前人方案的对照 |
| [002](docs/002-architecture.md) | 整体架构与数据流 |
| [003](docs/003-product-shape.md) | 产品形态：工具、接缝、情景与 AI 的位置 |
| [004](docs/004-synap-core.md) – [007](docs/007-synap-app.md) | `core`、`store`、`runtime`、`app` 各模块规格 |
| [008](docs/008-synap-node.md) | 无头个人节点与盲中继 |
| [009](docs/009-evaluation.md) | 用容器评测回路迭代内核 |
| [010](docs/010-plugin-quickstart.md) | 插件语法快速入门 |
| [011](docs/011-default-view.md) | 没有定制 UI 时的默认视图规则 |
| [012](docs/012-ui-composition.md) | UI 组合与匹配、声明式视图原型 |
| [013](docs/013-scene-terminal.md) | 场景终端与异步 AI 输入队列（设计稿） |
| [014](docs/014-gc.md) | 回收：根的生命周期、空间诊断与离线压实 |
| [015](docs/015-records-and-attachments.md) | 开放记录、独立挂载与关系投影（设计决策与待选方案） |
| [016](docs/016-search-and-recall.md) | 搜索与回忆：语料契约、BM25、关系扩展与可选决策评分 |

---

## 品牌与参与

<table>
<tr>
<td width="110" align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="design/output/synap-icon-3d-dark.png">
  <img src="design/output/synap-icon-3d.png" alt="Synap Icon" width="84">
</picture>
</td>
<td>
<strong>品牌标识</strong>位于 <a href="design/output/"><code>design/output/</code></a>（浅色横标 <code>synap-lockup-horizontal.svg</code>，深色用 <code>-dark.svg</code>，3D 图标为 <code>synap-icon-3d.png</code>）。请勿直接手改产物，修改 <a href="design/source/synap_logo_2d.py"><code>design/source/synap_logo_2d.py</code></a> 后重新生成，CI 会自动校验一致性。
</td>
</tr>
</table>

现阶段最需要的是对设计的反馈：你会用它记什么、你想到的情景是什么、文档里哪里讲得不够清楚，都欢迎在 Issue 中直接讨论。

- `main` 是发布线，仅通过 PR 前进，每个 PR squash 为一条功能级提交；日常开发在 `dev/<名字>` 分支进行，完整约定见 [CONTRIBUTING.md](CONTRIBUTING.md)。
- 提交遵循 Conventional Commits，`scope` 从模块词表中选择（`core / store / runtime / sync / node / relay / http / bridge / ai / app / design / repo / ci / deps`），文档类提交写主题即可。

## License

[Apache-2.0](LICENSE)
