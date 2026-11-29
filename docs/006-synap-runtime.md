# 006 synap-runtime：类型系统与计算语义

`runtime` 负责把 `store` 里内核看不懂的字节，变成有类型、有能力、可查询的对象世界。概念出处见 [001 哲学](001-philosophy.md)，数据结构见 [004 synap-core](004-synap-core.md)，字节读写见 [005 store 字节层](005-synap-store.md)。

本文的设计取向一句话概括：**类型系统学编程语言，合并语义学 CRDT，演化学数据库迁移。** 编程语言只解决了第一件事；持久化、多端并发的数据还要面对语言从不需要面对的三件事——实例比代码活得久、同一对象被并发修改、两台设备跑着不同版本的代码。

还有一个贯穿全文的前提：**这些定义多半由 AI 来写。** 所以原语要少、靠组合，作者写的永远是"针对一条记录的纯函数"，遍历、增量、合并、缓存这些复杂性由 runtime 隐藏。

---

## 0. 概念总览

```
L4 视图        View<bound>  ·  视图实例（本身是实体）          ← 宿主侧，见 007
L3 投影        公共投影只吃 Trait  ·  私有投影可吃 Schema
L2 领域 Schema todo / note / ledger …  = 组件组合 + 少量自有字段
L1 标准组件    Title  Text  Check  Time  Tags  Children …（字段 + 合并 + 实现 + 构造）
L0 内核        Block · Entity · Projection · ref 值类型 · 实现表
```

每层只依赖下层，每层都可以跳过：可以不用组件、直接在 L0 上手写 Schema；可以不写视图，靠通用视图兜底。

| 概念 | 回答的问题 | 语言类比 | 存在哪 |
| --- | --- | --- | --- |
| **Schema（结构）** | 这东西长什么样、怎么改 | `struct` + 私有方法 | Lua，进库同步 |
| **Component（组件）** | 可复用的结构片段 | 被嵌入的 `struct`（Go embedding / Kotlin `by`） | Lua，进库同步 |
| **Trait（能力）** | 它能被当成什么用 | `trait` 定义 | 进库同步 |
| **Impl（实现）** | 这个结构怎么满足这个能力 | `impl Trait for Struct` | Lua，进库同步 |
| **Projection（投影）** | 从池子里算出什么 | 迭代器链（在 Delta 上执行） | 有序 B-Tree 索引 |
| **View（视图）** | 一组行怎么画 | 带 trait bound 的泛型函数 | Dart，纯本地 |

**插件不是概念层，而是分发单位。** 一个插件包可以装任意组合：一个 Schema 加几条 Impl、一个只发 Trait 定义的标准库包、一组组件、一组视图。数据侧插件（Schema / 组件 / Trait / Impl / 投影定义）是 Lua，进库同步；视图插件是 Dart，纯本地。

插件也不是版本单位。进库的是一条条定义，每条有自己的版本；一个 Lua 文件只是把几条定义一起带进来的安装包，下一次安装可以只带变了的那一条（§6.1）。插件这个名字剩下的含义是命名空间：`vilinko.todo/*` 归谁，谁才能更新它。

**明确不做的：继承、类型转换。** 继承加持久化数据是"脆弱基类"的放大版——基类一改，所有历史数据跟着出事。类型转换见 §7。

---

## 1. Schema：名义身份与版本分离

* **`SchemaId`**：稳定的名义身份，如 `vilinko.todo/item`，跨版本不变。投影、视图、实现表都只认它。
* **大版本号**：由作者声明，写作 `vilinko.todo/item@1`。拆字段、改含义这类不兼容的变化要升大版本；别的插件依赖这个 Schema 时，锁定的是大版本。号码由作者定，兼不兼容由 runtime 判（§6.1）。
* **`SchemaVersion`**：具体实现 = 这条 Schema 定义的内容哈希。同一个大版本里的每一次兼容修改都是一个新的 `SchemaVersion`，不需要人起名字。

每个 Block 头部记录 `SchemaId` 与 `SchemaVersion`（见 004）。

**一个实体的 `SchemaId` 终身不变。** 创世块定下，此后所有块必须一致，`store` 落盘时即校验。这条约束直接消灭了"跨 Schema 分叉"这一整类边界情况。`SchemaVersion` 则会随插件升级而变，怎么变见 §6。

---

## 2. Trait：能力契约

```lua
trait "std/Checkable@1" {
  read  = { done = "bool" },
  write = { set_done = { args = { done = "bool" } } },
  doc   = "可完成的事项",
}
```

一条 Trait 定义包含三部分：**读取形状**（extract 产出的规范化值）、**写入方法**（带签名的动作）、**文档**。

* `TraitId@major` 版本化；同一个大版本里只允许向后兼容的修改（加可选字段、加方法），runtime 会校验（§6.1）。
* Trait 定义本身也作为 Block 入库同步。
* 标准库 Trait 在 `std/` 命名空间；领域 Trait 先放插件自己的命名空间，**有两个以上插件需要共享时再提进 std**——标准词汇表要小、稳、慢，这是从 `embedded-hal` 学的节奏。

---

## 3. Impl：显式声明，名义匹配

```lua
impl "std/Checkable@1" for "vilinko.todo/item" {
  extract  = function(s) return { done = s.status == "done" } end,
  set_done = function(s, a) s.status = a.done and "done" or "open"; return s end,
}
```

