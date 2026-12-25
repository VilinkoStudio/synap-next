# 008 synap-node：无头节点与外围扩展

`synap-store` 与 `synap-runtime` 都是纯 Rust 的无头库，不依赖任何界面。所以除了嵌进 Flutter 客户端，它们还能单独装配成一个无头节点 `synap-node`，这是项目的第二个产出（见 [002](002-architecture.md)）。本文先讲节点是什么、为什么需要它，再讲组成它的两个外围 Crate。

---

## 一、为什么需要一个节点

只有客户端时，有几件事没有好答案：

* **手机上怎么接自己的 AI：** 宿主的 AI 面板解决了手机上的日常使用（003 第八节），但想用自己的 agent 的人，在手机上找不到地方常驻一个 MCP 服务。
* **iOS 后台同步不可靠：** 两台设备很少同时在线，多端同步需要一个一直在的对端。
* **普通用户不会配同步：** 自建中继、WebDAV 的门槛太高。
* **在没有界面时验证内核：** 存储、同步、类型系统、投影应当先于任何 UI 跑通。

一个一直在线的个人节点同时回答了这四件事。它也是一个合格的小型数据后端：有人为了个人笔记的多端同步，愿意自己部署 CouchDB、配同步插件、再另加一层端到端加密（见 001 “参照”一节）。节点要把这件事做成开箱即用的。

## 二、节点是什么

```mermaid
flowchart LR
  subgraph node [synap-node]
    CLI[synap-node CLI]
    HTTP[synap-http<br/>App REST / WebSocket]
    MCP[synap-mcp<br/>MCP]
    STATIC[Web 客户端静态文件]
    NET[synap-net · 同步]
    RT[synap-runtime + synap-store]
    CLI --> HTTP
    HTTP --> RT
    MCP --> RT
    NET --> RT
  end
  BROWSER[浏览器 · Flutter Web] --> HTTP
  BROWSER -.加载.-> STATIC
  AGENT[AI Agent / MCP 客户端] --> MCP
  AICLI[synap-cli · stdio] --> MCP
  PHONE[手机 / 桌面客户端] <-->|块同步| NET
```

一个二进制，也发布为 Docker 镜像：

* **CLI：** 建库、装插件、导入导出、查询与写入（`create`、`attach`、`call`），以及开草稿、看变更集、应用（`--draft <id>` 与 `draft` 子命令）。插件作者（常常是 AI）可以直接对着 CLI 开发和调试：在草稿里装、试、看，满意了再应用。
* **离线维护：** `synap-node gc --data-dir <库目录>` 独占已有卷，默认只统计。`--collect` 回收不可达记录；`--compact` 先回收再压实。命令不通过 HTTP 或 MCP 远程执行，见 [014 回收](014-gc.md)。
* **App HTTP / WebSocket：** 与客户端相同的窄腰契约，给界面和外部应用取数。
* **MCP：** 独立 listener 上的 AI 工具面；外部 agent 直接连，或经 `synap-cli` 从 stdio 转发。
* **同步对端：** `serve` 打开已启用设备直连的库时恢复本机成员身份和暂停状态，不自动创建成员。也可用 `--relay` 连接持久盲中继；连接状态和出错原因写进日志，不含地址和密钥。邀请和加入只在原生客户端操作，见 [017](017-trust-pool.md)。
* **托管 Web 客户端：** Web 客户端由 `client/` 构建（Flutter Web 纯 Dart，无 Rust/wasm 内核），浏览器经 `synap-http` 连接本节点的库。`serve --web-dir <目录>`（环境变量 `SYNAP_NODE_WEB_DIR`）把 `flutter build web --release` 的产物或发布的 `synap-web-*` 解压目录挂到 App listener 的根路径，和 `/v1/*` 同源；不给就只提供接口。节点只读这个目录，不为界面保存任何状态。
* **多个库：** 像 CouchDB 的多个数据库一样，一个节点可以承载多个相互隔离的库，各自装各自的插件。个人数据是一个库，自己其他项目的小数据可以是另一个库。

