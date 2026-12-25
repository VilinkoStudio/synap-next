# 006 synap-runtime：类型系统与计算语义

`runtime` 负责把 `store` 里内核看不懂的字节，变成有类型、有能力、可查询的对象世界。概念出处见 [001 哲学](001-philosophy.md)，数据结构见 [004 synap-core](004-synap-core.md)，字节读写见 [005 store 字节层](005-synap-store.md)。

本文的设计取向一句话概括：**类型系统学编程语言，合并语义学 CRDT，演化学数据库迁移。** 编程语言只解决了第一件事；持久化、多端并发的数据还要面对语言从不需要面对的三件事——实例比代码活得久、同一对象被并发修改、两台设备跑着不同版本的代码。

> 只想快速上手写插件？看 [010 插件语法快速入门](010-plugin-quickstart.md)；本文讲语义。开放记录、独立挂载与关系投影的设计取舍见 [015](015-records-and-attachments.md)。文中的设计示例不都是当前插件 API。

还有一个贯穿全文的前提：**这些定义多半由 AI 来写。** 所以原语要少、靠组合，作者写的永远是"针对一条记录的纯函数"，遍历、增量、合并、缓存这些复杂性由 runtime 隐藏。

---

## 0. 概念总览

```
L4 视图        卡框 × 四档密度 · View 选择器 · 只递归页面内容（壳不递归） ← 见 007、012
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
| **View（视图）** | 在某槽位与密度下怎么画 | 按目标选择的槽位或整页视图 | 宿主默认显示；原型还支持独立安装、移除 Lua `view` 定义（见 [012](012-ui-composition.md)） |

**插件不是概念层，而是分发单位。** 一个 `.lua` 安装包可以装任意组合：一个 Schema 加几条 Impl、一个只发 Trait 定义的标准库包、一组组件、几条声明式 `view`，或者把数据与界面一起打包成一个完整小工具。极少数重交互原生视图随 Flutter 宿主编译发行。

插件也不是版本单位。进库的是一条条定义，每条有自己的版本；一个 Lua 文件只是把几条定义一起带进来的安装包，同名文件更新时提交完整定义，运行时逐条比较修订（§6.1）。插件这个名字剩下的含义是命名空间：`vilinko.todo/*` 归谁，谁才能更新它。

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

一条 Trait 定义包含三部分：**读取形状**（extract 产出的规范化值）、**写入方法**（带签名的动作）、**文档**。能力也是插件留给外界的组织单位：Schema 与组件负责实现，工具、UI 和投影只按 Trait 读写；换一种实现或换一个载体，消费方不必改。

* `TraitId@major` 版本化；同一个大版本里只允许向后兼容的修改（加可选字段、加方法），runtime 会校验（§6.1）。
* Trait 定义本身也作为 Block 入库同步。
* 标准库 Trait 在 `std/` 命名空间；领域 Trait 先放插件自己的命名空间，**有两个以上插件需要共享时再提进 std**——标准词汇表要小、稳、慢，这是从 `embedded-hal` 学的节奏。

---

## 3. Impl：显式声明，名义匹配

```lua
impl "std/Checkable@1" {
  schema   = "vilinko.todo/item",
  extract  = function(s) return { done = s.status == "done" } end,
  set_done = function(s, a) s.status = a.done and "done" or "open"; return s end,
}
```

* **不做结构匹配**（不学 Go interface）。内核只认 `(TraitId, SchemaId) → Impl` 这张**实现表**，从不猜一个结构"长得像"某个 Trait。
* **任何插件都能给别人的 Schema 写 Impl（学 Kotlin 扩展）：** 官方待办没有实现"可计入周报"，你的周报插件可以替它实现，不需要原作者配合。代价是插件之间出现了依赖，所以扩展 Impl 必须锁定它依赖的版本，写作 `impl "me.report/Reportable@1" { schema = "vilinko.todo/item@1", … }`：它读的是对方 `@1` 的结构，对方升到 `@2` 时，runtime 能明确知道这条 Impl 需要更新（§6.4）。**扩展 Impl 只读，这是定稿**：带写方法会被拒绝（`extension impls are read-only`）。它不拥有任何可写字段，只能根据对方已有的数据计算。要给别人已有的实体增加新数据或新能力，不往原 Schema 里塞分区，而是新建一个独立实体 B，用 `std/Attachment@1` 指回 A（§4）。
* **同一对 `(Trait, Schema)` 出现多个 Impl 时：** Schema 所属插件写的优先。多个扩展 Impl 争同一对时，当前直接报 `AmbiguousImpl` 并拒绝安装；"由用户选一个、存成 `sys/` 数据"是设计意图，尚未实现。Rust 用孤儿规则在编译期杜绝重复，是因为它要在全世界的代码之间保持一致；这里是一个人的库，用户本人就是最终裁决者，不值得为这种少见的情况立一条全局规则。
* **静态声明，实例动态成员：** 实现表是静态的（Schema "可能"具备某能力）；某个具体实体此刻是否具备，由 `extract` 返回值决定，返回 `nil` 即"当前不具备"。成员资格变化就是普通的 Delta（进入 `+1`，离开 `-1`），不需要新原语。
* **两个方向都校验：** 自有 Impl 必须实现 Trait 声明的全部写方法，少一个安装就失败；`extract` 必须返回 `read` 的每个非可选字段，缺一个读取就报错。可选字段缺席补 `null`。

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

组件 = **字段 + 合并策略 + Trait 实现 + 构造 + 升级**。组合分两层：**Schema 内部**用组件拼字段和实现；**实体之间**用 `ref` 连独立实体。前者共享同一份实体历史，后者各自有身份和历史。组件**只能被组合进 Schema**，不能单独成为实体——实体和组件两个概念不重叠。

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

组件还可以用 Lua 显式实现 Trait：

```lua
component "std/Attachment@1" {
  fields = { subject = "ref?" },
  merge = "lww",
  impl = {
    ["std/AttachedTo@1"] = {
      extract = function(r) if r.subject then return { subject = r.subject } end end,
      set_subject = function(r, a) r.subject = a.subject; return r end,
      detach = function(r) r.subject = nil; return r end,
    },
  },
  construct = function(a) return { subject = a.subject } end,
}
```

`impl` 里的字符串只按同名字段委托；键值表用 Lua 写 `extract` 与写方法，函数只拿到并修改本组件分区，看不到也改不到其它组件和 Schema 自有字段。Schema 手写的 Impl 仍优先于组件实现。

### 可选组件：Schema 内的分片是否出现

```lua
schema "vilinko.note/page" {
  compose = { title = "std/Title@1", body = "std/Text@1", tags = "std/Tags@1?" },
}
```

`?` 只表示该分区在某个实例上可以缺席；缺席时它提供的 Trait 提取为 `nil`。实例是否携带由构造或升级决定。不要用它给已有记录"长出"一项新能力：这是 Schema 内部的形状选择，不是跨实体的能力挂载。

### 挂载载体：给已有实体加一项能力

给别人的记录加一项能力，不修改那条记录，而是新建一个独立实体 B，用 `std/Attachment@1` 指回 A。B 有自己的勾选状态、标题或业务字段，A 保持原样。B 具有独立身份，可以被单独完成、改挂、解除或删除；同一项能力可以挂多份，各自演进。

`std/Attachment@1` 是可复用组件，带 `subject: ref?` 和 `std/AttachedTo@1` 的 Lua 实现（`extract` / `set_subject` / `detach`）。Schema 只要把它写进 `compose` 就自动获得挂载能力，不必手写 `AttachedTo`；没有 `subject` 时 `extract` 返回 `nil`，不产生挂载行。写到它身上的方法只改自己这个分区。`detach` 只清掉指向，B 及其它组件不受影响。

所谓"载体 Schema"就是 `std/Attachment@1` 加一项能力（组件或 Schema 自己的 Impl），再声明一个带 `provides` 的构造入口：

```lua
schema "std/check" {
  compose = { check = "std/Check@1", attachment = "std/Attachment@1" },
  args = { subject = "ref" },
  entry = { label = "添加勾选", subject = "subject", provides = "std/Checkable@1" },
  construct = function(a) return { done = false, subject = a.subject } end,
}
```

`std/check@1` 是 `std/Checkable@1` 最小的提供者：只有勾选状态和挂载关系，不复制标题或正文，`args` 只声明由运行时注入的 `subject`。`synap.workspace/todo@1` 保持原有形状：`Title + Check` 加自己的可选 `subject` 字段和显式 `AttachedTo` 实现（不组合 `std/Attachment@1`，避免改变既有 Schema）；普通入口只预填标题，不带 `provides`，所以不会成为通用 `attach` 的候选。第三方插件要提供自己的挂载能力，照同样的形状声明 `std/Attachment@1` 加自定义 Trait 即可，不需要手写 `AttachedTo`。

直接 Trait 永远属于实例自己：B 指向 A 不会把 `Checkable` 转给 A，A 也不会因为被挂载而变得可勾选；C 可以再挂到 B 上，两条挂载关系各自独立，能力不转发、不继承。

通用 `attach` 操作只收已声明的提供者：`entry.provides` 必须等于请求的 Trait；`entry.requires`（若有）按来源 A 的**当前实例**提取结果检查，不是只看 Schema 声明；有多个合格提供者时必须用 `schema` 指定。运行时把 A 的引用注入 `entry.subject` 参数，调用方传入的 `args` 不得包含或覆盖它；构造后还会验证 B 的 `AttachedTo.subject` 确实指向 A、且 B 确实能提取出承诺的 Trait。成功返回 B 的 ID，A 不产生新块。

注意与情景成员区分：把 A 加入情景 K 是 K 的 `std/Context.members` 关系，改的是 K；给 A 挂新能力是新建 B 指向 A。前者不产生新实体，后者的能力属于 B。`sys/backlinks` 两者都能反查到，但 `std/attachments` 只列 `std/AttachedTo` 的实际挂载。

### 内嵌组件 vs 引用实体

只问一个问题：**它需要独立身份吗？**（被别处引用、单独移动、被单独并发编辑）需要 → 独立实体，用 `ref` 组合（§8）；不需要 → 组件。

| 需求 | 机制 |
| --- | --- |
| 笔记本身需要一个可选标签分区 | 可选组件 |
| 给已有记录加勾选 | 挂载载体：新建 `std/check@1` 指向 A |
| 给已有记录加自定义能力（如预计耗时） | 挂载载体：`std/Attachment@1` + 自定义 Trait |
| 把记录加入一个情景 | `std/Context` 的成员关系，改情景实体 K |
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

这和投影的 GC（§10.5）是同一套逻辑：投影靠 `watch` 或常驻声明保活，旧版本靠仍停在它上面的实体保活。卸载定义、停止维护投影、回收树节点是三个不同的时刻，见 [014 回收](014-gc.md)。

### 6.1 版本落在每条定义上

被引用的从来不是“一个插件”。`compose` 里写的是 `std/Title@1`，扩展 Impl 锁的是 `vilinko.todo/item@1`，实体的 payload 按组件分区、每个分区带自己的定义版本。所以版本的单位是一条定义：Schema、组件、Trait、Impl、投影各自进库，各自有版本。

如果版本落在整个插件上，改一个投影，插件版本就变了，所有实体名义上都要升一次级，所有投影都要换命名空间。版本落在定义上，变的只是那一条：实体只在自己的 Schema 变了时迁移，投影只在它依赖的定义变了时重建（§10.5）。当前安装接口按同一命名空间的完整文件更新。省略的旧定义会出现在草稿变更集的 `removed` 中。只想改一个 Schema 时，可以先导出这个插件，在完整文件里修改该 Schema 和受影响的 Impl。

```lua
-- 完整文件中要修改的片段
schema "me.course/grade@2" {
  compose = { title = "std/Title@1" },
  fields  = { score = "float", credits = "float", term = "text" },
  upgrade = function(r) r.term = "unknown"; return r end,
}
impl "me.course/Graded@1" {
  schema = "me.course/grade@2",
  extract = function(r) return { score = r.score } end,
}
```

版本因此分成两种：

| | 是什么 | 谁来定 |
| --- | --- | --- |
| **修订** | 定义内容的哈希。Impl、投影没有接口可言，改了就是新修订；Schema、组件、Trait 的兼容修改（加可选字段、改文档、改函数体）也只是新修订 | 自动，没有号码 |
| **大版本** | 名字的一部分，`@1`、`@2`，别人引用它 | 作者声明，runtime 校验 |

大版本不交给 runtime 自动加一。号码要在分享时有意义：两个人各自在本地改同一个定义，机器会各自分配一个 `@2`，同一个名字就指向了两样东西。所以号码由命名空间的主人定，runtime 只负责不让它撒谎：删字段、改类型、加必填字段、删 Trait 方法这类改动，它能机械地判出不兼容，作者还写着 `@1` 就拒绝安装，并提示“这是不兼容的改动：改成 `@2` 并写 `upgrade`”。自己用的时候，AI 照着提示改号码，和自动加一几乎没有差别；分享的时候，号码是作者的承诺，runtime 保证承诺属实。

依赖照旧一律写明大版本：用 Trait 写 `std/Checkable@1`，扩展别人的 Schema 写 `vilinko.todo/item@1`。具体用的是哪个修订，记在每个块上，不需要另一份锁文件。依赖是显式的，runtime 就能画出完整的依赖图，改一条定义之前就知道哪些扩展、投影、视图会受影响。

拆成定义以后，还有三件事要守住：

* **安装是原子的一组。** Schema 升到 `@2`，引用它的 Impl 通常也得跟着改。一次安装先在一份草稿里装好（§13），校验的是装完以后的整体，过了才一起应用。
* **定义之间不共享 Lua 局部变量。** 每条定义要能单独存、单独加载，文件顶层的 `local helper = ...` 不能被几条定义共用。v1 先不允许，AI 复制一个小函数几乎没有代价；真有需要，再加一种可被引用、有版本的 `lib` 定义。
* **文件只是视图。** 存储按定义，明文导出（§6.7）时按命名空间把定义拼回一个可读的文件；导入时拆开，和已装的逐条比较，只写变了的那几条。

命名空间则接下了插件剩下的职责：归属（谁能更新 `me.course/*`）、信任与签名都挂在它上面。一个可分享的“包版本”，比如“me.course 2025.11”，只是一份定义哈希清单的标签，人可以说“装这个版本”，引擎并不依赖它。

### 6.2 升级：所有实体一起迁移

目标是升级时扫描所有受影响的实体，不让新旧版本长期并行。当前在草稿里安装（§13）和同步收帧共用候选定义校验与迁移计算，但收帧没有走草稿的审阅与应用。下列是现有迁移规则；[017 §6](017-trust-pool.md) 另行约定信任池内如何整组发布、各端分别原子激活。

* **升级函数是纯函数**：Schema 写 `upgrade(record)`，组件写 `upgrade(fields)`（先跑组件，再跑 Schema）。没有 `ctx.now`，同一份输入必须得到同一份输出。
* **纯加法也会落块**：v1 对每个实体写一个只换 `schema_version`、payload 不变的迁移块。文档原来的写法是"只加东西什么都不用写"，这里换成"总是落块"，换取版本计数与弃用状态一次收敛；以后可以按需优化成不落块。
* **迁移发生在草稿里：** 在草稿里装新定义，迁移就在草稿里真的跑一遍，写出迁移块；变更集里列出迁移了多少、哪些失败、失败的原始记录是什么样（§13.2）。看过再应用，main 才会看到迁移后的样子；只是想检查一下，看完丢掉草稿就行。不存在另一套只出报告的“试运行”。
* **迁移失败的实体**（`upgrade` 报错或返回 `nil`）留在旧版本，报告里带 entity 与原因，并记一条 `Issue`。新版 `get` 目前读不了它的旧字段——§6.6 要求的"退回原始字段展示"还没实现，这是已知缺口。
* **多 Head 的实体不迁移**：当前迁移扫描直接跳过，不能据此把空的 `migration.failed` 当成全部迁移成功。分叉闭合后才能重新迁移。

### 6.3 迁移块是确定性的

手机和电脑各自迁移同一条待办，如果写出两个不同的块，就会凭空制造一次分叉。所以**迁移块的内容只由父块和新版本决定**，`hlc` 取父块中最大的一个，不读本机时钟（见 004）。两台设备的迁移结果哈希相同，同步时自然去重。

前提是两端用的是**同一个 `SchemaVersion`**。版本是定义内容的哈希（§6.1），同一份源码在两端得到同一个修订，迁移块随之相同。

这还顺带保证了一件事：迁移块的时间戳不会比它的父块新，所以并发的真实修改在 lww 合并中总是胜过迁移。

离线设备在旧版本上做的修改照常形成分叉：先用新版本的迁移链把它提升上来，再走 §5 的合并。

### 6.4 依赖者跟不上时

依赖旧版本的扩展不是让实体停留在旧修订上的理由。实体自身迁移失败或分叉的处理见 §6.2。依赖者分三种情况：

| 升级类型 | 依赖它的东西 | 结果 |
| --- | --- | --- |
| 兼容修订 | 锁定 `@1` 的依赖自动满足 | 无影响 |
| 大版本，依赖的是 Trait | 新版本继续实现 `Checkable@1` 即可（一个 Schema 可以同时实现同一 Trait 的多个大版本） | 无影响 |
| 大版本，依赖的是 Schema 本身（扩展 Impl） | 新结构不再满足 `@1` | 该扩展暂停生效，数据休眠不丢，"需要更新"进入待处理 |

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

另一台设备已经迁移，不等于这台设备能执行新定义。按 [017](017-trust-pool.md) 的设计，先暂存完整发布，受影响的实体只读，允许检查原始字段，避免旧代码覆盖新数据。即使数据和定义都到齐，也可能仍需升级宿主、确认信任或处理冲突。当前原型尚未实现这套隔离与原始字段回退。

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
me.plan/Estimate: { minutes: 30 }   # 休眠的组件照样导出
---
正文（std/Text）
```

一个实体一个文件：frontmatter 放组件，正文放文本，人能读，git 能比较，agent 用文本工具就能批量处理。CSV 只适合平铺的字段，所以只作为分析用的导出（连同 SQLite / DuckDB）。

关键在于**导入按差异写入，不清空重来**。导出保留了 `EntityId`，导入时逐个实体比较：没变的不写，改了的在当前 Head 后面接一个新块，新出现的新建，被删掉的写 Tombstone。历史不丢，引用不断，离线设备上的修改照常按 §5 合并。导入同样先写进一份草稿：变更集里就是这次导入会新建、修改、删除的实体，看过再应用（§13）。一条测试守住它：**导出后原样导入，不写任何块。**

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

1. **查询与组合（绝大多数情况）：** 原样保留，靠 Trait 投影聚合，靠 `ref` 嵌入。一条笔记不需要"变成"待办才能出现在待办列表里——给它挂一份 `std/check@1`，或者在它里面嵌一条 todo；挂载不会让笔记本身获得 `Checkable`。
2. **用户明确要求时：** 新建一条独立实体。声明了挂载入口的能力用通用 `attach`（§4），新实体带指回源实体的 `ref`；普通构造器可以由宿主按 `entry` 预填参数。**源实体不动**，内核不需要 `From<T>`、原地换类型或任何专门机制。

[015](015-records-and-attachments.md) 把第二种用法扩展到后来才装的工具。若新实体 B 还要在来源 A 的详情里供人操作，由 B 显式声明挂载语义：组合 `std/Attachment@1`，用 `std/AttachedTo@1` 的 `subject` 指向 A。B 有自己的 `SchemaId` 与历史，A 不需要预留组件。用户直接建 B 时可以没有 A。自由记录同样经过构造，只是由工具提供开放记录的 Schema，用户不用先选领域类型。

---

## 8. 引用：内核认得的唯一"关系"

`CanonicalValue` 有一个内核认识的值类型：`ref(EntityId)`（及 `[ref]`）。任何 Trait 的读取形状里都可以出现它。引用只建立指向关系：Trait 始终由实体自己的 Schema/组件或显式 Impl 提取，不能经引用转发或继承；C 可以指向已经指向 A 的 B，C 的 `AttachedTo` 属于 C，B 的能力不会变成 C 的，B 也不会从 A 继承能力。

* **反向链接是内核常驻投影 `sys/backlinks`**：从用户实体当前可见版本的存储字段里取有类型的 `ref`，包括列表和嵌套 map 中的引用，跳过指向自己的引用。UUID 文本、只在 Trait 提取结果或投影覆盖值里临时构造的引用，不会因此产生反链。读取时前缀首分量可以写 `[{"$ref": A}]` 或 A 的 UUID 文本。反链不限定业务语义。
* **挂载只看实际挂载**：`std/attachments` 从 `std/AttachedTo@1` 投影，键前缀同样是 `[{"$ref": A}]`，只列真正具有挂载关系的 B；`synap.workspace/todos` 的覆盖值带 `subject`，待办列表可直接知道来源。情景成员按 `std/Context` 的投影读。集合读取仍只走具名投影，不提供任意图遍历或查询语言。
* **“被谁引用”面板**用反链。反链本身不说明这条引用是挂载、成员还是证据；按关系展示的集合由相应 Trait 的投影给出。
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
| `std/Attachment` | `subject: ref?` | lww | `std/AttachedTo`（Lua 实现；无 `subject` 时不提供） |

另有两个不由组件提供、而由 Schema 直接实现的 Trait（以及一个可选的检索语料 Trait）：

* **`std/Construct`**：构造契约（§7）。
* **`std/Capturable`**：统一入口的识别契约。它挂在 Schema 上而不是实例上——`capture(text) → { confidence, args }?`，返回 `nil` 表示“这段话不归我”。宿主把一段输入交给所有实现者，按置信度给出建议，用户确认后以 `args` 走 `Construct`。纯函数、确定性，不依赖 AI；接了 AI 时，AI 只是另一个给出 `args` 的来源。
* **`std/Searchable@1`（可选）**：搜索语料契约（`read = { title = "text?", corpus = "text?", tags = "[text]?" }`）。未显式实现时，内置搜索插件自动回退到标准 `Titled` / `HasText` / `Tagged` 抽取语料；显式实现则完全以 `Searchable` 为准（返回空语料即可主动排除出搜索）。

以及两个随标准库发布的 Schema：

* **`std/check@1`（最小勾选载体）** = `std/Check@1 + std/Attachment@1`，`args = { subject = "ref" }`（由 `attach` 注入），`entry = { label = "添加勾选", subject = "subject", provides = "std/Checkable@1" }`；不复制标题或正文。
* **`std/context`（情景）** = `Title + Text + Time? + Members`。成员关系存在情景一侧，所以任何 Schema 的实体都能加入任何情景，被加入方零改动。`sys/backlinks` 能反查引用者；要精确列出所属情景，按 `Context.members` 展开成员投影。用户确认的关系才写进 `members`。产品含义见 003 第四节。

`Amount` 这类领域能力先在插件命名空间里长，等真有第二个插件要用再提进来。

拿几个场景验算这套词汇够不够：

* **思维导图不是数据类型**，是 bound 为 `Tree + HasText` 的视图；大纲笔记同样满足，于是同一棵树能在导图和大纲之间切换视角。它的数据怎么算出来，见 §10 末尾。
* **“待处理”入口**：一条以 `std/Attention` 为源的公共投影。记账的“待核实”、学习的“待复习”各自用可选的 `Attention` 组件声明，宿主不认识其中任何一个。
* **日本旅行**：一个 `std/context`，成员里有待办、`ledger/entry`、日记。页面引用它，`synap.workspace/members` 以情景 ID 和成员位置为键，按成员列表的顺序展示。“本次花费”可以是记账插件对这组成员给出的摘要。
* **「最近」和「今日」**：都读内核投影 `sys/timeline`，不按 Schema 挑选。每条用户实体一行，时间取最新头块的 HLC，后来的修改会把它排到前面。键的第一个升序整数是 `-at_ms`。最近不带 `range`。今日把本地自然日 `[startLocalMs, endLocalMs)` 换算成这个键上的半开区间 `[1 - endLocalMs, 1 - startLocalMs)`，随读取一起交给 `range`。没有 `Temporal` 的记录也会出现。情景成员的排列则与最近修改时间无关。

待处理、情景成员和时间流都落在投影上——词汇有了，接下来是怎么在这些词汇上做计算。今日不另建按日历切开的索引，也不是把整条时间流取回来再按行过滤。

---

## 10. Projection：在 Trait 之上计算

查询、索引、缓存在这里是同一件事，统称投影。设计它时要同时满足三个要求，它们通常互相打架：

1. **好写**——作者多半是 AI，写法得是它最熟悉的样子；
2. **更新便宜**——数据一直在变（编辑、同步），改一条不能重算一万条；
3. **读得快**——手机上滚动列表、展开导图要丝滑。

**对外的集合读取只认已注册的具名投影。** 调用方选择目标（main 或一份草稿）、投影和窗口，不提交临时谓词、算子链或图路径。已知 ID 仍用 `get`。需要新集合时，先在插件中声明投影，走定义校验、版本管理和草稿审阅；首次建索引和重建时的遍历属于维护，不是读接口。没有合适的投影就明确报告，不能退回扫库。

### 10.1 写法：像迭代器链，在 Delta 上执行

```lua
projection "todo/open_by_due" {
  from   = "std/Checkable@1",
  filter = function(t) return t.Checkable and not t.Checkable.done end,
  map    = function(t)
    local title = t.Titled and t.Titled.title or ""
    return { t.Temporal and t.Temporal.due or MAX, title }, { id = t.id, title = title }
  end,
  index  = true,
}
```

写起来就是一张声明式的表，逐条记录经过 `filter` 与 `map`；runtime **不是在整个集合上跑它，而是在 Delta 上跑它**：一条待办变了，只有这一条的新旧值流过这两级，得出 `-1/+1`。

这一切只依赖一条约束：

> **传给算子的闭包只处理一条输入。** 可以遍历它自己的字段（比如 `children` 列表）。跨实体依赖必须交给能追踪失效的算子，不能让闭包自由查库。

满足这条约束，增量就是自动的，作者不需要知道"增量"这个词。反过来，`for t in all(...) do ... end; table.sort(...)` 这种自由迭代 runtime 看不懂，只能整段重算，所以不提供。

### 10.2 算子集

迭代器链描述一批输入会产生哪些行。运行时沿同一条链传播增删，`index` 决定哪些结果物化为可读取的具名投影。实体源只写 Trait：

| 写法 | 语义 |
| --- | --- |
| `from = "Trait@major"` / `from = { "Trait@major", … }` | 实例实际提取出至少一个来源 Trait 才进入管道。多个来源按实体取并集，全部缺席时撤回旧行 |
| `from = { projection = "ns/name" }` | 接收已声明上游投影的完整逻辑行及其变化，不把客户端读到的一页当输入。输入有 `t.key`（逻辑键元组）与 `t.value`（覆盖值） |
| `filter` / `map` / `flat_map` | `filter` 在 `map`/`flat_map` 之前跑。`map` 返回 `key, value` 产出 0～1 行；`flat_map` 返回 `{ key = {...}, value = {...} }` 列表展开为 0～N 行。撤销输入时撤销它原来产生的行 |
| `join = { projection = "ns/right", on = N }` | 只和上游 `from` 搭配。`N` 必须是正整数；按两侧前 N 个**带类型的逻辑键分量**相等配对（如 `ref` 与同文本不相等），不比较未列出的后续分量或隐藏的物理后缀。两侧暂未匹配的行也保留；每一对作为输入交给下游，`t.left` / `t.right` 各有 `key` 与 `value` |
| `distinct = true` | 对 `map`/`flat_map` 产出的相同**映射逻辑键与覆盖值**保存贡献数；只在 `0 → 正数` 发出新增、`正数 → 0` 发出撤销，正数之间的变化不改变输出 |
| `aggregate = "sum"` | 按完整逻辑键分组，输出 `{count, sum}`。每份贡献须为 Lua 能精确表达的整数（±2⁵³ 以内）。同一批先抵消，再检查计数与和是否在 `i64` 范围内；越界或坏贡献使提交失败。和为零仍留行，撤销最后一份贡献才删行；与 `distinct` 互斥 |
| `index` | `true` 是公开投影，物化为有序索引，可被读取、订阅、`view` 匹配，也可作其他插件的上游；`false` 是插件私有流，只能供本插件下游消费，不能读取、不能被 `view` 引用、不能跨插件作上游。纯变换的私有流可以不物化，连接所需的未变一侧会保留以便回查 |

实体源可用 `t["std/Titled@1"]` 精确读取 `from` 声明的能力。若 Schema 没有这个实现，取到 `nil`；有实现但此实例没有提取值，取到 `false`。这让插件能区分“没有指定语料规则”和“本条记录不参与检索”，也不受同名业务 Trait 影响。`t.Titled` 等短名仍按原顺序解析。

实际写法（节选自 `workspace.lua`，闭包参数名可自取）：

```lua
projection "synap.workspace/contexts_by_member" {
  from = { projection = "synap.workspace/members" },
  map = function(t)
    return { t.value.id }, { context = t.value.context }
  end,
  index = true,
}

projection "synap.workspace/todo_contexts" {
  from = { projection = "synap.workspace/contexts_by_member" },
  join = { projection = "synap.workspace/todo_paths", on = 1 },
  map = function(t)
    return { t.right.value.id }, { context = t.left.value.context }
  end,
  distinct = true,
  index = false,
}
```

公开上游可以跨插件，私有上游留在同插件内；上游不存在或依赖成环在注册时拒绝。定义哈希覆盖本地算子、依赖的 Trait/Impl 修订，并沿上游传递（§10.5）。一个连接键若两侧行数相乘超过 65,536 对，维护报硬错误并回滚整次提交，不截断结果。

[015 §4](015-records-and-attachments.md#跨实体哪些问题值得增加算子) 用情景待办推演两边同时变化时怎么算，并给出工作区插件的实际声明。连接键、结果身份和排序键分别由 `key` 元组、`map` 与 `distinct` 表达。中间步骤可以共用索引或不物化；只有 `index = true` 的具名结果能从外部读取。

沿引用只取存在的目标，可以与按 ID 组织的目标流等值连接。目标缺席时仍保留源行的 `get(ref)`（§10.6）还需要另一种语义，当前不提供；合并独立流的 `union` 也另行设计。`distinct` 内部的计数只用来判断行是否存在。需要读出计数时用整数聚合，例子见 [016 搜索与回忆](016-search-and-recall.md)。

两条纪律：

* **实体源只能是 Trait**，看不见 Schema。`from` 只接受 Trait（或 Trait 列表）或已声明投影名，不接收 Schema。组合时只消费上游的 `key`/`value` 可见列，不能经连接、计数或覆盖值泄露私有数据；`index = false` 的流即使对 `view` 也不可见。
* **算子集里没有递归。** 闭包不能查库；跨实体只能通过声明的上游与 `join`，没有任意 lookup 算子。树和图的遍历交给读取侧按需驱动（§10.6）。`min/max/top-k` 这类不可逆聚合也不提供——它们要保存整个多重集合才能撤销。

### 10.3 落地：有序索引

`index` 按 `KeyCodec` 把管道输出写进这个投影自己的有序树（005 §2）。实体源投影的物理键保持兼容：

```
key   = (ProjNamespace, 管道产出的 key 元组…, EntityId)   -- EntityId 收尾保证唯一
value = 管道产出的 value
```

普通的公开实体索引沿用原规则：同一实体在 `flat_map` 里多次给出同一个键，最后一项覆盖前面的项。私有流和派生投影按输出槽位区分同一输入展开的多份贡献。`distinct = true` 在映射后按逻辑键和覆盖值去重。

派生行没有唯一的来源实体，物理后缀由输入路径确定性得出，不是写动作或提交 ID。后缀在重开、重建与同步后稳定，Lua 只看到逻辑键。情景待办以 `(K, B)` 为结果身份：先合并指向同一待办的多条路径，再补显示值，不能靠同键覆盖挑选一条。

两个由此而来的取舍：

* **写时排序，读时免费。** B-Tree 的 key 顺序就是显示顺序，排序在设计 key 时就决定了；正序倒序共用一个索引（B-Tree 可双向走）。换一种排序就是换一个索引。
* **覆盖索引。** value 里直接放显示要用的东西——标题、摘要、勾选状态、预估行高，也可以放 `ref`（如 `id`、`subject`、`context`）并保持引用类型，供读取侧定位或继续连接。滚动时只读索引，不碰 Block、不解密实体、不跑 Lua；点开详情才 `get` 完整实体。

### 10.4 读取：把 B-Tree 的形状直接交出去

B-Tree 擅长两件事：按 key 定位（`O(log n)`）和从当前位置顺着走（每条近乎 `O(1)`）；不擅长"第 5000 条是谁"。读取原语就照着这个形状设计，只有三个：

| 原语 | 语义 |
| --- | --- |
| `get(id)` | 点查一个实体的 Trait 值 |
| `range(index, from_key, dir, limit)` | 定位后顺着走 N 条，返回一批行和下一个游标 |
| `watch(index, key_range)` | 这段区间有 Delta 落入时通知 |

* **游标是 key，不是 offset，也不持有事务。** 停下十分钟再接着滚，从那个 key 重新定位即可；期间上方插入了数据也不会跳行。滚动成本与总数据量无关。
* **快照读。** 每次 `range` 读的是某一个根下面的那棵投影树（005 §2）。树的节点只增不改，后台同步写入再多也不阻塞滚动，也读不到半新半旧；带上草稿，读到的就是草稿里的样子。
* **`watch` 判定很便宜。** 每次写入产生一个新根，新旧两棵投影树一比，就是这次的 Delta；比较只走变了的路径。每个命名空间按 key 有序维护活跃区间，一个 Delta 只需对数时间查它落在哪些区间里；没人 watch 的区间什么都不做。Delta 合批后推送。

无限滚动是连续 `range` 加 `watch` 已加载区间；按日期跳转从日期 key 开始 `range`；反向链接对 `sys/backlinks` 按目标 ID 前缀 `range`。搜索插件 `synap.search` 用 `flat_map` 和整数聚合维护片段、倒排与词频统计；Rust 的 `search` 在同一快照求交、按 BM25 排序。独立的 `recall` 还会读关系投影，见 [016](016-search-and-recall.md)。两者都不在存储层增加专表。宿主侧怎么用窗口拼出丝滑滚动，见 007。

HTTP 上的落定形状（task1）：`POST /v1/read` 与 `WS /v1/watch` 共用同一套语义，
实现只有一处（`synap_runtime::read_group`），HTTP 只做 JSON/WS 翻译。
请求体是命名查询组，一个组只开一个 `View`。回包带整组的 `snapshot`（该视图的根哈希）
与每项的 `definition`（投影修订，`def_hash` 的 hex）、有序 `rows`（`{key, value}`）
和 `next`。`page` 用于分页（`limit` 1～1000，`after` 为完整键之后，删掉的行也能用；
`next` 是还有后续时最后一行的完整键）。`span` 读取固定区间（`lower`/`upper` 皆包含、可省略，
始终按索引正向定界，与输出方向无关；`next` 恒为 `null`，不补位、不截断，超 1000 行
直接 `query_too_large`）。与 `window` 并列的 `range` 是 `{start, end}`，两个 `i64`，约束第一个升序整数键分量，半开区间 `[start, end)`。
`start >= end` 是 `invalid_query`。范围与 `prefix` 和所选窗口取交集。`text_prefix` 只匹配首个升序文本分量，与整数区间的交集为空。
第一个升序分量不是整数时，交集为空。`sys/timeline` 的这个分量是 `-at_ms`（最新头，含后来的修改）：
本地时间 `[startLocalMs, endLocalMs)` 要写成 `[1 - endLocalMs, 1 - startLocalMs)`。

行的 `key` 是不透明游标（含投影身份与修订）：
客户端只管存、比、原样传；修订变了而用旧键即 `stale_cursor`（409）。
错误形状统一为 `{"error":{"code","message"}}`：`invalid_query`（400）、
`unknown_projection`（404）、`stale_cursor`（409）、`query_too_large`（413）。
`GET /v1/rows` 保留 `{rows:[值…]}` 兼容形状，main 读时走同一套窗口逻辑。
WS 上 `subscribe` 带连接内唯一 `id` 与上述 `queries`，首帧给完整结果，
之后只在整组结果（含定义与续页信息）变化时推送新的完整结果；错误只终止该订阅。
根变化唤醒接在库线程的提交路径上（根不变不唤醒：失败写与纯草稿不动 main），
慢连接只看到合并后的最新结果。

`around` 从已知行向前后各读一段，包含锚点。`anchor` 是目标行的完整游标，或者 `{"$ref":"实体 UUID"}`。实体定位按覆盖值顶层的 `id` 引用找行，先应用查询前缀；没有匹配行或匹配多行时返回 `invalid_query`。一个实体出现多次，可收窄前缀或传确切游标。`before` 和 `after` 都默认 0，连锚点共计最多 1000 行。两者按输出方向计数，`direction: "backward"` 时一起反转。到边界便停，不从另一端补。`next` 与 `page` 含义相同，可接着用 `page.after` 续读。

同一条记录在不同投影里的位置可以不同。成员看覆盖值，不看谁生成了这行：例如 `synap.workspace/members` 的行来自情景，`id` 却指向成员。只有字符串 ID、其他引用列或合计数的行仍可用游标定位，不能凭这些值授予成员资格。`recall.scope` 遵守同一规则。

插件投影的成员位置由同根的私有索引维护。旧库第一次打开时在 main 补建，不会改写已有草稿。如果旧草稿还没有成员索引，可用完整行游标定位；需要按成员限定范围时在新草稿里读。

### 10.5 一次读取和持续订阅共用投影

一次读取返回某个快照的窗口，订阅持续给出这个窗口的新状态。两者的成员、顺序、覆盖值和分页规则完全相同。取消订阅只表示读者离开，不撤销定义，也不删除实体。`watch` 是状态流，不能依赖它逐次交付业务事件。

组合投影的依赖图必须无环，注册时检查。定义哈希除本地算子和依赖的 Trait、Impl 修订外，还要包含直接上游的定义哈希，沿图传递。按依赖顺序维护同一目标的各级结果，同批净变化算完才发布。业务引用允许成环，不影响这个约束。

投影的维护策略与读接口分开。常驻索引随提交维护；如需支持按需维护，遵循以下约束：

* **保活**：常驻声明、活动订阅以及被它们依赖的上游投影都要保留。`sys/backlinks` 和已启用的搜索倒排是常驻索引的例子。
* **恢复**：若休眠时的根、依赖修订和中间状态仍可用，按差异补算；否则重建，不能从一串已失效的哈希恢复。就绪前不得把缺失的索引冒充空集合。树节点的存活另见 [014](014-gc.md)。
* **心跳与身份：** 根的变化唤醒管道，本地写入与远端同步走同一路径：写进来一批块，就有一个新根，常驻投影的树在同一次提交里更新；按拓扑深度批处理，输出不变时早停。`ProjNamespace = 名字 + 定义哈希`（涵盖算子定义，以及它依赖的 Trait 与 Impl 各自的修订），只有这几条定义变了才切新命名空间，别处的修改不惊动它；**后台重建期间旧命名空间继续服务读取，建好后在一次提交里把新树挂上根**，用户不会看到空白页。

### 10.6 验算：思维导图

导图需要的数据里，子节点及其顺序、标题、折叠角标归投影；哪些节点展开归视图实例；坐标归宿主布局。只显示直接子节点数。以下伪代码推演带依赖追踪的 `get(ref)`，不表示当前沙箱可以查库。

```lua
projection "std/tree_children" {
  from = "std/Tree@1",
  flat_map = function(parent)                  -- 遍历自己的字段：合法
    local rows = {}
    for i, ref in ipairs(parent.Tree.children) do
      local c = get(ref) or {}                -- 目标暂缺时仍记录依赖
      rows[#rows + 1] = {
        key   = { parent.id, i },             -- 前缀 = 父节点
        value = { id = ref,
                  title = c.Titled and c.Titled.title or (c.HasText and c.HasText.body:sub(1, 40)),
                  child_count = c.Tree and #c.Tree.children or 0,
                  done = c.Checkable and c.Checkable.done },
      }
    end
    return rows
  end,
  index = true,
}
```

* **打开：** 每一层对所有已展开节点做一次批量前缀 `range` 并 `watch`，展开 4 层就是 4 次调用；没展开的子树成本为零，只显示 `child_count`。递归由"用户展开"按需驱动，而不是由管道计算。
* **改标题：** 子节点写入新块 → 父节点的 `flat_map` 因 `get` 依赖被重算 → 只有那一行 `-1/+1` → 落在被 watch 的父节点前缀里 → 只重绘一个节点。拖动节点、远端同步走同一路径。
* **顺带得到：** 节点可以是任何实现了相应 Trait 的类型；大纲视图读同一条投影；一个节点可以挂在多棵树下，改一处处处更新。

### 10.7 换一个出口：写回去的管线

**设计稿，以下为伪代码。** 整理数据是一项显式启动的作业。输入来自已注册投影的指定窗口或已选实体 ID，按同一快照固定本次输入和来源版本。作业可以进一步筛选这批输入，不能经 `query` 提交写入，也不能让订阅刷新触发副作用。例中的投影名仅作示意：

```lua
pipeline "untagged-notes" {
  from   = "notes/taggable",  -- 具名投影，覆盖值含 id、正文和现有标签
  filter = function(t) return #t.tags == 0 end,
  ask    = { prompt = "给这条笔记打 1-3 个主题标签", returns = { tags = "[text]" } },
  map    = function(t, out)
    return call(t.id, "std/Tagged@1", "set_tags", { tags = out.tags })
  end,
}
```

不需要新原语。`from`、`filter`、`map` 照旧是只看一条记录的纯函数；`map` 返回的不是索引行，而是想做的写入：`call(...)` 或 `construct(...)`，只是一份描述，不会当场执行。

**`ask` 让模型成为算子。** 它不是 Lua 函数，是 runtime 的一级：把记录批量送给模型，按 `returns` 声明的类型校验输出，再交给下一级。前后的 Lua 照旧是纯函数，沙箱里依然没有网络。AI 写的是这十行，而不是把三千条笔记读进上下文；数据不动，只在需要判断的地方调用模型。这是结构化数据比一堆 Markdown 更适合 AI 的地方：读的是投影，写的是有类型的方法，格式坏不了。

#### 外面的一级：模型、脚本、人

模型只是“这一步要请外面帮忙”的一种情况。扫描件要 OCR，PDF 要解析，一批数字要交给 pandas，这些都在沙箱之外，而且不该进沙箱。所以 `ask` 不限定是模型，`to` 写明由谁来做：

```lua
pipeline "ocr-scans" {
  from   = "me.docs/awaiting_ocr", -- 具名投影，覆盖值含 id 和待处理的扫描件引用
  ask    = {
    to      = "ocr",                                        -- model、某个外部工具的名字，或 human
    sends   = function(t) return { image = t.Scanned.blob } end,  -- 只送出这些字段
    returns = { text = "text", lang = "text?" },
  },
  map    = function(t, out)
    return call(t.id, "std/HasText@1", "set_body", { body = out.text })
  end,
}
```

管线跑到 `ask` 就停下，成为一个**作业**：每条记录经 `sends` 算出一个待办项，等外面交回结果。`to = "model"` 由获授权的模型执行者领取，`to = "human"` 交给宿主的审阅界面，其他名字等对应客户端来领。投影求值不调用模型。领取和提交的接口设想如下（§12）：

| 接口 | 作用 |
| --- | --- |
| `jobs.claim(to, limit)` | 领一批待办项，可以长轮询 |
| `jobs.submit(item, result)` | 交回结果，按 `returns` 校验；按项幂等，重复提交无害 |
| `jobs.fail(item, reason)` | 这一项做不了 |

一个 Python 脚本因此就是一个循环：领、算、交。交回的结果格式不对，只有那一项失败，不影响整个作业。全部交齐，或者决定不再等了，后面的 `map` 接着跑，写入落进一份草稿。

**是外面来领，而不是 Synap 回调。** 回调意味着节点主动连向外部：要知道工具的地址、处理认证、能出网，工具还得是一个常驻的服务，到了手机上这条路完全不通。反过来由外面来领，Synap 就永远不主动向外调用，也不执行任何外部代码：脚本只是又一个客户端，桌面上跑起来就行，不用部署。手机上没有谁来领 `ocr` 的活，作业就挂着，`describe` 会显示“40 项在等 ocr”；内置 AI 面板只领 `model` 的活。

**分工因此很清楚。** 脚本当然可以自己查投影、自己调 `call`，但那样它就得认识 Schema、Trait 和方法名。放进管线以后，选哪些记录（`filter`）、写回哪里（`map`）、草稿、审阅与应用都由 Synap 负责；脚本只是一个有类型的函数，`{ image } → { text, lang }`，跨库、跨插件都能复用，写管线的 AI 也不用关心 OCR 怎么做。`sends` 同时是隐私边界：模型、脚本或别人只看得到声明要送出去的字段。

作业的几条规矩：

* **作业是本机的中间态，不同步。** 它的结果写进草稿，应用之后才变成 main 里的块；作业本身存在本机，重启后能接着等。
* **大文件不进待办项。** `sends` 里放 blob 引用，外部工具凭引用另取，作业本身保持很小。
* **能取消，也能部分应用。** 作业随时可以取消；已经交回的那部分可以先写进草稿。

**确定性的界线由此画清。** 投影与迁移要在每台设备上各自重算，结果必须一样，所以不能有 `ask`，写了就加载报错。写回去的管线只跑一次，结果冻结成块再同步出去，块本身就是真相，没有人需要重算它，所以可以包含不确定的步骤，无论这一步是模型、脚本还是人。

#### 结果先进草稿

管线跑完不直接写库。`map` 产出的每一条写入照常走唯一的写入通路，沙箱校验一条不少，只是写进的是一份草稿：库的一个分身。人或调用它的 AI 看过草稿里的变更集，再决定应用还是丢掉。这和插件安装（§6.2）、明文导入（§6.7）是同一件事，见 §13。

---

## 11. 插件运行环境

* **纯函数沙箱：** Luau（经 `mlua`，锁定 0.748），只解释执行，不用 JIT。全局名按白名单开放，屏蔽时间、随机数、文件 IO 等非确定性接口，标准库只读；需要时间的地方由 runtime 以参数注入（写入时的 `Hlc`）。整理数据时真正缺的通常不是 Python，而是几个纯函数：正则、日期解析、分词、数值统计，它们作为宿主函数加进沙箱。沙箱之外的计算（模型、外部脚本、人）经 `ask` 接进一次性管线，它是 runtime 的一级，不是沙箱里的函数（§10.7）。
* **语言版本由运行时锁定。** Luau 会继续演进，所以版本钉在 `Cargo.lock` 里，分析器用同一版。升级它等于换语言，要重新核对旧定义的结果，规则见下文「换过一次 VM」。
* **每次调用有预算。** 工作量默认 5000 万单位，每次调用、返回、循环回边和模式匹配步记 1，`#`、`..`、`^` 各记两到四，标准库按处理的数据每 KiB 再记 1；堆上限 128 MiB；源码上限 1 MiB。计数只取决于源码和输入，与墙钟和线程数无关。超限只让这一次调用失败，插件里的 `pcall` 拦不住，解释器随后照常可用。
* **宿主 API 带版本：** 会变的还有本文定义的写法（`schema`、`component`、`impl`、`from`、`get`……）。插件声明自己依赖的宿主 API 版本，引擎为旧版本保留兼容层，或者明确拒绝加载并说明原因，不能悄悄出错。原型期 API 有破坏性修改时，走 §6.7 的导出、改写、导入。
* **作者要写的东西，汇总：**

| 位置 | 函数 | 何时调用 |
| --- | --- | --- |
| 组件 | `construct` / `merge`（可选，覆盖内置策略） / `upgrade` | 创建 / 分叉收敛 / 升级迁移 |
| Impl | `extract` + 每个写方法 | Trait 值更新 / 派发写动作 |
| Schema | `construct(args, ctx)` + `args` 声明、私有 action、`upgrade` | 新建 / 同上 |
| 投影 | 算子闭包（只看一条记录） | Delta 流过时 |
| 写回去的管线 | 同样的算子闭包，`map` 返回写入描述 | 只跑一次，写进草稿 |

  每一项都是"针对一条记录的纯函数"；写路径的 `ctx.now` 是唯一被注入的值。遍历、增量、合并、缓存、索引、游标全部由 runtime 承担——原语少、靠组合，AI 只需学会这一种写法。

  旧设计中的四层契约（decode / resolve / extract / action）对应关系：decode 由 runtime 原生完成；resolve 变成按组件委托的 merge；extract 归 Impl；action 拆为 Trait 写方法（公开）与 Schema 私有 action。
* **写入通路只有一条：** 任何写入——UI、外部工具、AI——都表达为 `(EntityId, TraitId, method, args)` 或 `(SchemaId, Construct, args)`，经沙箱执行后生成新 Block。读取通路也只有一条：`get` / `range` / `watch`。

### 换过一次 VM：LuaJIT 到 Luau

早期原型用 LuaJIT。换成 Luau 之后只有这一台 VM，旧的不再随程序发行。

**除了下面列出的写法，已有的库和插件不用改。** 定义的规范字节、修订和重建出的投影与换之前相同；数字转文本、`%` 与 `^` 的舍入、`table.sort` 的并列次序、字符串排序、多重赋值的写入次序都按旧结果保持，`__len` 对表仍不起作用。送进 VM 的文本为此有少量改写，不改行号，也不写回库。`crates/synap-runtime/tests/fixtures/luajit/` 是旧 VM 实际跑出的样本，测试拿它对照。

**少数写法不再接受，** 不会带着不同的含义留在库里。前六行在装载时按行列拒绝，后三行要看运行时的值，在那次调用里报错：

| 写法 | 改成 |
| --- | --- |
| 跳到循环体末尾以外的 `goto` | `break`、提前返回或拆成函数。跳到末尾的 `goto continue` 仍可用 |
| 弱表（`__mode`） | 普通表。弱表的内容取决于回收时机，结果不确定 |
| 调用的 `(` 另起一行 | 和被调用者写在同一行，或在前面加 `;` |
| `__synap` 开头的名字 | 换名，它们归宿主 |
| 非 ASCII 的方法名和类型名 | 用 `["名字"]`，或换名。变量名仍可用中文 |
| 表里同一个键写两次，前一次不是常量、后一次是：`{ x = f(), x = 1 }` | 去掉一处。旧版留下 `f()`，Luau 留下 1 |
| 同上，但前一个键是算出来的：`{ [k] = v, x = 1 }` 而 `k` 恰好是 `"x"` | 把算出来的键写在最后 |
| `for` 的步长是 0 | 旧版一直循环，Luau 一次也不执行。先判断步长 |
| 对中间有 `nil` 的数组取长度：`#`，以及不给终点的 `table.concat`、`unpack`、`table.insert` 等 | 先去掉空项，或自己计数。这种数组有不止一个合法长度，`#{1, nil, 3}` 旧版得 1，Luau 得 3 |

**以下结果不同，没有沿用旧的：**

* VM 自己的报错措辞。
* 绝对值小于约 1e-19 或大于约 3e38 的数转成文本，约三万分之一第 14 位差 1。旧版在这个范围里舍入有误差。
* `%.2f` 这类格式打印约 1e-153 以下的数，旧版印出一长串错误的数字，现在是 `0.00`。
* `pcall` 嵌套自己约 200 层就停，旧版约 5000 层。
* 改写标准库（如 `table.insert = nil`）现在报错，旧版允许。
* 快用满内存或工作量上限的调用，两版到达上限的时机不同。

**旧版设备读不了新写法。** 严格模式记在定义字节里，旧版会把这样的定义逐条列为无法加载；没写 `--!strict` 但用了类型或新语法的插件，在旧版上整个停用。两种情况都不改动数据，升级后恢复。所以先升级同一个库的全部设备，再把这样的插件应用到 main。

---

## 12. 对外：几个通用工具，加上自省

每个 Trait 的写方法都有签名和文档，读取形状 + 实现表 + `sys/backlinks` 构成完整的类型化上下文。但不把每个写方法都生成为一个 MCP tool：插件一多，工具就有几百个，会撑爆 AI 的工具列表，也违背少原语。对外（见 008）只给固定的几个通用工具：

| 工具 | 作用 |
| --- | --- |
| `status` | 查看节点与库的状态 |
| `describe` | 查看插件、Schema、构造参数、组件、Trait、方法签名、投影、文档与诊断 |
| `get` | 读单个实体，或同根批读一组实体并对照预期版本 |
| `search` | 用文本检索搜索投影收录的资料，不接受任意字段条件 |
| `recall`（仅节点 MCP 实验） | 用问题或来源实体找相关证据，返回原文及发现路径。可选决策评分，不执行写入，不参与草稿重放 |
| `query` | 只读已注册投影。按前缀读覆盖值，或指定 `window` 分页、读区间、看前后文（§10.4） |
| `draft` | 开草稿、原子批量写入（`batch`）、看变更集、退回几步、应用、丢弃（§13） |
| `call` / `construct` | 调用 Trait 写方法，或构造新实体 |
| `attach` | 通过已声明的能力载体给已有实体新建挂载实体 B：`{entity, trait, schema?, args?, draft?}`，`entity` 是来源 A，返回 B 的 ID；A 不变。`schema` 只用于消歧，`args` 省略时为 `{}` |
| `plugin` | 安装一组定义：校验大版本（§6.1），在草稿里迁移（§6.2） |

App HTTP 的 `POST /v1/entities/{id}/attachments` 与 `synap-node attach` 走同一套规则；本地 FFI 的独立接口未新增 attach。批量写入支持 `op: "attach"`（§13.5）。

明文导出与导入（§6.7）、独立历史读取、管线领用 `jobs`（§10.7 的设计）不在当前 MCP 工具清单里。

**先分清两个问题：库里能做什么，某条数据现在是什么。** 前者读元数据：App 先取 `catalog`，再按需取 Schema、Trait、投影详情；Agent 用 `describe` 一次拿到同一批定义的详情、组件和一份可试装的插件示例。后者用 `query` 读投影的覆盖值，用 `get` 读实体实际具备的能力。不把实体逐条塞进 `describe`，也不让 App 解析给 Agent 的写作指南。

一次自省只选一个目标：省略 `draft` 就读 main，给 ID 就读那份草稿。定义、构造签名、实体数和版本统计都按这个目标解释；`issues` 是引擎诊断，不是草稿独立的问题日志。分别发出的两次请求可以看到不同的时刻。`construct.args` 是调用者可提供的参数，不是存储字段；没有签名时不猜参数。Trait 声明的方法也不是每个实体的写权限证明（见 [011 §2](011-default-view.md#二接口与证据边界)）。

对写插件的 Agent，自举的验收是能从空库拿到示例，在草稿中装上，再仅靠该草稿的 `describe` 找到构造参数、Trait 方法签名和投影名，实际创建、修改、查回一条记录。定义的发现不需要新工具；没有注册投影的实体也不会凭空得到一个查询入口。

内置 AI 和 MCP 共享工具契约。内置 AI 可以直接访问进程内的库，也可以经 HTTP 调用，仍受只读、指定草稿和发布审阅策略约束。脚本与 App 走各自的接口，共用同一套构造、写方法和草稿语义；窗口与订阅能力见 [008 §六](008-synap-node.md#六两套网络接口app-与-ai)。

按 [015 的设计](015-records-and-attachments.md#从同一条记录发起操作)，让 Agent 和 App 都能发现“基于 A 新建 B”，需要把来源要求、参数绑定和关联投影的读法公开给两者。它们属于插件的声明，不靠提示词补齐，也不把 A 和 B 之间的业务关系硬编码进工具。

---

## 13. 草稿：先做，看过再应用

AI 改一批数据，装一个新版本的插件，导入一份改过的明文，都想先看到结果再决定要不要。过去这件事有三套做法：插件安装有试运行，导入有 `--dry-run`，迁移有预演。它们各算各的，给出的只是一份报告；真正执行时再从头算一遍，看到的和执行的未必是同一件事。

草稿把三者合成一件事：**写操作照常执行，只是写进库的一个分身；看过了，再让分身变成库。** 不另做一套只出报告的模拟，草稿里跑的就是真正的写入通路。

### 13.1 草稿是一个根

库在某一刻的全部状态（每个实体的 Head、拥有哪些块、生效哪些定义、每个投影的行）是一组按内容寻址的树，根记录把它们串起来（005 §2）。树的节点只增不改：写一次，只沿着从叶子到根的那条路径写几个新节点，其余节点新旧两个根共用。所以旧根一直完整有效，它看到的是写之前的世界。

草稿就是另一个根：

```mermaid
flowchart LR
  MAIN[main 的根] --> SHARED[没改过的节点<br/>两边共用]
  DRAFT[草稿的根] --> SHARED
  DRAFT --> NEW[草稿里改过的那几条路径]
```

* **开草稿**：记下 main 当前的根，作为草稿的 `base`。什么都不复制。
* **在草稿里写**：所有写工具带上 `draft`，写入照常走沙箱和写入通路，新节点挂在草稿的根上；main 看不到任何变化。
* **在草稿里读**：`get`、`query`、`describe` 带上 `draft`，从草稿的根往下读，看到的就是“库加上这些改动以后”的样子，包括草稿里装的新定义和迁移后的实体。
* **丢弃**：忘掉这个根，它独占的节点交给回收（005 §6）。

草稿开出来以后就不再跟着 main 走，像 git 的分离头：它看到的永远是开出那一刻的库，加上自己的改动。

### 13.2 草稿里记下了什么

草稿除了根，还有一份**操作日志**，每一步一条：

| 记 | 为什么 |
| --- | --- |
| 工具与参数 | 重放靠它（§13.3） |
| 成功，或报错原文 | 报错的那一步不改变根，草稿照常能接着用 |
| 新建实体的 id | 后面的步骤会引用它，重放时沿用同一个 |
| `ask` 交回的结果 | 模型、脚本、人的输出不能重新要一遍 |
| 读过、写过的实体，读过的投影 | 重放时判断要不要提醒（§13.3） |
| 这一步之后的根 | 退回任意一步只是换一个根，不用重算 |

**变更集**就是草稿给人看的那一面：`base` 和草稿的根一比，加上操作日志。

```json
{
  "draft": "d1", "main_moved": false,
  "steps": [ { "tool": "plugin", "ok": true }, { "tool": "construct", "ok": false, "error": "…" } ],
  "definitions": [ { "key": "schema me.book/book", "from": "@1", "to": "@2", "kind": "major" } ],
  "migration": { "migrated": 31, "failed": [ { "entity": "…", "error": "…", "record": {} } ] },
  "entities": { "created": 2, "changed": 31, "deleted": 0, "sample": [ { "id": "…", "before": {}, "after": {} } ] },
  "projections": [ { "name": "me.book/reading", "added": 2, "removed": 0, "first": [] } ]
}
```

数量是精确的，样本只给前几条，要看全部就在草稿里翻页去读。迁移失败的实体附上原始记录：写 `upgrade` 最需要看的就是真实的旧数据长什么样。比较两个根只走变了的路径，改了三百条，就只看三百条附近的节点，库再大也一样便宜。

### 13.3 应用：只做快进

应用的规则只有一条：**草稿的 `base` 必须就是 main 现在的根。** 满足就把 main 换成草稿的根，一次提交，投影树已经是对的，直接沿用。这是 git 的 fast-forward。

草稿开着的时候 main 动了（别的设备同步过来、你在界面上点了一下、另一份草稿先应用了），就先 **rebase**：从 main 现在的根重新开出草稿，把操作日志从头逐条重放一遍。

```mermaid
flowchart LR
  A[apply] --> Q{base 是 main 现在的根？}
  Q -->|是| FF[换根]
  Q -->|否| RB[从 main 现在的根<br/>逐条重放操作日志]
  RB --> C{干净吗？}
  C -->|是| FF
  C -->|有提醒或报错| BACK[停下，交回给 AI 或人]
```

重放的不是差异，而是操作本身：`construct`、`attach`、`call`、`delete`、`batch`、`plugin`。每一条在新的 main 上重新走一遍构造函数、写方法、兼容性检查与迁移，所以结果在语义上一定成立；草稿开出之后 main 上新建的实体，也会被重放的那次插件安装一起迁移。新实体的 id 与 `ask` 的结果沿用日志里的，时间戳重新取。

重放的结果分三种：

| 结果 | 含义 | 接下来 |
| --- | --- | --- |
| 干净 | 每一步都成功，草稿读过、写过的实体 main 都没碰过 | 直接快进 |
| 提醒 | 某一步成功了，但它读过或写过的实体，main 在这期间改过 | 停下。比如“你是照着旧正文打的标签，用户刚改了正文” |
| 报错 | 某一步在新的 main 上失败了：实体被删了、写方法拒绝了、定义冲突 | 停下，改掉或删掉这一步，再重放 |

不做按字段的三方合并。拼字段会得出两边都没见过的组合，而重放得到的永远是写方法在某个真实状态上算出来的结果。合并与冲突中心留给同步带来的多 Head（§5），那是另一件事。“读过”也记进日志，所以跨实体的矛盾（草稿因为 A 在而删了 B，同时有人删了 A）会在重放时被提醒出来。

引擎是单线程的，重放和换根之间不会插进别的写入。默认的 `apply` 就是“必要时重放，干净就快进”；`apply { rebase = false }` 在 main 动过时直接拒绝。

**应用之后不撤销。** 应用进 main 的块随时可能同步出去，收不回来；“落了库就只能再写一次”这一点和草稿无关。main 的根历史会留一段（005 §6），以后可以在这上面做本机的回看，但 v1 不提供撤销已应用的草稿。在应用之前，退回任意一步、丢掉重来，都是免费的。

### 13.4 怎么用

* **不带 `draft` 的写直接进 main。** 你在界面上勾掉一个待办，脚本写一条记录，都和以前一样。
* **草稿 ID 是每次调用的显式目标，不是会话当前分支。** `draft {action:"open"}` 返回 `id`；`describe`、`get`、`query`、`search`、节点上的 `recall`、`construct`、`attach`、`call` 与安装插件用 `draft: id` 指定目标。草稿自身的操作（如 `changeset`、`undo`、`batch`、`apply`、`discard`）用 `id` 指明操作哪一份。多个调用方不会替彼此切换目标。
* **发布要指明审过哪一版。** 把 `changeset` 返回的草稿 `root` 原样作为 `apply` 的 `expected_root`。草稿变了要重新审阅；main 移动是另一件事，见 §13.3。`applied: false` 不是发布成功。
* **插件检查、暂存、发布是三个意图，不是三套安装器。** 不带 `install`：在临时草稿检查后丢弃，不修改调用方的草稿。`install: true, draft: id`：只暂存进已有草稿，可以自省、试数据、撤销；`install: true` 而不带草稿：临时草稿安装成功后直接应用到 main。
* **导入、写回去的管线同理。** `import` 写进草稿，管线的 `map` 写进草稿。
* **外部批量写入走 `draft.batch`。** 脚本负责解析和映射；Synap 负责依赖绑定、校验和整批写入。详见 §13.5。

规矩几条：草稿只在本机，不同步，也不收同步；同时开着的草稿有数量上限，久不动的会过期；草稿之间不合并，想要两份草稿的改动，就在一份应用之后，让另一份 rebase。

### 13.5 批量写入：`draft.batch`

导入一段外部对话时，调用方本来要先创建会话，接住实体 ID，再逐条创建消息。只把这些请求打包发过去并不够：中途失败会留下一半对话。`batch` 是现有 `draft` 的一个操作，不另设 `stage`、导入事务或脚本执行入口。

输入是一个已有的草稿 ID 和一份有大小上限（256 个操作）的有序操作列表，支持 `construct`、`attach`、Trait `call` 和 `delete`。每个操作是 `{ op, schema?, entity?, trait?, method?, args?, bind? }`：`construct` 带 `schema` 与 `args`，`attach` 带 `entity`（来源 A 的 UUID 或本批已绑定的名字）、`trait`、可选 `schema` 与 `args`，`call` 带 `entity`、`trait`、`method` 与 `args`；`delete` 带 `entity`（实体 ID 或本批已绑定的名字）。`construct` 和 `attach` 可用 `bind` 给新建实体起批内名，后续步骤用 `{"$batch": name}` 拿到它的实体 ID 字符串——怎么用由构造/写方法决定，通常是 `synap.ref(id)` 转成引用。名字只在本批有效，不入库，不允许重名、前向引用或跨批引用。到库里已存在实体的引用直接写 `{"$ref": id}`，与其它参数的写法一致。绑定后的参数仍按原签名校验，不绕过 Schema 或 Trait；`attach` 同样遵守 `provides`、`requires`、`subject` 不可覆盖和承诺能力校验。例：先构造 `chat/session@1`，命名为 `session`，再构造八条 `chat/message@1`，每条都用 `{"session": {"$batch": "session"}}` 传会话参数，`construct` 里用 `synap.ref` 转成引用。

Ingest 模式下，包含成功删除步骤的草稿进入人工审阅，即使同一草稿先创建再删除导致净删除计数为零。自动应用仅发布审查过的草稿根，期间草稿发生修改则交回审阅。

成功返回 `{"results": [{"index", "entity"}]}`，按操作顺序列出各步的目标实体 ID。整批作为一个草稿步骤提交（工具名为 `batch`），`changeset` 可审阅这批改动，`undo` 一步撤掉整批。

* **成功：** 按顺序执行，后一步可使用前一步的结果。整批作为一个草稿步骤提交（工具名为 `batch`），返回各步结果和新建实体 ID；`changeset` 可审阅这批改动，`undo` 一步撤掉整批。
* **失败：** 返回 `batch op N: 原因`，N 是失败操作的位置。草稿的根不推进，之前已有的改动保留；失败的尝试记一步 `ok: false` 的 `batch` 日志（与单个写操作的失败记录同一惯例），不会留下部分结果供后续操作引用。
* **发布：** `batch` 不动 main，只有 `apply` 才发布。按 §13.3 重放时，沿用已分配的实体 ID，仍以整批为单位，不重新调用外部脚本。若计划依赖外部脚本对草稿快照的判断，调用方应使用 `apply { rebase = false }`；main 已移动就重新读取、计算，而不是只重放写操作。

Python 通过 API 提交结构化计划；Bash 通过 CLI 从 stdin 交同形 JSON、从 stdout 取结构化结果。第一版不需要流式协议、二进制附件、Lua 脚本或节点回调。原子性也不等于幂等：请求超时后的重试和同一来源数据的重导是两个问题，不能把再次提交同一计划当成安全重试。
