# 002 架构

整体架构是一个**沙漏模型**：两头宽，中间窄。

* **下层宽（重底座）：** 承接操作系统能力、网络传输、嵌入式 KV 存储、加解密压缩管道、Merkle-DAG 同步与响应式增量计算，把最脏最重的系统工程全部消化掉。
* **中间窄（薄契约）：** 对上层收束成极窄的一组核心抽象——**读投影（`get` / `range` / `watch`）、通过 Trait 写入**。这不是简单的 CRUD API 转发，而是用概念约束换取上下层的彻底解耦。这条契约**与传输方式无关**：同一组调用可以走进程内的 FFI，也可以走网络。
* **上层宽（多形态）：** 在这条窄腰之上，长出由组件拼成的各种 Schema、只认 Trait 的视图，以及通过标准接口平等接入的外部工具与 AI Agent。

| 产出 | 形态 | 用途 |
| --- | --- | --- |
| **Synap 客户端（原生）** | Flutter 原生应用（桌面与手机），把内核嵌在本地（FFI） | 普通用户的日常使用 |
| **Windows 原生客户端（预览）** | `client-windows/` 使用 C# 和 WinUI 3，通过 `synap-native` 加载本地内核 | Windows x64 本地工作区 |
| **Web 客户端** | 独立于原生客户端的薄客户端：一组静态文件，由 `synap-node` 托管，经 `synap-http` 连接节点；浏览器里不运行内核，不编译 wasm 后端 | 个人节点的界面 |
| **`synap-node`** | 无头节点：一个二进制或 Docker 镜像，提供 CLI、App HTTP 与 MCP 两套接入、同步，并托管 Web 客户端的静态文件 | 个人服务器、一直在线的同步对端、AI 的接入点，也可以作为自己其他项目的小型数据后端 |

原生客户端与节点是同一套 Rust 代码的两种装配。Web 客户端不含 Rust 代码，由 `client/` 构建。节点可以先于客户端独立迭代：存储、同步、类型系统与投影都能在没有任何界面时经 CLI 跑通。

```mermaid
flowchart TB
  subgraph clients [客户端与外部协作者]
    WIN[WinUI 3 桌面]
    NAT[Flutter 桌面 / 手机]
    WEB[Flutter Web · 薄客户端]
    EXT[外部工具 / Web 应用]
    AI[AI Agent / MCP 客户端]
  end

  subgraph iface [接入面]
    ABI[synap-native · C ABI]
    BR[synap-bridge · FFI]
    HTTP[synap-http · App REST / WebSocket]
    MCP[synap-mcp · MCP]
  end

  RC[synap-recall · 节点只读检索]
  DM[决策服务]

  subgraph rt [synap-runtime · 语义层]
    LP[类型系统 · Schema/组件/Trait/Impl · LuaJIT 沙箱]
    CG[投影管道 · 有序索引 · GC]
  end

  subgraph st [synap-store · 字节层]
    BL[CoW Block · redb 5 表 · 压缩/加密]
    SY[Sans-IO 同步引擎]
  end

  NET[synap-net · 同步传输]

  WIN <--> ABI
  ABI <--> CG
  NAT <--> BR
  WEB <--> HTTP
  EXT <--> HTTP
  AI <--> MCP
  BR <--> CG
  HTTP <--> CG
  MCP <--> CG
  MCP <-->|recall| RC
  RC -->|读取同一快照| CG
  RC -.->|当次授权评分| DM
  LP <--> CG
  CG <--> BL
  BL <--> SY
  SY <--> NET
```

Rust 侧的核心是三个无头 Crate（`synap-core`、`synap-store`、`synap-runtime`），单向依赖，模块映射见 [004 synap-core](004-synap-core.md)；外围按接入方式各挂一个薄层：`synap-bridge`（FFI）、`synap-http`（App REST）、`synap-mcp`（AI 工具面）、`synap-net`（同步传输）。Flutter 桌面与手机客户端装配 `synap-bridge` 与 `synap-net`，`synap-node` 装配 `synap-http`、`synap-mcp` 与 `synap-net`，见 [008](008-synap-node.md)。Web 客户端不装配任何 Rust Crate，只经 `synap-http` 连节点。Todo、Wiki、个人记录全部落在数据插件（Schema、组件、Impl）和投影里，内核一行业务代码都不写。