* **不做结构匹配**（不学 Go interface）。内核只认 `(TraitId, SchemaId) → Impl` 这张**实现表**，从不猜一个结构"长得像"某个 Trait。
* **任何插件都能给别人的 Schema 写 Impl（学 Kotlin 扩展）：** 官方待办没有实现"可计入周报"，你的周报插件可以替它实现，不需要原作者配合。代价是插件之间出现了依赖，所以扩展 Impl 必须锁定它依赖的版本，写作 `impl "me.report/Reportable@1" for "vilinko.todo/item@1"`：它读的是对方 `@1` 的结构，对方升到 `@2` 时，runtime 能明确知道这条 Impl 需要更新（§6.4）。
* **同一对 `(Trait, Schema)` 出现多个 Impl 时：** Schema 所属插件写的优先；剩下的由用户选一个，选择结果存成一条 `sys/` 数据。Rust 用孤儿规则在编译期杜绝重复，是因为它要在全世界的代码之间保持一致；这里是一个人的库，用户本人就是最终裁决者，不值得为这种少见的情况立一条全局规则。
* **静态声明，实例动态成员：** 实现表是静态的（Schema "可能"具备某能力）；某个具体实体此刻是否具备，由 `extract` 返回值决定，返回 `nil` 即"当前不具备"。成员资格变化就是普通的 Delta（进入 `+1`，离开 `-1`），不需要新原语。

---

## 4. Component：组合与委托

### 组件

```lua
component "std/Text@1" {
  fields    = { body = "text" },
  merge     = "text-3way",
  impl      = { "std/HasText@1" },
  construct = function(args) return { body = args.text or "" } end,
  upgrade   = { },                     -- 迁移，跟着组件走
}
```

组件 = **字段 + 合并策略 + Trait 实现 + 构造 + 升级**。组件**只能被组合进 Schema**，不能单独成为实体——实体和组件两个概念不重叠。

### Schema 由组件拼成，能力委托获得

```lua
schema "vilinko.todo/item" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
    due   = "std/Time@1?",               -- ? = 可选组件
    note  = "std/Text@1?",
  },
  fields  = { priority = "u8" },         -- 自有字段
  merge   = { priority = "lww" },
}
```

`todo/item` 一行 impl 不写，自动获得 `Titled`、`Checkable`、`Temporal`、`HasText`。

委托规则：

1. **委托是名义的、显式的**：只有写进 `compose` 的组件才委托，不按字段名猜。
2. **同一 Trait 被两个组件实现时必须消歧**：`delegate "std/HasText@1" = "note"`，或手写 Impl 覆盖，否则加载报错。
3. **Schema 手写的 Impl 优先于组件委托**，作为逃生口。
4. **不用组件也合法**：纯手写 Lua Schema 永远可以，组合只是加速手段。

### 可选组件：实例能力随时间生长

```lua
schema "vilinko.note/page" {
  compose = { title = "std/Title@1", body = "std/Text@1", check = "std/Check@1?" },
}
```

给某条笔记"标记为待办"，只是一次普通写入——往实例里添上 `check` 组件。`SchemaId` 不变、`EntityId` 不变、所有引用不受影响；它以 `+1` 进入所有 Checkable 投影，去掉组件时 `-1` 离开。能挂哪些组件由 Schema 作者用代码声明，用户只是在声明过的形态之间选择。

### 扩展组件：给别人的类型挂数据

可选组件只能由 Schema 作者预先声明。但你常常想给不属于自己的类型加点东西，比如给官方待办加一个"预计耗时"。扩展 Impl（§3）只能根据对方已有的数据计算，存不下新数据，所以还需要扩展组件：

```lua
extend "vilinko.todo/item@1" {
  estimate = "me.plan/Estimate@1?",      -- 扩展组件一律可选
}
```

* **存在实体自己身上：** payload 本来就按组件分区，扩展组件只是多出来的一个分区，字段、合并、Impl 都归扩展插件。原 Schema 不知道它存在，`SchemaId` 不变。
* **原插件写入时原样带上：** 分区的解码与合并在 Rust 侧完成，原插件的写方法只改自己的分区，认不出的分区由 runtime 原样搬进新块。
* **扩展插件不在了：** 数据不丢，处于休眠状态，通用视图仍能显示原始字段；插件回来后自动恢复。

### 内嵌组件 vs 引用实体

只问一个问题：**它需要独立身份吗？**（被别处引用、单独移动、被单独并发编辑）需要 → 独立实体，用 `ref` 组合（§8）；不需要 → 组件。

| 需求 | 机制 |
| --- | --- |
| 这条笔记顺便要能勾选 | 可选组件 |
| 给官方待办加"预计耗时" | 扩展组件 |
| 笔记里有一条独立的待办 | 引用组合：嵌入一个 todo 实体 |
| 日记里记一笔账 | 引用组合：嵌入一个 ledger 实体 |

### 组合由 runtime 原生完成

`compose` 是声明式清单。payload 按组件分区的规范化结构编码，**解码、合并、extract 的委托都在 Rust 侧完成**；Lua 只承担组件与 Schema 自己那一点逻辑。这样 Lua 的面很小，iOS 上只能解释执行时的性能压力也随之下降。

---

## 5. 合并：分叉收敛按组件委托

多端离线并发会让一个实体出现多个 Head。v1 不再要求每个插件手写 `resolve`：

```
merge(todo 的 N 个 Head)
  = { title:    Title.merge(…)    -- lww（按 Hlc）
      check:    Check.merge(…)    -- lww
      note:     Text.merge(…)     -- 三方文本合并，失败则产出 Conflict
      priority: lww }
```

* **内置合并策略：** `lww`、`set`（并集，如标签）、`text-3way`（以最近公共祖先为基）、`seq`（有序列表，如子节点顺序）。组件也可以提供 Lua 自定义 `merge`。
* **可选组件的增删** 按"存在性"做 lww。
* **合并失败才产生冲突，而且精确到字段路径**：`ConflictRecord { participants: [这个实体], path: "note.body", … }`，而不是"整个实体冲突了"。
* **删改冲突：** Tombstone 与编辑并发时，默认产生冲突交给人决定；Schema 可声明 `on_delete_conflict = "keep" | "delete"` 自动处理。
* **合并是读时计算的确定性结果**，不自动落块；用户下一次写入（或在冲突中心确认）时，新块 `parents` 指向全部 Head，分叉闭合。
* **跨实体约束**（如引用成环）由独立校验投影检出，记为带多个 `participants` 的 `ConflictRecord`。

