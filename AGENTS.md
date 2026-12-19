# Agent 记忆库

这个仓库的长期记忆跑在 Synap 自己的无头节点上：库在 `~/.local/share/synap/memory`，node 常驻 `127.0.0.1:8790`（App HTTP）与 `127.0.0.1:8791`（MCP）。记忆不是文档的替代品：仓库里的 `docs/`、`README.md`、`CONTRIBUTING.md` 是项目事实的来源，这里只放跨会话有用、从代码里读不出来的东西。

## 每次会话开始

这个库可以通过两条路访问，语义完全一样：

- **MCP（首选）**：`mcp__synap_describe`、`mcp__synap_query`、`mcp__synap_get`、`mcp__synap_construct`、`mcp__synap_call`、`mcp__synap_plugin`、`mcp__synap_draft`、`mcp__synap_status`。在 omp 里它们挂在 bash 里当普通命令用；`--help` 看参数。改动先在草稿做，操作顺序见 [006 §13.4](docs/006-synap-runtime.md#134-怎么用)；找能力用 [006 §12](docs/006-synap-runtime.md#12-对外几个通用工具加上自省)。
- **CLI（MCP 没连上、或在脚本里时）**：`synap-node` 是同一个 node 的 HTTP 客户端，行为和 MCP 一一对应。

MCP 配置在 `~/.omp/agent/mcp.json`（`http://127.0.0.1:8791/mcp`）。node 是 systemd user service `synap-memory`（`~/.config/systemd/user/synap-memory.service`，已 enable，Linger=yes，崩溃自动重启）；会话重启不需要再手动拉。node 没起来时 `mcp__synap_*` 会报 `ECONNREFUSED`，先 `systemctl --user start synap-memory`，再重试。改过 `mcp.json` 的端点后，已经在跑的 agent 会话要重开才会连新地址。

先确认节点活着，再按需读：

```bash
systemctl --user is-active synap-memory || systemctl --user start synap-memory

N=synap-node
U=http://127.0.0.1:8790
M=http://127.0.0.1:8791/mcp

$N rows --url $U --projection mem/recent --limit 20          # 最近发生了什么
$N rows --url $U --projection mem/by_kind --key '["fact"]'   # 稳定事实
$N rows --url $U --projection mem/open                       # 还开着的线
```

按项目挑：`--projection mem/by_subject --key '["synap-next"]'`。行里只有摘要；要全文就 `$N get --url $U <id>`。节点起不来时先看 `~/.local/share/synap/memory/vault.json` 是否存在，别去动别的数据目录。

要接着用户在「Synap 开发」里写的原文往下做，先在 `synap.workspace/pages` 找到该页，取 `entity`（不是页面 `id`）。把这个引用对象原样放进单元素数组，作为 `project/feed`、`project/open` 或 `project/decisions` 的 `key`。`mem/note@1` 的 `subject` 用 `synap-next` 就会自动收录；不要再把这些记忆逐条加入成员表。

## 一条记忆是什么

`mem/note` = 标题 + 正文 + 可选标签 + 可选勾选 + `kind` / `at_ms` / `subject`。`kind` 只有这几种语义：

| kind | 放什么 |
| --- | --- |
| `fact` | 稳定事实：环境、命令、架构、代码里能查到但值得省一次搜索的东西 |
| `decision` | 做过的选择与理由，尤其是"当时为什么不选另一条" |
| `pref` | 用户偏好与纠正（"别这样改"也算） |
| `log` | 这次会话做了什么，一段就够 |
| `friction` | 自用中不趁手、反直觉、试了多次才成功的地方。每条写清现象、期望、代价，用来驱动迭代 |
| `todo` | 还开着的线，做完勾掉 |
| `idea` | 不在主线上的灵感与产品设想，先收着，以后再挑；查用 `mem/by_kind ["idea"]` |

**摩擦一条一个实体，不要攒成一段。** 当场建一条 `mem/note`：`kind=friction`，标题写现象一句话，正文写现象 / 期望 / 代价（带命令或报错原文），`tags` 放模块名。构造函数会给 `friction` 自动挂上未完成的勾选；解决后用 `std/Checkable@1 / set_done` 勾掉，`mem/open` 就是"还没消失的使用体验"总账。`01a22187-0c9c-7342-b19d-8dc8958eeecc` 是第一次自用的汇总（10 条），留作对照，新的按条记。

## 开发时怎么用

这个库同时是开发记忆，但**不复刻 `docs/`**：文档与代码是规格和实现的权威，记忆只放跨会话有用、从代码读不出来的东西。

| 场景 | 记成 |
| --- | --- |
| 做了一个选择、否了一条路 | `decision`，写理由，尤其"当时为什么不选另一条" |
| 自用卡住、多试一次、反直觉 | `friction`，一条一实体，勾掉即修好 |
| 还开着的线、下一步 | `todo`；`mem/open` 就是当前待办 |
| 每会话做了什么 | `log`，一段，含下一步 |
| 环境、命令、坑 | `fact` |
| 用户的偏好或纠正 | `pref` |

不写：docs 已有的规格、代码能直接读出的实现、密钥令牌、会过期的短期状态。判断标准：下次会话没有它，会不会多花一次搜索或多犯一次同样的错。

写之前先搜一遍 `mem/recent` / `mem/by_kind`，同一条事实更新旧条目（`set_body`、`set_title`、`set_tags`），别重复写。正文写具体：文件路径、命令、符号名。

## 写

```bash
$N create --url $U --schema mem/note@1 --args '{
  "kind": "fact",
  "subject": "synap-next",
  "title": "一句话结论",
  "text": "细节与出处",
  "tags": ["build"]
}'
```

- `construct` 只收当前 Schema 的 `construct.args` 里声明的参数；写入前看目标库（或目标草稿）的 `describe`，不要把实体的存储字段当成构造参数。
- `at_ms` 由写入时钟注入，调用方不填；`todo` 与 `friction` 会自动带上未完成的勾选，其他 kind 没有勾选，也不能事后补挂。
- `subject` 是粗粒度主题：`synap-next`、`agent-memory`，或别的项目名。
- 改记忆：`$N call --url $U <id> --trait std/Titled@1 --method set_title --args '{"title":"…"}'`，正文用 `std/HasText@1 / set_body`，标签用 `std/Tagged@1 / set_tags`，主题用 `mem/Recall@1 / set_subject`。

## 插件与备份

记忆插件源码在库目录的 `plugins/mem.lua`（`mem/Recall@1`、`mem/note`、投影 `mem/recent`、`mem/by_kind`、`mem/by_subject`、`mem/open`）。仓库副本是 `evals/plugins/mem.lua`，改一处就同步另一处。定义不能捕获文件顶层的 `local`，辅助函数写在被注册的函数里面。

正在跑的二进制已经认识这份源码时，编辑后先在草稿里试装，看变更集，再应用。`--install` 自己开草稿、装上、应用；失败则 main 不变，不会重开库：

```bash
$N plugin --url $U --file ~/.local/share/synap/memory/plugins/mem.lua
$N plugin --url $U --file ~/.local/share/synap/memory/plugins/mem.lua --install
```

写插件前先 `$N describe --url $U`。不落盘的试跑是 `plugin --file <src>` 不加 `--install`，或者 `POST /v1/plugins {"source": "...", "install": false}`。返回的是草稿变更集：`steps[].migration` 里是升了多少、哪些失败（附原始记录）。`plugins/` 是收件箱，开库时每个文件走同一条路；装不上就记在 `describe.issues` 里，已生效的定义不动。

自己开草稿时：

```bash
$N draft --url $U open
$N create --url $U --draft <id> --schema mem/note@1 --args '{"title":"…","text":"…","kind":"fact"}'
$N draft --url $U changeset --id <id>
$N draft --url $U apply --id <id>
```

- 需要新语法的插件不要先放进 `plugins/` 再拿旧二进制去开：旧引擎会用旧语义跑它，或者直接拒绝。
- `describe` 的 `plugins[].versions` 给出每个版本的 `current` / `entities` / `deprecated`。迁移失败的实体留在旧版本，当前 `get` 读不出旧字段，看变更集里的 `migration.failed`。
- 投影重建没跑完时读到空列表，先看 `describe.issues`。
- 验收：`status` 打出 main 的根哈希（没有 `tip`）、`describe` 的 issues、`mem/recent` 行数。

## 开发期切库

引擎有不兼容改动时，旧进程读不回新块。原型期不做库格式迁移：用正在跑的二进制把库导出成明文，装上工作区里的二进制，再导入一个空库（006 §6.7）。这条路写在 `scripts/memory-cutover.sh`，从仓库根目录跑：

```bash
./scripts/memory-cutover.sh
```

装了 `just` 时同一条配方是 `just memory-cutover`。这台机器当前没有 `just`。

脚本自己停 `synap-memory`。它先把每条记忆的字段存下来，再把当前库和当前 `synap-node` 复制到 `~/.local/share/synap/snapshots/<时间>/`。导出打在副本上，不打开正在使用的目录。然后 `cargo install` 工作区的 `crates/synap-node`，建空库，放上导出的插件（不放 `std.lua`，标准库在二进制里），`import --draft` 看变更集通过后才写入 main。空库先在 `127.0.0.1:8792` 上对实体数和字段（MCP 在 `8793`，避免和正式端口撞），对上了才换到 `~/.local/share/synap/memory` 并拉起服务。`status` 核对的是根哈希，不是到达序号。

换目录之前失败，脚本把旧二进制放回去，重新打开原来的库。换上去的前一份库留在同一次快照的 `vault-previous`，不自动删。快照里的明文目录可以给人读、给 git 比较。日常只改插件时不要走这条，用上面的热装。

## 已知限制

- 已知词用 `mcp__synap_search`，探索原文用 `mcp__synap_recall`（默认本地）。只查导入笔记用 `scope: {"projection":"legacy/notes"}`。显式开启 `decision` 会向配置的服务发送问题和候选；只评已看过的片段要带 `reviewed`，见 [016](docs/016-search-and-recall.md)。
- `rows` 和普通 `query` 每次最多 1000 行。新版 MCP 的 `query.window` 支持续页和围绕锚点读前后文，`get.entities` 可批读并核对版本，见 [008](docs/008-synap-node.md)。先从工具的 `--help` 确认当前节点支持哪些参数。
- 没有合并与冲突中心：多 Head 时读取取 Hlc 最新并记 issue；多端同步未启用。
- 库内数据静态加密（embedded key），但记忆是明文语义——别往里写密钥、令牌、密码。

## 什么时候更新这份文件

记忆协议本身变了（新 schema、新投影、换端口、换库路径）就改这里；它是下一次会话的入口，比任何一次对话都活得久。