## 三、节点能不能看到明文：可信节点与盲中继

存储是端到端加密的，这让节点有两种互斥的模式：

| | 盲中继 | 可信节点 |
| --- | --- | --- |
| 持有密钥 | 否，只保存加密后的块 | 是 |
| 能做什么 | 作为同步对端参与 Merkle 对账，保存密文 | 运行插件与投影，提供 App HTTP / MCP 与 Web 界面 |
| 被攻破时 | 内容不泄露 | 内容泄露 |
| 适合部署在 | 任何地方，包括第三方托管 | 自己控制的机器 |

两者不能混用。带 Web 界面、能被 AI 调用的节点必然是可信节点；一旦它暴露在公网上，HTTPS 与认证就是硬前提。将来若提供官方托管，托管端只做盲中继。同一个二进制按配置选择模式，盲中继模式下不加载任何插件。

以下“盲中继”指持久保存密文并参与对账的数据中继。当前实现是 `synap-relay`，设备侧经 `synap-net` 的 WebSocket 长连接对账和订阅。局域网设备直连使用 iroh/QUIC。按 [017](017-trust-pool.md) 的设计，还可以另设只帮在线设备接通、不保存历史的网络中继。两者可以是同一次部署里的两个角色，但都不批准成员。

### 盲中继：从邮箱到 Merkle 对端

旧 Synap 已经有一个可用的盲中继，采用**邮箱模型**：每台设备以 Ed25519 公钥为地址拥有一个邮箱，发送方把密封信封（sealed envelope）投进对方邮箱，每个“发送方 → 接收方”只保留最新一格；接收方以租约取件、处理完再确认（ack），过期未确认的租约自动释放，长期无人领取的格子按时清理。请求用 Ed25519 签名加时间戳认证，可选再加一层 API Key；状态放在 Redis（可内嵌）里，打包成 Docker 部署。中继自始至终只看到公钥和密文。

新的同步模型让中继可以从“转发消息”升级为“**同步一棵 Merkle 树**”：

* **中继是一个不持有密钥的同步对端。** 它保存的是 `SyncId → 密文帧` 的集合，并在这组 `SyncId` 上自己维护 Merkle Search Tree。这棵树里没有任何秘密——`SyncId` 本身已经是带密钥的不透明哈希——所以中继能参与对账，却不知道任何一块是什么。
* **协议与可信节点完全相同。** 设备与中继、设备与设备、设备与可信节点之间，跑的都是 005 的同一个 Sans-IO 状态机。
* **不再需要租约与确认。** 集合并集是幂等的：块重复推送无害，丢失了下次对账自然补上。邮箱模型里为“恰好送达一次”准备的租约、确认与“最新一格”覆盖语义都可以去掉。
* **存储换成块存储。** 块集合只增不减、持续增长，不适合放在 Redis 里；盲中继直接复用 `synap-store` 的块表与块集合树（以 `SyncId` 为键、只存密文帧，树的算法来自 `synap-core`，见 005 §3），只是不加载 `synap-runtime`。
* **现状：** `synap-relay` 的后端是内存或 Redis。对账时它会告诉设备自己的存储重启后还在不在，查不到就说不知道；后端写不进去就断开连接，不确认。内存后端适合试用，重启后由设备重新上传。

旧中继里仍然值得原样搬过来的部分：

| 搬过来 | 用途 |
| --- | --- |
| Ed25519 请求签名 + 时间戳 + 可选 API Key | 中继端的访问认证，按库或按设备授权 |
| 密封信封 | 设备之间的点对点密封消息 |
| 邮箱（租约 / 确认） | 保留给**一次性消息**：新设备配对时交接库密钥、“有新数据了”的唤醒提示，以及将来不同的人之间分享 |
| 健康检查、状态统计、Docker 部署 | 运维层原样复用 |

邮箱从“同步的全部”退为“同步之外的信令通道”，恰好补上了一个此前没有答案的问题：新设备怎样安全地拿到库密钥。

中继仍然能看到元数据：块的数量、大小、写入时间与来源设备。v1 接受这一点；需要时再以帧填充、批量打包等方式缓解。