---

## 6. 演化：版本也是被引用的东西

插件会一直变：作者调整结构，AI 给你的类型加字段，官方待办发了新版本，你的扩展又依赖着官方待办。演化要同时守住三件事：数据不丢；引擎不必永远背着所有旧版本；几台设备各自升级，不会因此制造混乱。

整节只靠一条原则：

> **版本也是被引用的东西。还有人引用就保留，没人引用就回收。**

这和投影的 GC（§10.5）是同一套逻辑：投影靠 `watch` 保活，旧版本靠仍停在它上面的实体保活。

### 6.1 版本落在每条定义上

被引用的从来不是“一个插件”。`compose` 里写的是 `std/Title@1`，扩展 Impl 锁的是 `vilinko.todo/item@1`，实体的 payload 按组件分区、每个分区带自己的定义版本。所以版本的单位是一条定义：Schema、组件、Trait、Impl、投影各自进库，各自有版本。

如果版本落在整个插件上，改一个投影，插件版本就变了，所有实体名义上都要升一次级，所有投影都要换命名空间。版本落在定义上，变的只是那一条：实体只在自己的 Schema 变了时迁移，投影只在它依赖的定义变了时重建（§10.5）。AI 改东西也一样，只想改一个 Schema 时，提交的文件里就只有这个 Schema 和受它影响的 Impl，别的定义动不到，也就改不坏：

```lua
-- 一次增量安装：只带要变的定义
schema "me.course/grade@2" {
  compose = { title = "std/Title@1" },
  fields  = { score = "float", credits = "float", term = "text" },
  upgrade = function(r) r.term = "unknown"; return r end,
}
impl("me.course/Graded@1", "me.course/grade@2", {
  extract = function(r) return { score = r.score } end,
})
```

版本因此分成两种：

| | 是什么 | 谁来定 |
| --- | --- | --- |
| **修订** | 定义内容的哈希。Impl、投影没有接口可言，改了就是新修订；Schema、组件、Trait 的兼容修改（加可选字段、改文档、改函数体）也只是新修订 | 自动，没有号码 |
| **大版本** | 名字的一部分，`@1`、`@2`，别人引用它 | 作者声明，runtime 校验 |

大版本不交给 runtime 自动加一。号码要在分享时有意义：两个人各自在本地改同一个定义，机器会各自分配一个 `@2`，同一个名字就指向了两样东西。所以号码由命名空间的主人定，runtime 只负责不让它撒谎：删字段、改类型、加必填字段、删 Trait 方法这类改动，它能机械地判出不兼容，作者还写着 `@1` 就拒绝安装，并提示“这是不兼容的改动：改成 `@2` 并写 `upgrade`”。自己用的时候，AI 照着提示改号码，和自动加一几乎没有差别；分享的时候，号码是作者的承诺，runtime 保证承诺属实。

依赖照旧一律写明大版本：用 Trait 写 `std/Checkable@1`，扩展别人的 Schema 写 `vilinko.todo/item@1`。具体用的是哪个修订，记在每个块上，不需要另一份锁文件。依赖是显式的，runtime 就能画出完整的依赖图，改一条定义之前就知道哪些扩展、投影、视图会受影响。

拆成定义以后，还有三件事要守住：

* **安装是原子的一组。** Schema 升到 `@2`，引用它的 Impl 通常也得跟着改。一次安装是一组定义的变更集（§10.7），校验的是装完以后的整体，过了才一起生效。
* **定义之间不共享 Lua 局部变量。** 每条定义要能单独存、单独加载，文件顶层的 `local helper = ...` 不能被几条定义共用。v1 先不允许，AI 复制一个小函数几乎没有代价；真有需要，再加一种可被引用、有版本的 `lib` 定义。
* **文件只是视图。** 存储按定义，明文导出（§6.7）时按命名空间把定义拼回一个可读的文件；导入时拆开，和已装的逐条比较，只写变了的那几条。

命名空间则接下了插件剩下的职责：归属（谁能更新 `me.course/*`）、信任与签名都挂在它上面。一个可分享的“包版本”，比如“me.course 2025.11”，只是一份定义哈希清单的标签，人可以说“装这个版本”，引擎并不依赖它。

### 6.2 升级：所有实体一起迁移

新版本激活后（引擎打开、`plugin --install` 重开时），runtime 扫描全部实体，把每个还停在旧 `SchemaVersion` 上的实体升到当前版本，不在新旧之间长期并行：

* **升级函数是纯函数**：Schema 写 `upgrade(record)`，组件写 `upgrade(fields)`（先跑组件，再跑 Schema）。没有 `ctx.now`，同一份输入必须得到同一份输出。
* **纯加法也会落块**：v1 对每个实体写一个只换 `schema_version`、payload 不变的迁移块。文档原来的写法是"只加东西什么都不用写"，这里换成"总是落块"，换取版本计数与弃用状态一次收敛；以后可以按需优化成不落块。
* **先试运行：** `plugin` 的检查（`synap-node plugin --file …` 不带 `--install`）会用候选定义把旧 payload 全升一遍，报告 `would_migrate` 与失败列表，不落块。
* **迁移失败的实体**（`upgrade` 报错或返回 `nil`）留在旧版本，报告里带 entity 与原因，并记一条 `Issue`。新版 `get` 目前读不了它的旧字段——§6.6 要求的"退回原始字段展示"还没实现，这是已知缺口。
* **多 Head 的实体不迁移**：合并还没落地，报告里记为失败，等分叉闭合后下次打开自动重试。