---

## Windows 本地客户端的接入边界

Windows 预览版与 Flutter 桌面版分别构建。Windows 的 [Synap.Client](../client-windows/Synap.Client/) 通过 P/Invoke 调用 [synap_native.h](../crates/synap-native/synap_native.h) 中的 C ABI。`synap-native` 转换 UTF-8 JSON、管理会话和订阅，使用 `synap-surface` 的公共契约与 `synap-engine` 的本地会话。新增业务能力应在公共内核实现，各端绑定负责转换和资源释放。

一次打开对应一个会话。客户端先订阅主根变更，再读页面。主根变化时重新查询当前列表，退出时取消等待、释放订阅和会话。调用方用 `synap_free` 释放返回的字符串。此路径只访问本地库，尚未连接节点或启用同步。

Rust 校验 Lua 视图并提供声明树。Flutter 和 WinUI 3 分别匹配视图和解释数据绑定，Windows 用 C# 创建原生控件。视图安装成功只表示通过内核校验。各端实现的密度、槽位和交互范围可能不同，Windows 遇到不支持的列表视图会退回内置行。插件协议见 [012](012-ui-composition.md)，Windows 的实际支持范围见[客户端说明](../client-windows/README.md)。

## 一、Rust 无头内核：存算一体，彻底隔离 UI

Rust 内核保持绝对的 **Headless（无头）**，不依赖任何图形框架，也不内置大模型调用，只负责把字节存稳、把增量算对、把接口暴露干净。它由三个 Crate 组成：

### 1. 共享词汇：`synap-core`

零重度依赖，不碰磁盘、网络和 Lua。集中定义全系统共用的底层原语与数据结构：`Block`、`BlockHash`、`EntityId`、`Hlc`、`NodeHash`、`Delta`、状态树算法以及编解码与错误契约。概念定义以 [001 哲学](001-philosophy.md) 为准，三层共用同一套 Rust 类型，杜绝各层自己发明同义词。

### 2. 字节层：`synap-store`

包装 `redb`，对外保持纯同步阻塞接口，专注物理存储与同步原语（详见 [005 store 字节层](005-synap-store.md)）：

* **块之外，状态也是树：** `blocks` 是不可变块池；此刻的状态（实体的 Head、拥有的块、生效的定义、每个常驻投影的行）各是一棵按内容寻址、只增不改的树，节点存在 `nodes` 里，根记录存在 `roots` 里。`main` 是库，草稿是另一个根，两者共用没改过的节点。无论上层长出多少业务，表结构永不变。
* **透明物理管道：** 压缩（Zstd/LZ4）和加密（ChaCha20/AES）挂在读写路径上，作为原生原语处理；`BlockHash` 始终基于规范化逻辑内容计算，与物理编码解耦。
* **一次写入一次提交：** 新块、新节点和新的根在同一个 `redb` 事务里落盘。投影树与 Head 树挂在同一个根下，任意时刻断电重启都不会出现索引与数据错位。
* **Sans-IO 同步：** 两端比较块集合树的根，只沿哈希不同的子树往下走，交换缺的块；只实现差异比对、块集合并集与分批打包的纯状态机，不绑定 `tokio` 或具体网络协议，也完全不理解块里的业务语义。

### 3. 语义层：`synap-runtime`

Rust 负责类型系统、调度与状态维护，嵌入 LuaJIT（`mlua`）运行插件逻辑（详见 [006 runtime](006-synap-runtime.md)）：

