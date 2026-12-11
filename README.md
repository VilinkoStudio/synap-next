<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="design/output/synap-lockup-horizontal-dark.svg">
  <img src="design/output/synap-lockup-horizontal.svg" alt="Synap" width="420">
</picture>

按类型记录，按情景回看。

[![status](https://img.shields.io/badge/status-prototype-orange)](#状态)
[![license](https://img.shields.io/github/license/VilinkoStudio/synap-next)](LICENSE)
[![last commit](https://img.shields.io/github/last-commit/VilinkoStudio/synap-next)](https://github.com/VilinkoStudio/synap-next/commits)
![stack](https://img.shields.io/badge/stack-Rust%20%2B%20Flutter-informational)

</div>

Synap 是一个本地优先的个人数据内核：记录时用专注的小工具，回看时按情景聚合，AI 在草稿里改库、看过再应用。

> [!NOTE]
> Synap 处于原型阶段，API 与库格式都还不稳定（`format = 0`，无兼容承诺）。下文“已可用”是当前开发线的真实状态，标了“在建 / 设计稿”的还不在 `main` 的默认行为里。

## 为什么做 Synap

一个人的记录通常散落在好几个 App 里：待办、记账、日记、读书笔记各用一个。每个 App 都好用，但数据彼此隔开。想回顾一次旅行，就得在几个 App 之间来回翻找。

Notion、Tana、Anytype 这类工具把数据放到了一起，但结构要用户自己搭：建库、配关系、写查询。

Synap 的出发点是：人记录时按类型来记，一笔账、一条待办、一篇日记；回看时却按情景来看，这次旅行、这个项目、这学期。专门的 App 只照顾了前一半，Synap 想把两半都做好，并且不需要用户自己搭建任何结构。

## 产品是什么样子

### 专注的工具

待办、记账、日记各自是完整、好用的工具，有自己的页面和交互。Synap 不会为了“打通”而把不相关的数据混进同一个列表。

### 共用的入口

几样东西由所有工具共用：

- **一个输入框**：输入“午饭 35，和小王”，记账工具会认出这是一笔支出，不用先想该打开哪个 App。
- **一份待处理清单**：记账里待核实的账目、学习里待复习的内容、读书里待整理的摘录，会汇总到同一个地方，无需配置。
- **一个搜索框和完整的历史**：所有记录都能搜到，能看到它被哪些内容引用，也能回到任意一个历史版本。

### 情景

一次旅行、一个项目、一门课，往往同时包含多种记录。Synap 把它们归到同一个情景里：

```mermaid
flowchart LR
  T[待办<br/>订酒店 · 办签证] --> C
  L[记账<br/>机票 · 餐饮 · 交通] --> C
  D[日记<br/>每天的见闻] --> C
  N[笔记<br/>行程攻略] --> C
  C(("情景<br/>日本旅行"))
  C --> P1[按时间排开的经过]
  C --> P2[各工具给出的摘要<br/>总花费 · 未完成事项]
  C --> P3[你自己写的回顾]
```

- 进入某个情景后，这段时间里新记下的内容会自动归入其中。
- 情景页是一份可以阅读的记录：按时间顺序排列的经过，加上各个工具提供的摘要。它不是一块堆满数字的看板。
- 做过的情景可以拿来当下一次的起点，比如“像上次旅行那样准备”。

### 为小需求做小工具

常见的 App 只覆盖最普遍的需求。记吃药、记健身组数、管理收藏，这类小需求很少有趁手的工具。

Synap 计划支持让 AI 按你的描述生成这样的小工具。生成出来的工具和内置工具一样，能同步、搜索，也能出现在待处理清单和情景里。

### 与 AI 协作

Synap 不把聊天窗口做成主页。每个场景底部有一个常驻的终端：确定性的输入（`/` 命令、填表落库）立刻执行；自由的一句话先进队列，AI 在后台慢慢消化。客户端带一个可以关掉的 AI 面板，模型由你选；习惯用自己的 agent，也可以通过 MCP 把它接到个人节点上，两者用的是同一组工具。AI 读到的是带结构的记录，而不是一堆零散的文本；它的每一步修改都先写进库的一份草稿：在草稿里看到的就是改完以后的样子，看过变更集再应用，不要就丢掉，库里什么都没发生过。一个情景就是一份现成的上下文；你也可以只授权 AI 读取某个情景，不开放整个库。

## 与现有工具的区别

|  | 结构由谁搭建 | 数据是否在一处 | 使用前的配置 |
| --- | --- | --- | --- |
| 专门的 App | 开发者 | 否 | 几乎不需要 |
| Notion / Tana / Anytype | 用户 | 是 | 较多 |
| Synap | 工具作者或 AI | 是 | 选一套预设即可 |

## 它是怎么工作的

一句话：**插件定义类型，读写只走一条窄接口，修改先进草稿**。

- **插件即类型**：一个 `.lua` 文件带若干条定义（Schema / Trait / 投影 / 视图）。工具的定义和数据存在同一个库里，工具不再维护，数据依然可读。
- **窄接口**：读只读投影（有序索引），写只调 Trait 方法或 Schema 构造。客户端、HTTP、MCP、FFI 四个接入面语义完全一样。
- **草稿**：所有写入都可以先落在另一份根上，可读、可看变更集、可丢弃，`apply` 才是快进。AI 与批量导入默认走这条路。
- **同步**：块内容寻址、多端对账，支持经盲中继交换的端到端加密同步。
- **兜底**：整个库可导出成“一个文件一份记录”的 Markdown 明文，改完能导回来，历史不丢。

```
┌─ client/ ─────────────────────────┐   ┌─ synap-node ────────────────┐
│ Flutter 单包多端                   │   │ 无头个人节点                 │
│ FFI(本地内核) / HTTP(远端节点)     │   │ App REST :8790 · MCP :8791  │
│ 场景壳 + 八槽卡框 + 场景终端       │   │ CLI · 明文导入导出 · 同步    │
└───────────┬───────────▲───────────┘   └──────────────┬───────▲───────┘
            │           │                              │       │
            └───────────┴──── synap-runtime ──────────┴───────┘
                               synap-store · synap-sync
                               synap-core（块 / 编码 / 状态树）
```

## 先跑起来

### 1. 无头节点（最稳的一条路）

需要 Rust 工具链和 C 编译器（LuaJIT 随源码编译）：

```bash
cargo install --locked --git https://github.com/VilinkoStudio/synap-next.git synap-node
synap-node init --data-dir ./data
synap-node serve --data-dir ./data
```

- App（REST + WebSocket）：`http://127.0.0.1:8790`
- MCP：`http://127.0.0.1:8791/mcp`（`describe / query / get / construct / call / plugin / draft / status`，与 CLI 一一对应）
- Docker：`docker compose up --build`（数据在 `./data`）。详见 [`docs/008`](docs/008-synap-node.md)。

在仓库里也可以 `cargo install --locked --path crates/synap-node`，或 `just install-node`。

### 2. 客户端（预览，演示数据）

```bash
cd client
flutter run -d chrome --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790  # Web 薄客户端
flutter run -d linux                                                        # 桌面端，本地内核经 FFI
```

- Web 是纯 Dart 薄客户端（不编 Rust）；桌面 / 手机默认走 FFI 本地内核，首次启动在 `~/.local/share/synap/client-vault` 建库，也可在设置页切到远端节点。
- 当前场景壳跑的是内置演示数据（首页 / 情景 / 待办 / 账单 / 咖啡 + 底部终端与草稿审阅），真实入库链路走“实时节点工作台”页。无头节点暂不托管 `build/web`，发布 Web 后用任意静态服务器托管即可。
- 构建矩阵、后端窄腰与缺口清单见 [`client/README.md`](client/README.md)。

## 仓库里有什么

| 路径 | 内容 |
| --- | --- |
| `crates/synap-core` | 块、ID、编码、Delta / 冲突原语（零重依赖） |
| `crates/synap-store` | 落盘（redb）、加密帧、状态树、GC、Sans-IO 同步状态机 |
| `crates/synap-sync` | 块集合对账与交换 |
| `crates/synap-runtime` | Lua 沙箱、类型系统、投影、草稿、明文导入导出 |
| `crates/synap-http` · `synap-mcp` · `synap-bridge` | 同一语义的三个接入面：REST / MCP / Flutter FFI |
| `crates/synap-node` · `synap-relay` · `synap-cli` | 个人节点 · 盲中继 · MCP 转发器 |
| `crates/synap-ai` · `synap-tools` · `evals/` | Agent 回路、策略门禁、容器批量评测 |
| `client/` | Flutter 单包多端（Android / iOS / Linux / macOS / Windows / Web） |
| `design/` | 品牌标识：`source/` 是参数化生成脚本，`output/` 是产物（CI 校验一致性，勿手改） |
| `docs/` | 编号 design docs，按顺序读（下表） |

## 状态

Synap 是[旧 Synap](https://github.com/VilinkoStudio/Synap)之后的一次重新设计。旧版以碎片记录为核心，在扩展到待办、知识库等用途时遇到结构上的限制，所以从更底层重新开始。

**已可用**（无头数据库第一阶段，日常已在用真实记忆）：加密块存储与内容寻址、插件加载与类型校验、读投影、Trait 写入、草稿全生命周期（open / changeset / apply / discard / batch）、CLI / HTTP / MCP / FFI 四面对齐、Markdown 明文导出导入、中继同步、容器评测回路。

**在建**：场景驱动的客户端壳（演示数据已可浏览，入库接线中）、声明式视图解释器、场景终端异步队列接线、同步触发进 bridge、写回去的管线、预设包与情景推断。

**还没做**：认证 / HTTPS（HTTP 默认只听回环）、多用户、多库、物理删除（删除目前是 tombstone）、`format = 1` 兼容承诺。

- [x] 底层与产品形态设计
- [x] 第一阶段：无头数据库、命令行与 MCP，自己先用起来
- [x] 明文导出与导入
- [x] 草稿：所有修改先进草稿，看过再应用
- [x] 个人节点：HTTP 接口与同步（含盲中继）
- [ ] 网页版客户端（由个人节点提供）
- [ ] 桌面与手机客户端（场景壳预览中，入库接线中）
- [ ] 首批工具：随手记、待办，以及记账或读书之一
- [ ] 统一输入、待处理、情景
- [ ] 通过 AI 生成小工具（含评测回路已先行）

## 设计文档

架构与实现细节见 [`docs/`](docs/)，按编号顺序阅读。原型阶段以文档为规格，标“设计稿”的尚未进入默认行为。

| 文档 | 内容 |
| --- | --- |
| [000](docs/000-from-synap.md) | 与旧 Synap 的关系 |
| [001](docs/001-philosophy.md) | 设计理念、术语，以及与 CouchDB 等前人方案的对照 |
| [002](docs/002-architecture.md) | 整体架构 |
| [003](docs/003-product-shape.md) | 产品形态 |
| [004](docs/004-synap-core.md) – [007](docs/007-synap-app.md) | 各模块规格 |
| [008](docs/008-synap-node.md) | 个人节点 |
| [009](docs/009-evaluation.md) | 用 AI 评测与迭代 |
| [010](docs/010-plugin-quickstart.md) | 插件语法快速入门（含“现在还没有的”清单） |
| [011](docs/011-default-view.md) | 没有 UI 插件时的默认视图：组织与渲染规则 |
| [012](docs/012-ui-composition.md) | UI 组合、匹配与声明式视图规格（设计稿） |
| [013](docs/013-scene-terminal.md) | 场景终端与异步 AI 输入队列（设计稿） |

## 品牌

Logo 与应用图标在 [`design/output/`](design/output/)（浅色首选 `synap-lockup-horizontal.svg`，深色用 `synap-lockup-horizontal-dark.svg`；3D 质感图 `synap-icon-3d.png`）。不要手改产物，改 [`design/source/synap_logo_2d.py`](design/source/synap_logo_2d.py) 后重新生成，CI 会校验一致性。

## 参与

现阶段最需要的是对设计的反馈：你会用它记什么，你想到的情景是什么，文档中哪里讲不通。欢迎在 Issue 中讨论。

- `main` 是发布线，只通过 PR 前进，每个 PR squash 成一条功能级提交（标题即发布说明的一行）；日常开发在 `dev/<名字>` 上随意提交。完整约定见 [CONTRIBUTING.md](CONTRIBUTING.md)。
- 提交格式为 Conventional Commits，`scope` 从模块词表里选（`core / store / runtime / sync / node / relay / http / bridge / ai / app / design / repo / ci / deps`），文档类提交 scope 写主题。

## License

[Apache-2.0](LICENSE)