### 6.3 迁移块是确定性的

手机和电脑各自迁移同一条待办，如果写出两个不同的块，就会凭空制造一次分叉。所以**迁移块的内容只由父块和新版本决定**，`hlc` 取父块中最大的一个，不读本机时钟（见 004）。两台设备的迁移结果哈希相同，同步时自然去重。

前提是两端用的是**同一个 `SchemaVersion`**。版本是定义内容的哈希（§6.1），所以两端各自独立安装同一份源码，得到的也是同一个版本，迁移块照样相同。现在的实现还以插件源码块为版本，块带着自己的 `hlc` 与 `EntityId`，独立安装会得到不同的版本、写出不同的迁移块，只能按普通并发留给 §5 的合并；换成定义哈希后，这个前提自动成立。

这还顺带保证了一件事：迁移块的时间戳不会比它的父块新，所以并发的真实修改在 lww 合并中总是胜过迁移。

离线设备在旧版本上做的修改照常形成分叉：先用新版本的迁移链把它提升上来，再走 §5 的合并。

### 6.4 依赖者跟不上时

实体**总是全部迁移**，从不因为有人依赖旧版本而停留在旧版本上。停在旧版本的实体，只能读到一份越来越旧的快照，这比直接报错还糟。依赖者分三种情况：

| 升级类型 | 依赖它的东西 | 结果 |
| --- | --- | --- |
| 兼容修订 | 锁定 `@1` 的依赖自动满足 | 无影响 |
| 大版本，依赖的是 Trait | 新版本继续实现 `Checkable@1` 即可（一个 Schema 可以同时实现同一 Trait 的多个大版本） | 无影响 |
| 大版本，依赖的是 Schema 本身（扩展 Impl、扩展组件） | 新结构不再满足 `@1` | 该扩展暂停生效，数据休眠不丢，"需要更新"进入待处理 |

公共投影与视图只认 Trait，所以它们落在第二行；会被大版本升级影响到的，只有直接扩展这个 Schema 的插件。

### 6.5 回收是卸载，不是删除

每个 `SchemaVersion` 上还有多少实体的当前 Head，由 `describe` 的 `plugins[].versions` 给出：

| 字段 | 含义 |
| --- | --- |
| `current` | 这个版本是否是插件当前版本 |
| `entities` | 还停在这个版本上的实体数 |
| `deprecated` | 不是当前版本、但还有实体引用它：保留，只读，新数据不会再写进来 |

实体迁走后 `entities` 归零，这个版本就只剩归档块，运行时不加载它（引擎本来就只加载每个插件的最新源码）。这是"弃用 → 卸载"的实际含义。

**物理删除不在 v1。** 块不可变，还要参与同步与历史回看；"删掉弃用数据"只能是一次普通写入（Tombstone），块本身不回收。真正的存储回收要等 Pruning（005 §4），它需要 `payload_hash` 承诺与因果稳定窗口，v1 不做。迁移失败、长期停在被弃用版本上的实体，会一直在 `plugins[].versions` 里显示 `deprecated`，直到 `upgrade` 修好、下次打开重试成功。

### 6.6 新版本在本机未受信时

另一台设备已经迁移，迁移块同步到了这台还不信任新版本的设备上。这时这些实体只读展示原始字段，不允许写入，避免用旧代码覆盖新数据。插件块与数据走同一条同步通道，通常会一起到达，所以这种情况只是短暂的。

### 6.7 另一条路：导出成明文，改完再导入

结构大改时，写迁移函数有时比直接改数据还麻烦。这时可以把插件和数据一起导出成明文，交给 agent 批量修改，再导回来：

```
vault-export/
  plugins/me.course/grade.lua
  me.course/grade/0193a…f2.md
```

```markdown
---
id: 0193a…f2
schema: me.course/grade@1
title: 高等数学
score: 58
credits: 4
tags: [必修]
me.plan/Estimate: { minutes: 30 }   # 扩展组件、休眠的组件照样导出
---
正文（std/Text）
```

一个实体一个文件：frontmatter 放组件，正文放文本，人能读，git 能比较，agent 用文本工具就能批量处理。CSV 只适合平铺的字段，所以只作为分析用的导出（连同 SQLite / DuckDB）。

关键在于**导入按差异写入，不清空重来**。导出保留了 `EntityId`，导入时逐个实体比较：没变的不写，改了的在当前 Head 后面接一个新块，新出现的新建，被删掉的写 Tombstone。历史不丢，引用不断，离线设备上的修改照常按 §5 合并；整批导入就是一次普通的批量写入，可以整批撤销。一条测试守住它：**导出后原样导入，不写任何块。**

这条路是所有人的逃生口和编辑界面：原型期引擎有破坏性修改时靠它，AI 大改插件时可以用它，想离开 Synap 时也靠它。但它不替代 §6.2 的自动迁移，普通用户升级不应该需要一个 agent。

---

## 7. 构造，以及为什么不做类型转换

### 构造是一个普通函数

构造分两种，Schema 作者选一种：

**没有 `construct`：自动组合。** 运行时逐个调用必需组件的 `construct`（组件读自己的参数名），Schema 自有字段取同名参数。适合没有派生字段、没有可选形态的简单结构；参数面是宽松的，组件读什么名字，调用方就传什么。

**有 `construct`：显式构造函数。** 必须同时声明 `args`，它是唯一的输入面——未知参数、缺必填、类型不对，都在进 Lua 之前拒绝；函数返回一条完整的平坦记录，运行时再检查必需组件与必填字段是否齐全。派生字段与可选组件的存在只由这个函数决定，调用方写不到：