* **纯函数沙箱：** 数据插件源码作为创世约定的 Block（见 004）加载进沙箱，屏蔽时间、随机数、文件 IO 等非确定性接口，仅注入原生编解码加速函数。
* **类型系统原生化：** Schema 由组件组合，解码、按组件委托的合并、Trait 委托都在 Rust 侧完成；Lua 只写组件与 Impl 自己的那点逻辑（`construct`、`extract`、写方法、`upgrade`、可选的自定义 `merge`）。维护一张 `(TraitId, SchemaId) → Impl` 实现表；版本落在每条定义上而不是插件上，依赖一律锁定大版本，某条 Schema 升级时它的全部实体一起迁移，旧版本代码按引用计数回收。
* **冲突分治：** 单实体多 Head 的合并另议。只有具体领域要求无环时，引用成环才是需要检出的业务冲突。投影之间的计算依赖必须无环，定义修订沿上游传递。
* **投影管道：** 公共投影可从 Trait 或上游具名投影得到变化，按声明做等值连接与去重，增量维护有序索引；`index = true` 公开供读取、订阅和视图匹配，`index = false` 仅限插件内。集合读取只接受目标中已注册的公开投影和窗口。关系按端点组织成投影，组合、可见性与一跳例子见 [015 §4](015-records-and-attachments.md)。
* **游标式读取与 GC：** `get` 点查实体，`range` 按键读取某个根的投影窗口，`watch` 订阅同一窗口的状态。索引维护与存储回收是两件事，见 [006 §10.5](006-synap-runtime.md) 和 [014](014-gc.md)。
* **草稿：** 所有写操作都可以先写进一份草稿，看过变更集再应用；应用只做快进，main 动过就先在新状态上重放（见 006 §13）。

---

## 二、对外接口层：一套契约，两种传输