## 四、边界：通用，但不做成通用后端平台

“通用”指内核不认识任何 Synap 产品概念——情景、待办都只是插件，所以节点天然能装别的插件、服务别的项目。但它的定位是**个人节点**，以下几件事刻意不做：

* **多用户与权限：** 同一主人的设备副本加入、撤销和换代属于信任池（[017](017-trust-pool.md)）的协议控制面，由独立的 `synap-pool` 管理，不是普通 Lua 写方法或 AI 工具能修改的业务实体；多人协作需要另一套权限设计，不在当前范围内。
* **SQL 与任意即席查询：** 已知 ID 可 `get`，集合只读目标中已注册的投影。HTTP 的一次读取、WS 的持续订阅、MCP 的 `query` 都不能提交临时管道、谓词或任意图路径。新投影通过插件注册，见 [006 §10](006-synap-runtime.md)。
* **高并发业务负载：** 每次写入都经过 Lua 沙箱，redb 只有一个写入者。个人与小型项目的数据量绰绰有余，但它不是业务数据库。
* **在节点里跑任意脚本：** Python 这类外部计算以客户端身份接入。简单的直接读投影、写回来；要嵌进一条管线的，经 `jobs` 领取管线停在 `:ask` 处的待办项，算完交回，节点从不主动调用它（006 §10.7）。节点不托管脚本、不执行外部代码，脚本也就不需要进沙箱。

窄腰契约是整个项目的核心，节点不为了“通用”而扩展它。

---

## 五、`synap-net`：同步传输

* **职责：** `synap-net` 经 WebSocket 长连接与 `synap-relay` 对账、订阅；本机提交唤醒对账，定时检查兜底。`synap-sync` 比较 main 的块集合树，不理解业务类型。
* **设备直连：** `synap-pool` 在实验性 iroh/QUIC 会话中验证成员和授权链，和中继共用 `synap-sync` 的比较规则。换代撤销与发布凭据仍在设计中，见 [017](017-trust-pool.md)。
* **运行方式：** 在节点与桌面上作为后台常驻任务；在手机上由宿主按系统保活策略触发增量同步；普通使用不要求手动触发。

## 六、两套网络接口：App 与 AI

两套接口同进程、同一个库，但各有自己的 listener，因为受众和形状不同。它们都是客户端访问同一个库，不是数据库副本，也不参与副本间同步；Flutter Web 薄客户端同样只是远端客户端（设计见 [017](017-trust-pool.md)）。