```lua
schema "mem/note" {
  compose = { title = "std/Title@1", body = "std/Text@1", check = "std/Check@1?" },
  fields  = { kind = "text", at_ms = "i64" },
  args    = { title = "text", text = "text", kind = "text?" },
  construct = function(args, ctx)
    local kind = args.kind or "fact"
    local record = { title = args.title, body = args.text, kind = kind,
                     at_ms = ctx.now.physical_ms }
    if kind == "todo" then record.done = false end
    return record
  end,
}
```

`ctx.now` 是这次写入的 `Hlc`，只在写路径存在：`construct` 与 Trait 写方法拿得到，`extract` / `merge` / `upgrade` / 投影闭包拿不到——读路径必须对同一份数据给出同一个结果。沙箱仍然没有 `os`，墙钟不是插件能读的全局。

两条兼容规则：

* 归档的旧插件块（只有 `construct`、没有 `args`）仍能加载，历史数据因此永远读得出来；但用它们构造新实体会被明确拒绝。
* `std/Construct@1` 仍是构造契约的名字；显式构造函数的参数声明就是它的写方法参数。

### 不做类型转换

一个实体是什么类型，从创世起就定了。需要"变成另一种东西"的场景只有两类：

1. **查询与组合（绝大多数情况）：** 原样保留，靠 Trait 投影聚合，靠 `ref` 嵌入。一条笔记不需要"变成"待办才能出现在待办列表里——给它挂上可选的 `check` 组件，或者在它里面嵌一条 todo。
2. **用户明确要求时：** 就是一次普通的"基于此新建"。宿主用源实体的 Trait 值预填目标 Schema 的 `Construct` 参数，新实体带一个指回源实体的 `ref`，**源实体不动**。这是 UI 层的便利，内核不需要 `From<T>`、原地换类型或任何专门机制。

---

## 8. 引用：内核认得的唯一"关系"

`CanonicalValue` 有一个内核认识的值类型：`ref(EntityId)`（及 `[ref]`）。任何 Trait 的读取形状里都可以出现它。

* **反向链接是内核常驻投影 `sys/backlinks`**：对所有 Trait 输出中的 `ref` 字段统一展开建索引，不需要任何插件配合。
* **嵌入、图谱、"被谁引用"面板** 都建立在这一条之上。
* 引用指向的实体被删除时，`ref` 仍然成立（指向一个 Tombstone），由视图决定如何展示。

这是内核破例认识的唯一一点"语义"：它不知道待办是什么，但知道"这个值指向另一个实体"。

---

## 9. 标准库 v1

类型系统给出了词法，标准库给出第一批词汇。它要小、稳、慢，v1 只发这些：

| 组件 | 字段 | 合并 | 提供的 Trait |
| --- | --- | --- | --- |
| `std/Title` | `title: string` | lww | `std/Titled` |
| `std/Text` | `body: text` | text-3way | `std/HasText` |
| `std/Check` | `done: bool, done_at: hlc?` | lww | `std/Checkable` |
| `std/Time` | `at: time?, due: time?` | lww | `std/Temporal` |
| `std/Tags` | `tags: [string]` | set | `std/Tagged` |
| `std/Children` | `children: [ref]` | seq | `std/Tree` |
| `std/Members` | `members: [ref]` | set | `std/Context` |
| `std/Attention` | `reason: string, since: hlc, due: time?` | lww | `std/Attention` |

另有两个不由组件提供、而由 Schema 直接实现的 Trait：

* **`std/Construct`**：构造契约（§7）。
* **`std/Capturable`**：统一入口的识别契约。它挂在 Schema 上而不是实例上——`capture(text) → { confidence, args }?`，返回 `nil` 表示“这段话不归我”。宿主把一段输入交给所有实现者，按置信度给出建议，用户确认后以 `args` 走 `Construct`。纯函数、确定性，不依赖 AI；接了 AI 时，AI 只是另一个给出 `args` 的来源。

以及一个随标准库发布的 Schema：

* **`std/context`（情景）** = `Title + Text + Time? + Members`。成员关系存在情景一侧，所以任何 Schema 的实体都能加入任何情景，被加入方零改动；“它属于哪些情景”由 `sys/backlinks` 反查。推断出的候选成员只是一条投影，用户确认后才写进 `members`。产品含义见 003 第四节。

`Amount` 这类领域能力先在插件命名空间里长，等真有第二个插件要用再提进来。

拿几个场景验算这套词汇够不够：

* **思维导图不是数据类型**，是 bound 为 `Tree + HasText` 的视图；大纲笔记同样满足，于是同一棵树能在导图和大纲之间切换视角。它的数据怎么算出来，见 §10 末尾。
* **“待处理”入口**：一条以 `std/Attention` 为源的公共投影。记账的“待核实”、学习的“待复习”各自用可选的 `Attention` 组件声明，宿主不认识其中任何一个。
* **日本旅行**：一个 `std/context`，成员里有待办、`ledger/entry`、日记。情景页的时间线按成员的 `Temporal` 排开；“本次花费”是记账插件对这组成员给出的摘要。
* **“今天”聚合页**：只认 `Temporal`，不认识任何 Schema；新类型只要实现 `Temporal` 就自动出现。

后三条都落在“投影”上——词汇有了，接下来是怎么在这些词汇上做计算。

---

## 10. Projection：在 Trait 之上计算

查询、索引、缓存在这里是同一件事，统称投影。设计它时要同时满足三个要求，它们通常互相打架：

1. **好写**——作者多半是 AI，写法得是它最熟悉的样子；
2. **更新便宜**——数据一直在变（编辑、同步），改一条不能重算一万条；
3. **读得快**——手机上滚动列表、展开导图要丝滑。

下面每一小节回答其中一个。

### 10.1 写法：像迭代器链，在 Delta 上执行

```lua
projection "todo/open_by_due" {
  from("std/Checkable@1")
    :filter(function(t) return not t.Checkable.done end)
    :map(function(t) return { t.Temporal and t.Temporal.due or MAX, t.Titled.title },
                            { title = t.Titled.title } end)
    :index()
}
```