官方客户端、宿主内置的 AI 面板、外部脚本和 AI Agent 遵守同一套读写契约。共享契约不等于每个入口都提供所有操作，更不表示 Agent 有额外权限。当前支持范围见 [008 各入口能做什么](008-synap-node.md#同一个库各入口能做什么)。

* **`synap-bridge`（进程内 FFI）：** 内核嵌在本机进程里时使用。`flutter_rust_bridge` 的代码生成只扫描这里的公开函数；它严禁写业务逻辑，只负责类型翻译与转发，把 `watch` 封装成异步 `Stream` 推给 Dart。
* **`synap-http`（App 网络）：** 内核运行在节点上时使用。同一组入口映射为 HTTP 请求，`watch` 走 WebSocket。Flutter Web 客户端和外部应用走这一层，形状与 `synap-bridge` 对齐。
* **`synap-mcp`（AI 网络）：** 独立 listener，只提供工具面：几个通用工具加上自省，供 AI Agent 使用（见 006 §12）。`synap-cli` 把 stdio 上的 MCP 转发到这一层。它不镜像 App REST，进程和库仍与 App 网络共用。

**以搜索为例。** 搜索插件把可检索的原文、倒排和统计维护成普通投影。`search` 在 `synap-runtime` 里做确定性读取，草稿重放时可以复核。节点另外装配 `synap-recall`，通过 MCP 提供 `recall` 实验：针对这一次问题，沿词项和已有实体关系找证据，必要时经授权请模型判断下一步从哪些片段出发。它不改投影，不把模型判断写成关系。由 Agent 决定是否继续问、如何作答。这样的分层让没有模型、没有节点的本地库也能维护和使用同一份索引。见 [016 搜索与回忆](016-search-and-recall.md)。

---

## 三、定义归属与 Flutter 宿主

插件只是批量加载定义的分发单位。数据定义与视图定义在生命周期上职责分明：

* **数据定义归 Rust 管：** Schema、组件、Trait、Impl 与投影定义各自有版本，进块存储、随数据多端同步；因为历史数据块依赖其解码，只能归档（禁写可读）不能物理删除。
* **宿主负责组合与回退：** Flutter 客户端（`client/`）提供默认卡框、标准容器和 Trait 部件。导航由壳按页面目录绘制。容器只给页面内容里的每一项分配空间，匹配器按目标、密度和槽位选择视图。显式嵌入的实体和子集合复用同一套规则（见 [007](007-synap-app.md)、[012](012-ui-composition.md)）。
* **读写严守窄腰契约：** 视图用 `range` / `watch` 读投影或读已抽取的 Trait，通过 Trait 写方法与构造发动作。通用布局不应依赖业务类型；专属视图只接管指定的槽位与密度，其余位置继续按规则匹配。

### 为什么用 Flutter 做宿主

早期曾考虑 Android 用 Kotlin、Windows 用 C#、Linux 用 GTK 以贴近原生。但在这个架构里，如果每个视图都要为不同平台重写一套渲染器，维护成本会成倍膨胀。收束到 Flutter 后，全平台共享同一套设计系统与基础组件库。壳自己画页面导航，不把侧栏递归渲染成视图；页面里的内容仍读投影、匹配视图、发回动作，不自己维护存储状态。随手记、待办、情景仍是数据与页面，不是另一套导航（见 003、007）。

### 操作系统对接的边界

真正离不开平台差异的能力——数据目录、文件导入导出（包括未来的本地 Markdown 双向桥接）、后台保活、系统密钥库、分享与输入法——直接跟操作系统走，通过下层或平台通道接入，**不暴露在插件作者的 API 里**。

### 未定项与 v1 的回答

1. Flutter 是覆盖全部页面，还是在极少数重交互场景下嵌入系统原生控件——仍然留白，等真实场景出现再定。
2. 是否长期维护自研声明式 UI 仍未定。当前 Lua `view` 原型让插件借助已有控件定制界面，代价是安装端和客户端要共同维护一套语法。布局、匹配、递归和默认显示应独立于这项选择（见 [012](012-ui-composition.md)）。

无论哪一种，底层走的都是同一条“读投影 + Trait 写入”的数据通路，不影响内核设计。

---

## 四、端到端数据流：本地写入与远端同步

本地操作和远端同步在底层走的是**完全一致的响应式路径**：

1. **发起动作：** 用户在 Flutter 界面（或外部工具）触发交互，动作经接口层转发给 `synap-runtime`。
2. **校验与落盘：** 写入统一表达为 `(EntityId, TraitId, method, args)` 或 `(SchemaId, Construct, args)`。`runtime` 经实现表找到 Impl，在沙箱中执行写方法生成新状态，编码成 Payload，封装成 `Block`（`parents` 指向当前 `heads`）交给 `synap-store` 走压缩加密管道写入 `blocks`，同时更新 Head 树与块集合树，得到 main 的新根。写进草稿时走的是同一条路，只是新根挂在草稿上。
3. **本地增量传播：** 引擎根据新旧记录的 `extract` 结果撤回旧行、加入新行，投影树在同一次提交里更新。发布新根后，订阅者收到窗口的新状态。索引内部按行维护，对外不保证每条 Delta 都单独送达。
4. **后台异步同步：** 独立于 UI 线程的同步器驱动 `synap-store` 的 Sans-IO 状态机，与对端比较块集合树，拉取或推送缺失的 `Block` 集合。存储层只做集合并集，绝不冲突。
5. **对端自动刷新：** 对端 `store` 收进新块后，得到本机 main 的新根。客户端按新根刷新订阅窗口。接收块和刷新投影不代表多 Head 分叉已经合并。

整条链路上，数据插件可演进、视图可替换、投影可随时重算，而底层的不可变块历史始终稳如磐石。

以上同步仍由 `synap-net` + `synap-sync` 对账 main 的块集合。进入共享 main 的正式事实（包括模型配置、API Key 等凭据）都同步；草稿、派生状态和只留本机的会话/队列不属于共享 main，后者若持久化应放在独立的本机工作库（当前本地端的 `synap.terminal/entry@2` 快照仍写入 main，见 [013](013-scene-terminal.md)）。多设备如何互认、授权、撤销与发布由独立的 `synap-pool` 管理，见 [017 信任池](017-trust-pool.md)：它属于协议控制面，不是普通 Lua 写方法或 AI 工具编辑的业务实体。现有 HTTP / WebSocket 只是客户端接入同一个库，Flutter Web 薄客户端不是数据库副本；设备副本之间的 iroh/QUIC 连接尚在设计，未接入当前同步。网络中继与持久保存密文的盲数据中继可以是同一次部署的两个角色，但职责不同。普通使用下同步在后台完成，其他设备的界面经现有 `watch` 原地刷新，不要求手动同步。