* **`synap-http`（App）：** 经 `synap-surface::Library` 把内核契约映射成 HTTP / WebSocket，不扩展读写语义。元数据走 `GET /v1/catalog` 启动清单，`GET /v1/schemas?id=`、`GET /v1/traits?id=`、`GET /v1/components?id=`、`GET /v1/projections?id=`（以及声明式视图 `GET /v1/views?id=`，见 [012 §5](012-ui-composition.md#五ui-插件存储与生命周期同库按条管理)）按需取详情；这些请求和 `GET /v1/describe` 都可带 `draft=<id>`，不带时读 main。UI 不因要看草稿而改用 AI 的 `describe`。
* 单插件导出用 `GET /v1/plugins?id=<namespace>`，可带 `draft=<id>`，返回 `{id, source}`。向 `POST /v1/plugins?draft=<id>` 提交 `{source, install:true}` 试装到草稿。用 `DELETE /v1/drafts/{id}/views?id=<view@major>` 在该草稿中撤下一个视图；两种写入均返回草稿变更集。
* 挂载写入：`POST /v1/entities/{id}/attachments[?draft=<id>]` 为来源实体 `{id}` 创建独立挂载实体 B，请求体 `{"trait":"std/Checkable@1","schema"?:"ns/provider@1","args"?:{...}}`，成功返回 `201 {"id":"B"}`。`trait` 必填，`schema` 只在多个合格提供者间消歧，省略 `args` 视为 `{}`；来源 A 保持不变。只有 `entry.provides` 等于所请求 Trait 的入口才可选（如 `std/check@1` 提供 `std/Checkable@1`），工作区待办是普通构造入口，不走这条路由。`?draft=` 缺省才是 main，显式空或空白 id 是错误而不是回退 main。
* 投影读取：`POST /v1/read` 一次读一组窗口，`WS /v1/watch` 推送 main 的整组快照，
  语义见 [006 §10.4](006-synap-runtime.md)。`GET /v1/rows` 给 CLI 和脚本读覆盖值。WS 升级不绕过认证，
  浏览器连接检查 `Origin`（同源或回环开发源放行）；节点默认只听回环，不因此开放公网。
* **`synap-mcp`（AI）：** 面向外部 Agent。`describe` 发现定义，`get` 看实体，`query` 读具名投影，`construct`、`call` 和 `attach` 执行写入；`attach` 参数为 `{entity, trait, schema?, args?, draft?}`，创建 B 并返回其 ID。`draft.batch` 支持 `op: "attach"`：来源 `entity` 可以是源实体 UUID 或本批已绑定的名字，`bind` 可给新建的 B 起批内名。安装新插件不增加工具数，见 [006 §12](006-synap-runtime.md#12-对外几个通用工具加上自省)。
* **`synap-cli`：** 独立的小二进制，把 stdio 上的 MCP JSON-RPC 转发到节点的 MCP listener，让只会 stdio 的 AI 客户端也能用。它不打开库，不成为第二个写入口。

### 同一个库，各入口能做什么

`GET /v1/capabilities` 和本地桥的 `bridge_capabilities` 列出操作、支持的宿主和目标。它们描述接口能力，不列库里装了什么插件，也不授予写权限。`attach` 在 App HTTP、节点 CLI 和 AI/MCP 宿主可用，独立 FFI 不变。MCP 客户端看工具清单与参数；内置 AI 还要服从当前模式的策略。下表描述当前接口，[015 §5](015-records-and-attachments.md#从同一条记录发起操作) 说明挂载在各入口的证据要求。

| 入口 | 发现与读取 | 写入与审阅 |
| --- | --- | --- |
| App HTTP / WS | `catalog` 和定义详情；`read` 在 main 或指定草稿上读同一快照的多个窗口，可续页；`watch` 只订阅 main | 实体构造、挂载 `POST /v1/entities/{id}/attachments`、方法调用、删除；`POST /v1/drafts/{id}/batch` 提交整批，应用时传审核根；`POST /v1/writings` 管本机工作稿 |
| 本地 FFI | `bridge_metadata`、`bridge_read` 与 main 的订阅；桥支持的目标未必都已在 Dart 方法上开放 | 独立 FFI 接口不变，不新增 attach；`bridge_draft` 可接操作列表和审核根；`bridge_writing` 与 HTTP 工作稿同形；[App 的情景录入](007-synap-app.md) 当前分步暂存 |
| `synap-node` 在线命令 | `describe`、`get`、`rows`，`rows` 按键前缀和条数读，不持续订阅 | `create`、`call`、`attach <id> --trait <trait> [--schema <schema>] [--args <json>] [--draft <id>]`；`ingest` 在新草稿里归档；`draft batch` 可从 stdin 读计划；`draft apply` 自行读取最新变更集再提交 |
| MCP 与内置 AI | `describe`、`get` 单读或批读、`search`；`query` 按前缀读覆盖值或按窗口读有序行 | `construct`、`call`、`attach`、`draft`；`attach` 参数 `{entity, trait, schema?, args?, draft?}`；删除只能放进 `draft.batch`，其中支持 `op: "attach"` 与 `bind`。内置只读模式拒绝写入 |

**仅 MCP 的检索实验。** `recall` 在单个快照上用问题或来源实体寻找相关原文，默认在本地完成。显式请求决策评分时用 main 保存的决策服务，节点启动参数可整组覆盖；不共用聊天配置。普通 `search` 仍是确定性的全词查询。参数、预算与外发边界见 [016](016-search-and-recall.md)。

**窗口与目标。** `rows` 和不带 `window` 的 `query` 只返回覆盖值。MCP 单个投影需要续页时传 `{"projection":"sys/timeline","window":{"kind":"page","limit":50}}`。返回 `snapshot`、`definition`、带键的 `rows` 与 `next`。下一页用相同条件，将非空 `next` 原样传给 `window.after`。游标定位行，不固定版本。多个窗口同根比较用 `read`。草稿预览每次都指定同一个 `draft`，修改后重读；订阅只支持 main。

**看命中前后。** 在需要的投影上调用 `query`，例如 `{"projection":"sys/timeline","window":{"kind":"around","anchor":{"$ref":"实体 UUID"},"before":2,"after":2}}`。前后按输出方向解释，结果包含锚点。一个实体占多行时，用目标行的完整 `key` 字符串作为 `anchor`。导入时间和原事件时间不同，回看事件要选按原时间排序的投影。

**核对出处。** 单条 `get` 传 `entity`。批量用 `{"entities":["A","B"],"expected_heads":{"A":["预览里的版本哈希"]}}`，将 A、B 换成实体 UUID，`expected_heads` 取自 [Recall](016-search-and-recall.md) 命中。每批 1～32 个 ID，回包不超过 1 MiB。`snapshot` 标明这一次读取的根，`results` 按请求顺序逐项返回：`ok` 的 `entity` 和单读形状相同；`missing` 表示缺失；`changed` 只带当前 `heads`，不附新正文；`error` 表示这一项读取失败。未列出预期版本的项直接读当前值。指定版本时比较完整的头集合，不依赖顺序。多次调用即使实体版本相符，投影和其他资料也可能已有变化。

HTTP 用 `POST /v1/read/entities`，请求体与批量 `get` 相同。读取草稿时，把 `draft` 写在请求体顶层。草稿批读与单读一样记录读取依赖。

**出错时保留原意。** 省略目标才读 main。空白草稿 ID（`invalid_query`）须改参数，草稿不存在（`draft_missing`）须重新选择。缺少投影、读取失败或接口不支持应各自说明；只有成功读到零行才可把这个窗口显示为空。不要换库、改读 main 或过滤另一页作为替代。

**两次审阅不能互换。** [006 §13.5](006-synap-runtime.md#135-批量写入draftbatch) 的 `batch` 是草稿内的一步。要发布人看过的版本，调用方须保存那次 `changeset` 的 `root`，将其作为 `expected_root` 交给 `apply`。`draft_changed` 要重新审阅，`applied: false` 也不算发布。当前 CLI 自取根只能防止取根后草稿又变，不能确认先前单独审过的版本。需要这项保证的脚本应走可显式传根的 HTTP 接口；CLI 要支持这种用法，也需允许调用者传入原审核根。

### 未保存的工作稿

还没正式保存的正文是**本机工作稿**，存在库卷的 `writings` 表里，按 `owner` 分开。它不产生块、不进任何树，不参加同步、导出、搜索或投影；main 的 `root`、`read`、`watch` 都看不到它。卷页加密，所以工作稿和收尾记录落盘时是密文。`owner` 只是同一个库里的分区名，不是权限检查：能调用这个接口的人可以写任意 `owner`。只有真正持有库的实现提供它：App HTTP（`POST /v1/writings`）与本地 FFI（`bridge_writing`）用同一份 JSON；MCP、内置 AI 和 `synap-node` 在线命令都不提供。失败走统一错误信封，HTTP 状态 409、错误码 `writing_conflict`，`details.reason` 是 `moved`、`settled`、`changed`、`deleted`、`heads`、`refused` 或 `context`。

* `{"op":"list","owner":...}` 返回 `{"writings":[{id,revision,opened_ms,updated_ms,body,target}]}`，只列还没收尾的，最近写的在前；过期的收尾记录会在列表时清掉。
* `{"op":"put","owner":...,"id":...,"expected":<上次版本，首次 0>,"body":...,"target"?:...}` 自动保存，返回 `{"revision"}`。`expected` 是写入方最后看到的版本；不符是 `moved`，并带实际 `revision`。正文和 `target` 都没变、`expected` 是本版或上一版的重发返回同一版本，不额外加一。收尾后不能再存：`expected` 等于收尾那一版时 `settled` 的 `details.receipt` 带当时回执（只有 `entity`、`head`）；其他版本 `receipt` 为空。客户端只能在自己提交过那一版时采用回执，不能把别版的回执安到这次保存上。
* `{"op":"discard","owner":...,"id":...,"expected":<版本>}` 放弃，`expected` 必填。还没收尾且版本不符是 `moved`，不会删掉别处后来存下的字；已经收尾的丢弃幂等成功。还没有记录时只允许 `expected: 0`，留下不含正文的墓碑，挡住晚到的第一次 `put`；非零是 `moved`（实际版本 0）。
* `{"op":"publish","owner":...,"id":...,"revision":<要提交的版本>,"write":...}` 正式保存，`write` 是 `{"kind":"create","schema":...,"args"?:...,"context"?:...}` 或 `{"kind":"edit","entity":...,"base":...}`，成功返回 `{"entity","head"}`。发布在同一个事务里把块写进 main 并把工作稿收尾成不含正文和 `target` 的收尾记录：要么两者都落盘，要么都不动。`revision` 必须等于当前版本，否则 `moved`；同一版重试返回同一份 `{"entity","head"}`，收尾在别的版本上或已经放弃时 `settled` 不回执。正文与记录当前内容相同不新增版本；`edit` 比较 `base` 那一版和现在的正文，别处只改标题、勾选等其他字段不妨碍保存；正文被改、记录删除、多头、记录不接受新正文或情景不能再收下时返回对应原因，工作稿和 main 都不动。
* 收尾记录保留 30 天后清理；未收尾的工作稿不过期。过期回执视为不存在，同一个 `id` 可以用 `expected: 0` 重新开始。

默认 `serve` 起两个 listener：`127.0.0.1:8790` 给 App，`127.0.0.1:8791` 给 AI。`--listen` / `--mcp-listen` 分别改它们；暴露到公网时分开授权。

### 导入 Markdown 对话

对已打开的库运行 `python3 -B scripts/import_chats.py <目录或文件>`（Python 3.10+）。默认连接本机 App 端口 `8790`，核对库路径是 `~/.local/share/synap/memory`；其他库用 `--port` 和 `--vault` 指定。目录只读第一层的 `.md` 文件。

默认在草稿中试装 [chat 插件](../evals/plugins/chat.lua)、导入、逐条核对后丢弃。`--stage` 保留有改动的草稿，供 MCP 阅读和确认；`--apply` 核对通过后直接发布。原文件不改。脚本会拒绝一些常见凭据格式，不能代替导入前的隐私检查。导入本身不调用模型。发布后，对话和库里的其他资料一样可以同步，也可能在显式开启[决策评分](016-search-and-recall.md)时送评。

支持以 `# 标题` 开头、以 `## 图标 User`、`## 图标 Assistant` 等二级标题区分角色的导出。标题与正文间空一行，发言间空一行再写 `---`，下一行紧接角色标题。用户发言开头粘贴的 JSON 对话导出单独存会话，`quoted_session` 指向它，后面的追问留在外层。只取可见发言、角色与已有的毫秒时间，不导入推理、调试和请求配置；保留原文件以核对导出格式和未导入的字段。

- 同一标题和开场白再次导入时，已有内容必须逐条吻合，只追加新发言。标题或开场白变化会视为不同会话。没有原始时间的发言不拿入库时间冒充原时间。
- 用 `chat/sessions` 列会话；MCP `recall` 传 `scope: {"projection":"chat/by_role","key":["user"]}` 只查用户发言。用 `get` 查命中的 `session`，在 `chat/transcript` 用会话引用作 `key` 前缀、消息引用作 `around` 锚点读上下文。`previous` 表示导出顺序，不等同于明确回复。
- 跨会话的接续由人指定：在新会话上调用 `chat/Session@1.set_continues_from`，传 `{"session":{"$ref":"旧会话 UUID"}}`。用 `chat/continuations` 按旧会话引用查下一段。引用过另一段话不等于接着它聊。

### 归档思源笔记本和 JSON 记录

```bash
synap-node ingest --data-dir ./data --from 笔记本.sy.zip --source diary --stage
synap-node ingest --data-dir ./data --from records.json --source catalog --id-field key --stage
```

`ingest` 给正在运行的本机节点送入外部资料，不是停机恢复明文备份的 `import`。`--data-dir` 只用于核对打开的库，`--url` 默认 `http://127.0.0.1:8790`，只接受回环 IP。命令不改源文件、不调用模型。它拦截一些常见凭据格式，不能代替隐私检查；发布后原件和其他资料一样可以同步。

- 不指定 `--id-field` 时读取思源 Spec 2 笔记本 ZIP，校验路径、文档和块 ID，保留父子关系。只收 `.sy` 文档，原文中的引用照留。图片、PDF、标注、笔记本配置和排序文件不入库，缺附件不影响导入。请保留原包。
- 指定 `--id-field key` 时读取 JSON 对象数组，例如 `[{"key":"a","score":5}]`。每个对象的 `key` 必须是非空、唯一的字符串，不能拿行号或相同正文猜身份。`raw` 是该对象的原始 JSON，不含外层数组，`path` 是它在数组里的位置。不会推断哪些字段是标题、正文或日期，也不会自动加入全文检索。
- `--source` 是你给一份来源起的稳定名字。重导沿用同名、同一 ID 规则，不同来源分开命名。[归档](../crates/synap-node/src/ingest/archive.lua)保留只读的 `raw`、字节校验 `sha256` 和结构化的 `tree`。后者受库的开放字段深度和数值范围限制，写入及回读失败不会发布。它不是完整文件备份。

默认在新草稿里安装缺少的插件、写入、回读核对，然后丢弃。`--stage` 保留有变更的草稿，返回 `draft` 和 `root`。用 `synap-node rows --draft <id> --projection archive/by_source --key '["diary"]'` 查看，`synap-node get <实体ID> --draft <id>` 读一版。`synap-node draft apply --id <id> --rebase false` 发布当前草稿，或 `synap-node draft discard --id <id>` 丢弃。导入时直接用 `--apply` 则只发布本次核对过的根，不重放到已变化的主库。

**重导不是同步。** 在同一来源、同一外部 ID 下比对所有已存版本。JSON 对象键序、空白和重新打包不影响判重；思源还忽略节点 `Properties.scroll`、`Properties.updated`，但保留收录时的原值。内容或直接父级改变会新建一版，`previous` 指向上一版，`edition` 是归档顺序，不推断原编辑先后。重导旧包不会回退，缺页不删除。`documents`、`editions`、`unchanged` 分别数首次收录、新版本和已见版本。在 `archive/by_source` 用 `["diary","思源文档ID"]` 作前缀列各版。

**解释可以晚装。** 思源默认附带[阅读与检索](../crates/synap-node/src/ingest/reading.lua)和[目录、日期、块引用](../crates/synap-node/src/ingest/index.lua)两个独立 Lua 插件。`--raw-only` 不自动安装它们，不停用库里已有的规则。之后可用 `plugin` 装上或替换，原件无需重导；再次 `ingest` 不覆盖同名插件。

- `get` 的 `siyuan/Reading@1` 提供 Markdown 阅读稿，`std/Searchable@1` 提供可见文字。MCP `recall` 传 `scope: {"projection":"siyuan/diaries","key":["diary"]}` 只查日期文档，改成 `archive/by_source` 查整本。两者包含历史版本。
- `siyuan/diaries` 优先取有效日期标题，其次取唯一日期标记。`date_conflict` 提示标记冲突；`siyuan/date_conflicts` 列与年月目录不符的日期，不改原件。`siyuan/children` 按来源和父文档 ID 查子文档。`siyuan/links` 按来源和原件引用查锚点，拿来源和锚点去 `siyuan/blocks` 找包含目标块的各版，找不到也保留引用。