写起来就是 Rust 的 iterator adapter 或 LINQ，但 runtime **不是在整个集合上跑它，而是在 Delta 上跑它**：一条待办变了，只有这一条的新旧值流过 `filter` 和 `map`，得出 `-1/+1`。

这一切只依赖一条约束：

> **传给算子的闭包只看一条记录。** 可以遍历这条记录自己的字段（比如它的 `children` 列表），可以用 `get` 读它引用的实体，但不能自己去遍历集合。

满足这条约束，增量就是自动的，作者不需要知道"增量"这个词。反过来，`for t in all(...) do ... end; table.sort(...)` 这种自由迭代 runtime 看不懂，只能整段重算，所以不提供。

### 10.2 算子集

| 算子 | 状态 | 说明 |
| --- | --- | --- |
| `from(Trait)` | — | 数据源：当前具备该能力的实体的 Delta |
| `filter` / `map` / `flat_map` | 无 | 逐条处理 |
| `get(ref)`（闭包内） | 依赖追踪 | 读被引用实体的 Trait 值；它变了，重算读过它的记录。代替 join 处理跨实体条件 |
| `group_by` + `count` / `sum` | 有 | 只提供可逆聚合，删除即减回 |
| `join` | 有 | 两个 `index` 的有序归并连接 |
| `index` | 物化 | 落进有序 B-Tree，成为可读取的点；也可作另一条管道的 `from` |

两条纪律：

* **公共投影的 `from` 只能是 Trait**，看不见 Schema，所以天然覆盖未来出现的新类型——这是池子不碎成孤岛的关键约束。**私有投影**可以 `from(Schema)`，但只有该 Schema 所属插件能定义和读取，用于内部索引与幕后数据。
* **算子集里没有递归。** 树和图的遍历不进管道，交给读取侧按需驱动（§10.6）。`min/max/top-k` 这类不可逆聚合也不提供——它们要保存整个多重集合才能撤销。

### 10.3 落地：有序索引

`index` 把管道输出写进 store 的 `projections` B-Tree（常驻）或内存 `BTreeMap`（临时），两者共用 `KeyCodec`：

```
key   = (ProjNamespace, 管道产出的 key 元组…, EntityId)   -- EntityId 收尾保证唯一
value = 管道产出的 value
```

两个由此而来的取舍：

* **写时排序，读时免费。** B-Tree 的 key 顺序就是显示顺序，排序在设计 key 时就决定了；正序倒序共用一个索引（B-Tree 可双向走）。换一种排序就是换一个索引。
* **覆盖索引。** value 里直接放显示要用的东西——标题、摘要、勾选状态、预估行高。滚动时只读索引，不碰 Block、不解密实体、不跑 Lua；点开详情才 `get` 完整实体。

### 10.4 读取：把 B-Tree 的形状直接交出去

B-Tree 擅长两件事：按 key 定位（`O(log n)`）和从当前位置顺着走（每条近乎 `O(1)`）；不擅长"第 5000 条是谁"。读取原语就照着这个形状设计，只有三个：

| 原语 | 语义 |
| --- | --- |
| `get(id)` | 点查一个实体的 Trait 值 |
| `range(index, from_key, dir, limit)` | 定位后顺着走 N 条，返回一批行和下一个游标 |
| `watch(index, key_range)` | 这段区间有 Delta 落入时通知 |

* **游标是 key，不是 offset，也不持有事务。** 停下十分钟再接着滚，从那个 key 重新定位即可；期间上方插入了数据也不会跳行。滚动成本与总数据量无关。
* **快照读。** 每次 `range` 在 redb 的 MVCC 读事务上执行，后台同步写入再多也不阻塞滚动，也读不到半新半旧。
* **`watch` 判定很便宜。** 每个命名空间按 key 有序维护活跃区间，一个 Delta 只需对数时间查它落在哪些区间里；没人 watch 的区间什么都不做。Delta 合批后推送。

所有前台形态都是这三个原语的组合：无限滚动 = 连续 `range` + `watch` 已加载区间；按日期跳转 = 从日期 key 开始 `range`；反向链接 = 对 `sys/backlinks` 按目标 ID 前缀 `range`；搜索 = 对倒排索引几次 `range` 后在内存里求交。宿主侧怎么用它们拼出丝滑滚动，见 007。

### 10.5 维护还是只算一次：由 runtime 决定

同一条管道，作者不区分用途：

* **有人 `watch` 或被 pin 住时**，runtime 增量维护它；
* **只是问一句时**（AI 临时查询、一次性导出），runtime 对全集跑一遍，返回结果，丢掉状态。

增量是拿常驻状态换更新速度，只在"长期存在 × 每次变化小 × 要立刻看到"时划算；这个判断交给 runtime，不交给作者。维护中的投影按可达性做 GC：

* **Roots** = 活跃的 `watch` + pin 住的常驻索引（含 `sys/backlinks`、全文倒排）。
* 失去 watch 的管道进入休眠池并记下 `local_seq` 断点，短时间切回只补算差值；超时或内存吃紧按 LRU 回收。有状态算子的中间结果本身就是 `index`，可以落盘，不必全在内存。
* **心跳与身份：** `local_seq` 推进唤醒管道，本地写入与远端同步走同一路径；按拓扑深度批处理，输出不变时早停。`ProjNamespace = 名字 + 定义哈希`（涵盖算子定义，以及它依赖的 Trait 与 Impl 各自的修订），只有这几条定义变了才切新命名空间，别处的修改不惊动它；**后台重建期间旧命名空间继续服务读取，建好后原子切换**，用户不会看到空白页。

### 10.6 验算：思维导图

导图需要的数据里，子节点及其顺序、标题、折叠角标归投影；哪些节点展开归视图实例；坐标归宿主布局；"整棵子树多少后代"需要递归，v1 只显示直接子节点数。

```lua
projection "std/tree_children" {
  from("std/Tree@1")
    :flat_map(function(parent)                  -- 遍历自己的字段：合法
      local rows = {}
      for i, ref in ipairs(parent.Tree.children) do
        local c = get(ref)                      -- 依赖追踪
        rows[#rows + 1] = {
          key   = { parent.id, i },             -- 前缀 = 父节点
          value = { id = ref,
                    title = c.Titled and c.Titled.title or (c.HasText and c.HasText.body:sub(1, 40)),
                    child_count = c.Tree and #c.Tree.children or 0,
                    done = c.Checkable and c.Checkable.done },
        }
      end
      return rows
    end)
    :index()
}
```

* **打开：** 每一层对所有已展开节点做一次批量前缀 `range` 并 `watch`，展开 4 层就是 4 次调用；没展开的子树成本为零，只显示 `child_count`。递归由"用户展开"按需驱动，而不是由管道计算。
* **改标题：** 子节点写入新块 → 父节点的 `flat_map` 因 `get` 依赖被重算 → 只有那一行 `-1/+1` → 落在被 watch 的父节点前缀里 → 只重绘一个节点。拖动节点、远端同步走同一路径。
* **顺带得到：** 节点可以是任何实现了相应 Trait 的类型；大纲视图读同一条投影；一个节点可以挂在多棵树下，改一处处处更新。

### 10.7 换一个出口：写回去的管线

投影的出口是索引，读出来给人看。整理数据要的是另一种出口：给三百篇没有标签的笔记打上标签，从一学期的随手记里抽出待办，把一门课的成绩汇总写到学期实体上。这些都是同一条算子链，只是终点换成写入：

```lua
from("std/HasText@1")
  :filter(function(t) return not t.Tagged end)
  :ask { prompt = "给这条笔记打 1-3 个主题标签", returns = { tags = "[text]" } }
  :map(function(t, out)
    return call(t.id, "std/Tagged@1", "set_tags", { tags = out.tags })
  end)
```

不需要新原语。`from`、`filter`、`map` 照旧是只看一条记录的纯函数；`map` 返回的不是索引行，而是想做的写入：`call(...)` 或 `construct(...)`，只是一份描述，不会当场执行。

**`:ask` 让模型成为算子。** 它不是 Lua 函数，是 runtime 的一级：把记录批量送给模型，按 `returns` 声明的类型校验输出，再交给下一级。前后的 Lua 照旧是纯函数，沙箱里依然没有网络。AI 写的是这十行，而不是把三千条笔记读进上下文；数据不动，只在需要判断的地方调用模型。这是结构化数据比一堆 Markdown 更适合 AI 的地方：读的是投影，写的是有类型的方法，格式坏不了。

#### 外面的一级：模型、脚本、人

模型只是“这一步要请外面帮忙”的一种情况。扫描件要 OCR，PDF 要解析，一批数字要交给 pandas，这些都在沙箱之外，而且不该进沙箱。所以 `:ask` 不限定是模型，`to` 写明由谁来做：

```lua
from("me.docs/Scanned@1")
  :filter(function(t) return not t.HasText end)
  :ask {
    to      = "ocr",                                        -- model、某个外部工具的名字，或 human
    sends   = function(t) return { image = t.Scanned.blob } end,  -- 只送出这些字段
    returns = { text = "text", lang = "text?" },
  }
  :map(function(t, out)
    return call(t.id, "std/HasText@1", "set_body", { body = out.text })
  end)
```

管线跑到 `:ask` 就停下，成为一个**作业**：每条记录经 `sends` 算出一个待办项，等外面交回结果。`to = "model"` 时 runtime 自己调模型；`to = "human"` 时交给宿主的审阅界面，由人来填；其他名字等外部客户端来领。领取和提交是几个通用接口（§12）：

| 接口 | 作用 |
| --- | --- |
| `jobs.claim(to, limit)` | 领一批待办项，可以长轮询 |
| `jobs.submit(item, result)` | 交回结果，按 `returns` 校验；按项幂等，重复提交无害 |
| `jobs.fail(item, reason)` | 这一项做不了 |

一个 Python 脚本因此就是一个循环：领、算、交。交回的结果格式不对，只有那一项失败，不影响整个作业。全部交齐，或者决定不再等了，后面的 `map` 接着跑，产出变更集。

**是外面来领，而不是 Synap 回调。** 回调意味着节点主动连向外部：要知道工具的地址、处理认证、能出网，工具还得是一个常驻的服务，到了手机上这条路完全不通。反过来由外面来领，Synap 就永远不主动向外调用，也不执行任何外部代码：脚本只是又一个客户端，桌面上跑起来就行，不用部署。手机上没有谁来领 `ocr` 的活，作业就挂着，`describe` 会显示“40 项在等 ocr”；内置 AI 面板只领 `model` 的活。

**分工因此很清楚。** 脚本当然可以自己查投影、自己调 `call`，但那样它就得认识 Schema、Trait 和方法名。放进管线以后，选哪些记录（`filter`）、写回哪里（`map`）、变更集、审阅与撤销都由 Synap 负责；脚本只是一个有类型的函数，`{ image } → { text, lang }`，跨库、跨插件都能复用，写管线的 AI 也不用关心 OCR 怎么做。`sends` 同时是隐私边界：模型、脚本或别人只看得到声明要送出去的字段。

作业的几条规矩：

* **作业是本机的中间态，不同步。** 它的结果最终冻结成变更集，再变成块；作业本身存在本机，重启后能接着等。
* **大文件不进待办项。** `sends` 里放 blob 引用，外部工具凭引用另取，作业本身保持很小。
* **能取消，也能部分应用。** 作业随时可以取消；已经交回的那部分可以先出一份变更集。

**确定性的界线由此画清。** 投影与迁移要在每台设备上各自重算，结果必须一样，所以不能有 `:ask`，写了就加载报错。写回去的管线只跑一次，结果冻结成块再同步出去，块本身就是真相，没有人需要重算它，所以可以包含不确定的步骤，无论这一步是模型、脚本还是人。

#### 变更集

管线跑完不直接写库，而是给出一组待执行的构造与写调用，每一条都附带写之前和写之后的样子。这个形状此前已经出现过两次：明文导入的差异（§6.7）和插件安装的试运行（§6.2）。三者统一成一件事：

1. 产出变更集，什么都不写；
2. 给人（或调用它的 AI）看差异；
3. 应用：每一条照常走唯一的写入通路，沙箱校验一条不少。每一项都记着它当时基于的 Head；等待期间这个实体被改过，这一项就标成过期，跳过或者重跑这一条，不会盖掉新的修改；
4. 每次应用带一个运行 id，“撤销这次整理”就是对这批实体各写一个恢复块。历史还在，撤销本身也只是一次普通写入。

少量写入可以直接应用；超过一定条数、或者含有删除的变更集，默认要先审再应用。阈值由宿主决定（见 003 第八节）。

---

## 11. 插件运行环境

* **纯函数沙箱：** LuaJIT（`mlua`），屏蔽时间、随机数、文件 IO 等非确定性接口；需要时间的地方由 runtime 以参数注入（写入时的 `Hlc`）。整理数据时真正缺的通常不是 Python，而是几个纯函数：正则、日期解析、分词、数值统计，它们作为宿主函数加进沙箱。沙箱之外的计算（模型、外部脚本、人）经 `:ask` 接进一次性管线，它是 runtime 的一级，不是沙箱里的函数（§10.7）。
* **宿主 API 带版本：** LuaJIT 停在 Lua 5.1 语义上多年，语言本身不会再变；会变的是本文定义的写法（`schema`、`component`、`impl`、`from`、`get`……）。插件声明自己依赖的宿主 API 版本，引擎为旧版本保留兼容层，或者明确拒绝加载并说明原因，不能悄悄出错。原型期 API 有破坏性修改时，走 §6.7 的导出、改写、导入。
* **作者要写的东西，汇总：**

| 位置 | 函数 | 何时调用 |
| --- | --- | --- |
| 组件 | `construct` / `merge`（可选，覆盖内置策略） / `upgrade` | 创建 / 分叉收敛 / 升级迁移 |
| Impl | `extract` + 每个写方法 | Trait 值更新 / 派发写动作 |
| Schema | `construct(args, ctx)` + `args` 声明、私有 action、`upgrade` | 新建 / 同上 |
| 投影 | 算子闭包（只看一条记录） | Delta 流过时 |
| 写回去的管线 | 同样的算子闭包，`map` 返回写入描述 | 只跑一次，产出变更集 |

  每一项都是"针对一条记录的纯函数"；写路径的 `ctx.now` 是唯一被注入的值。遍历、增量、合并、缓存、索引、游标全部由 runtime 承担——原语少、靠组合，AI 只需学会这一种写法。

  旧设计中的四层契约（decode / resolve / extract / action）对应关系：decode 由 runtime 原生完成；resolve 变成按组件委托的 merge；extract 归 Impl；action 拆为 Trait 写方法（公开）与 Schema 私有 action。
* **写入通路只有一条：** 任何写入——UI、外部工具、AI——都表达为 `(EntityId, TraitId, method, args)` 或 `(SchemaId, Construct, args)`，经沙箱执行后生成新 Block。读取通路也只有一条：`get` / `range` / `watch`。

---

## 12. 对外：几个通用工具，加上自省

每个 Trait 的写方法都有签名和文档，读取形状 + 实现表 + `sys/backlinks` 构成完整的类型化上下文。但不把每个写方法都生成为一个 MCP tool：插件一多，工具就有几百个，会撑爆 AI 的工具列表，也违背少原语。对外（见 008）只给固定的几个通用工具：

| 工具 | 作用 |
| --- | --- |
| `describe` | 有哪些 Schema、组件、Trait、方法签名、文档，以及各自的数量 |
| `query` | 读一个已有投影，或提交一条只算一次的管道；出口是写入时返回变更集（§10.7） |
| `apply` | 应用一份变更集，或按运行 id 撤销它 |
| `jobs` | 领取、提交、放弃管线里等外面来做的待办项（§10.7） |
| `get` / `history` | 读一个实体及其历史 |
| `call` / `construct` | 调用 Trait 写方法，或构造新实体 |
| `plugin` | 安装一组定义：试运行（§6.2）、校验大版本（§6.1）、激活 |
| `export` / `import` | 明文导出与按差异导入（§6.7） |

AI 先 `describe`，再用通用的 `call` 调具体方法：工具数量不变，能力随插件增长。它看到的不是一堆 Markdown，而是"这里有 214 个 Checkable，37 个未完成，每个都可以 `set_done`，其中 12 个被这篇周报引用"。第一阶段先用这组工具跑起来，在使用中再看 `describe` 还缺哪些信息。

用这组工具的有三种调用方，看到的完全一样：宿主内置的 AI 面板经 FFI 调用（见 003 第八节），外部 agent 经节点的 MCP 调用，脚本经 HTTP 调用。内置的 AI 没有任何特权。Python 这类外部计算也只是又一个客户端：可以自己读投影、写回来，也可以经 `jobs` 领管线里的一步，只做那一步的计算（§10.7）。无论哪种，它都不进沙箱，Synap 也从不主动调用它。

对人而言，"一池数据"的感觉取决于宿主和视图的设计（见 003、007）；对 AI 而言，这一点由类型系统直接保证。
