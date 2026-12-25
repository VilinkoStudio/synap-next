# 012 UI 组合、匹配与声明式视图

> **状态：** 当前原型已接通 Lua `view` / `ui.*`、安装期校验和 Flutter 渲染。是否长期维护这套自研声明式 UI 仍未决定。第 5、6 节供现有插件查阅。

`View` 描述一条记录或投影行在给定空间里如何呈现。宿主决定在哪里选哪个视图；选中后怎样画，是另一项技术选择。即使没有定制视图，用户也应能通过[默认视图](011-default-view.md)阅读和操作数据。

---

## 一、目标与三层金字塔

以冲煮记录为例。一杯咖啡可以用默认卡框显示。只想在行尾加评分，就让视图匹配提供评分值的投影行，接管 `trail` 槽。谁实现星级控件、如何分发这份视图，可以单独决定。

| 层次 | 负责什么 | 当前边界 |
| --- | --- | --- |
| 默认显示 | 在没有专用视图时展示数据，提供可用操作 | 宿主提供卡框、标准容器和基础部件，数据插件无需附带 UI |
| 定制视图 | 指定适用的目标、槽位和密度 | 当前原型可以安装 Lua `view`，用已有部件组合卡片、绑定动作 |
| 宿主部件 | 实现布局、绘制与输入 | 随客户端发行。原型没有让插件注册任意绘制代码的入口 |

**开闭原则的检验方法**：在同样提供数值序列的前提下，把咖啡曲线换成体重趋势，只要换视图绑定，布局器和匹配器无需添加业务分支。若新增一种宿主不会画的图，就要实现新的绘制部件。要从 `ui.*` 调用它，还得同时扩展 Lua 构造器、安装期校验和客户端解释器。

当前原型允许只装插件就改变界面，代价是安装端和客户端要共同维护一套词表。即使以后改用随客户端发行的视图，仍可以沿用匹配与递归规则。这些规则只管页面里的内容。Flutter 壳上的页面列表不递归渲染。这些规则也不能让设备学会一种新的绘制方式。

---

## 二、核心骨架：唯一卡框 × 四档密度 × 两层交替递归

集合从具名投影取得行，单条记录的详情也可以直接读取实体。行可能是聚合结果，未必对应某个实体。视图读取投影覆盖值或已抽取的 Trait，通过 Trait 方法写回，通过 Schema 构造新实体。

### 1. 容器分配空间，用密度表达布局约束

容器把当前行和密度交给渲染器。密度只表示可用空间，不指定业务类型或某个视图插件。`root` 在四档密度下都可接管；下表列出使用默认卡框时开放的槽位。

| 密度 | 典型场景 | 可见的槽位 |
| --- | --- | --- |
| `chip` | 正文内联引用、反向链接角标 | `lead` · `title` |
| `row` | 树、大纲、列表、时间线的一行 | `lead` · `title` · `meta` · `trail` |
| `card` | 瀑布流、网格、看板卡片、流内嵌集合 | 上述全部 + `body`（摘要）· `media` · `figures` · `children`（紧凑预览） |
| `page` | 打开该实体的主画布（详情栈） | 全部 + `body`（全文）+ **`children`（完整可滚动容器）** |

工作区导航不是其中任何一档。它是壳列出的页面。内容侧只消掉两个容易另起炉灶的说法：

- **详情不是另一套机制**，只是同一个实体在详情栈里以 `page` 密度呈现；
- **摘要不是新形态**，只是一个集合实体在情景或文档里被分配了 `card` 密度。

### 2. 八槽卡框（Frame）与容量预算

宿主提供**唯一一副默认卡框**。`root` 代表整张卡或整页；未被整卡接管时，卡框在内部开启 8 个固定语义槽位：

| 槽位 | 排他 / 叠放 | 容量预算 | 典型来源 |
| --- | --- | --- | --- |
| `lead` | 排他 | 1 个小控件 | `Checkable` 复选框、类型图标、缩略图 |
| `title` | 排他 | 1～2 行 | `Titled.title`，缺省回退正文首行或短 ID（[011 §3](011-default-view.md#三详情页page-密度)） |
| `meta` | 叠放 | 单行，溢出折为 `+N` | `Temporal` 时间、`Tagged` 标签、未知 Trait 折叠标签 |
| `body` | 排他 | `card` 限高摘要，`page` 全文 | `HasText.body` 或领域自定义正文视图 |
| `media` | 排他 | 1 块媒体区 | 图片、附件预览 |
| `figures` | 叠放 | 最多 3～4 项量化指标 | `Metric` 数值、金额、进度条 |
| `trail` | 排他 | 1 个状态或快捷控件 | 评分星级、`Attention` 徽标、主状态 |
| `children` | 叠放 | `card` 限前 k 项预览，`page` 完整区 | `Tree`、`Context`、视图集合，以及宿主的反向链接区 |

表中的「叠放」指槽位能容纳多项内容。当前客户端每个槽位至多选中一个插件视图；`meta`、`figures` 和 `children` 还可与宿主内容并列。两个插件都提供 `figures` 时，按第 3 节的优先级选一个，不把两棵视图树自动拼接。

局部接管保留卡框和其他槽位。`root` 命中时替换整个卡框，卡面、内边距和框内的快捷操作不会自动保留。只想加评分时优先用 `trail`；只有需要重排全部内容时再用 `root`。

### 3. 卡框与容器的分工

1. **能力与排法分开。** `Checkable` 表示可以勾选。同一批待办既能排成列表，也能按完成状态分列，换布局不改变实体能力。
2. **卡框排列一条记录的内容，容器排列一组同级项。** 宿主容器从 `RangeStore` 的投影窗口取得行，按布局分配空间与密度。卡框再决定标题、指标和动作的位置。子项的密度由容器或显式配置决定，不必每层降低一档。

### 4. 何时重新匹配视图

```mermaid
flowchart LR
  P["具名投影窗口"] --> C["宿主容器：排布行、分配密度"]
  C --> M{"按目标、密度、槽位匹配"}
  E["实体及其 Trait"] --> M
  M -->|命中 root| R["整卡或整页视图"]
  M -->|其余情况| F["默认卡框：逐槽选择或回退"]
  R --> V["在当前目标内组合部件"]
  F --> V
  V -->|普通子部件| V
  V -->|显式嵌入另一实体| E
  V -->|嵌入集合| P
```

**组件递归**沿用当前目标。`ui.col` 里的 `ui.section` 再包含 `ui.sparkline`，三者使用同一份数据。曲线是宿主绘制的叶子节点，不触发新的 Trait 匹配。

**目标递归**会重新匹配。原型的 `ui.embed` 显式读取一个引用指向的实体，用指定密度展示它；`ui.container` 订阅一条具名投影，为窗口里的每一行重新选择视图。父视图无需知道子项的插件名。普通 `ref` 不自动展开；[挂载预览](015-records-and-attachments.md)使用投影行，不逐行读取实体。

防环只检查当前展开路径。A 的两处都引用 B，可以各自展开 B；B 再指向 A 时只留打开 A 的链接。当前解释器对嵌入实体和容器共用深度上限（默认 6），到达上限后就地提示。

---

## 三、UI 匹配运行时：从紧耦合到松耦合的分层接管

内核的 Lua 类型系统是**一对一确定性实现表** `(TraitId, SchemaId) → Impl`；而客户端的 UI 匹配运行时是一套类似 CSS 选择器的**多候选槽位解析器**。两者哲学同源，但运行时职责完全分开。

### 1. 五级特异性阶梯

客户端用 `catalog.views` 建立匹配索引。先检查密度是否允许该槽位、视图是否支持该密度，再要求 `match` 中的条件全部成立。对同一槽位的候选按以下次序选择：

1. **显式指定（Pinned Lens）**：被用户选定且仍满足条件的视图；
2. **Schema 或投影**：绑定具体 `schema` 或 `projection` 的视图；
3. **多 Trait**：同时要求多个 Trait 的视图；
4. **单 Trait**：只要求一个 Trait 的视图，包括插件定义的 Trait；
5. **宿主默认显示**：没有匹配的视图时，使用[默认卡框及其部件](011-default-view.md)。

当前客户端同级优先选要求更多 Trait 的视图，再比较 Schema 和投影约束，同分按视图 ID 排序。选「默认八槽卡框」会跳过插件匹配。视图被移除后，刷新目录可选中其余候选；已选视图的描述加载失败时，当前槽位直接显示默认内容。

实体页的 `page` 密度根视图也走这套匹配。选中后，`viewInfo` 返回标准渲染树；页签条和「更多创建」只看这棵树里的显式声明，见 [§6.6](#6-页面根上的页签与菜单可选声明)。

### 2. 什么时候按投影匹配，什么时候按 Trait 匹配

`match.projection` 适合为一个已知的投影定制行；`match.traits` 适合让不同类型共用相同的部件。投影的 `from` 约束输入，`map` 决定行实际带出什么。只有一个同名的 `rating` 或 `done` 字段，不能证明该行对应的实体具备某个 Trait。

[冲煮数据插件](../evals/plugins/coffee.lua)和[冲煮手记](../evals/plugins/coffee_journal.lua)展示了这一区别：

| 位置 | 匹配依据 | 视图能读什么 |
| --- | --- | --- |
| 列表 `row` | `coffee/recent` 投影 | `title` 显示配方，`trail` 读 `row.rating`；其他槽继续用卡框 |
| 卡片 `card` | 同一投影 | `root` 从 `row.curve` 取曲线，读行时不必再取实体 |
| 详情 `page` | 同时具备 `coffee/Brew@1` 和 `std/HasText@1` | `root` 读 `Brew.curve` 和 `HasText.body`，与从哪个列表进入无关 |

若投影显式提供了 Trait 覆盖值，行也可以匹配相应的 Trait 视图。当前宿主还对 `std/attachments` 和工作区待办等内置投影做了专门适配。新增领域投影应明确提供所需数据，避免让宿主按投影名猜测能力。

---

## 四、顺序与聚合：顺序归记录，聚合归编辑

以下是聚合交互的设计目标。真实记录往往是穿插的（`21:00 实验 A → 21:05 记一条待办 → 21:10 实验 B → 21:12 写两段思路`）。一条记录同时处于两种秩序中：写下它的时间与上下文，以及它所属的主题。

如果让容器在排版层自动把实验 A、B、C 挪到一起吸成一张图，要么刚敲回车的新记录从眼前“嗖”地消失被吸回上方，要么时间线碎成满屏幽灵跳转刻度。因此规定**容器绝不擅自搬运改变记录顺序**，按关系的来源分三档处理：

| 关系来源 | UI 处理方式 | 是否自动 | 例子 |
| --- | --- | --- | --- |
| **物理相邻**：紧挨着的同类项 | **温和折叠**：只缩合显示（如 `+2 条待办`），不改顺序，点开即原位展开 | 自动 | 连续随手记的三条待办 |
| **显式引用**：写入时即挂上的 `ref` | **原位线索**：在流中画连接线或层级缩进；点开按连续正文或树阅读 | 自动（关系本在数据中） | 续写链（`Continuation`）、父子树（`Tree`） |
| **共同属性**：穿插各处但共享同一指标/特征 | **独立集合**：系统只在顶部安静提示（如「发现 3 条 latency 记录 · 对比」），由人或 AI 显式创建一个**集合实体** | **只提示，不自动挪动** | 三次穿插的延迟实验生成一张横向对比柱状图 |

**集合实体（Collection）的四条性质：**

1. **原始记录原地不动**：实验 A、B、C 留在各自的时间点，完整保留“做完 A 想起待办、随后再做 B”的因果链，身上只多一枚反向链接角标 `→ 延迟对比`。
2. **集合有自己的自然位置**：21:30 点下“对比”，集合实体就落在 21:30 的流里（“此时做了一次对比”本身就是过程的一部分）；事后复盘时创建，就嵌在复盘文档里；要单独入口，就钉成一页。
3. **规则是活的**：集合记录的是成员或筛选规则（如 `本情景 ∩ Metric(ref: latency)`，其中指标定义本身作为独立实体被 `ref` 引用，从根源上避免 `latency / delay / 耗时` 的字符串漂移）。21:40 新记下实验 D，它出现在流末尾，同时自动进入上方的对比图。
4. **阅读态聚合，编辑态原子化**：在连续正文或对比集合里阅读是整体的；点击修改其中某一段或某一次实验时，原位退回**单条实体的原子编辑**（走单实体 Trait 写方法），不引入跨实体富文本拆分与多实体并发写冲突。

---

## 五、UI 插件存储与生命周期：同库按条管理

以下记录当前 Lua 原型的存储约定。`view` 和数据定义共用 `sys/definition` 块与 `Root.defs` 状态树（[005 §2](005-synap-store.md#2-状态是一组树库是一个根)）。数据解码不依赖视图定义。

### 1. 为什么进同一个库

- **单条 `view` 是最小管理与版本单位，文件只是批量加载载体**：延续 [006 §6.1](006-synap-runtime.md#61-版本落在每条定义上) 的机制。一个 `.lua` 文件可以装十几个纯 UI 的 `view`，也可以把 `trait + schema + impl + projection + view` 写在一起作为完整小工具一次装入。加载时拆成独立的 `DefKey::View` 记录，各自按规范字节算 `BLAKE3` 修订哈希；改其中一条 `view`，同文件其他定义与任何投影的哈希都不动。
- **草稿预览**：可以在同一份[草稿](006-synap-runtime.md#13-草稿先做看过再应用)中试装数据定义和 `view`、写入样本。目录、视图详情和数据请求都要带相同的草稿 ID。丢弃草稿不改变主库。
- **随库携带**：导出、导入可以保留视图定义及其修订。收到定义的客户端仍需理解相应的组件，才能呈现定制界面。

### 2. 移除视图不影响数据解码

数据 `Schema` 一旦有实体块存在就不能物理卸载，因为解码历史块依赖它；而**没有任何实体块依赖 `View` 解码**。因此：

- 可从 `Root.defs` 中移除一条 `DefKey::View`，不改写实体块；
- 客户端刷新目录后，已移除的视图无法再匹配。其余符合条件的视图和默认卡框仍可使用。

### 3. 版本规则与窄腰接口增量

- **兼容修订（同 `@1`，新哈希）**：调整内部排版与组件属性、放宽 `match` 条件、新增支持的 `density`。已引用 `ns/name@1` 的视图实例自动生效新外观。
- **破坏性升级（须升 `@2`）**：更改目标 `slot`、收窄 `match`（增加必填 Trait 或更换绑定 Schema/投影）、删减已声明的 `density`。
- **元数据接口（与 `/v1/schemas`、`/v1/traits` 同构）**：
  - `GET /v1/catalog`（及 FFI `catalog`）新增 `views` 数组：仅列出 `{ id, revision, match, slot, density, label }` 供客户端启动时构建匹配索引，不传输 UI 树；
  - `GET /v1/views?id=<ns/name@major>`（支持 `draft=<id>`）：按需拉取单条视图的 UI 树。当前客户端按 `(id, revision, draft)` 缓存，切换后端时清空缓存。

---

## 六、声明式 `view` 语法与安装期校验

### 1. 当前原型为何使用 Lua

早期试过 Flutter 的 RFW（Remote Flutter Widgets）。当前原型沿用了由宿主提供受控组件的思路，直接在 Lua 插件中构造 UI 树。这样无头节点在试装时就能检查 Trait 字段、动作签名和组件参数，客户端只需解释数据。代价是每种组件的语义要在安装端和渲染端保持一致。

这些取舍解释了原型的实现。长期是否需要自研声明语言、是否采用其他渲染方案，仍是开放问题。

### 2. 语法形态

以下是[咖啡插件](../evals/plugins/coffee.lua)的视图片段，依赖同文件中的数据定义。完整的独立 UI 插件见[冲煮手记](../evals/plugins/coffee_journal.lua)，试装时先装咖啡插件。每条视图都要能单独加载，不能依赖文件顶层的局部辅助函数。

```lua
plugin "coffee" { api = 1 }

-- 1. 松耦合槽位部件：所有实现 coffee/Brew@1 的实体在 trail 槽显示可交互评分
view "coffee/brew_rating@1" {
  match   = { traits = { "coffee/Brew@1" } },
  slot    = "trail",                            -- root | lead | title | meta | body | media | figures | trail | children
  density = { "row", "card", "page" },
  label   = "冲煮评分",
  render  = ui.stars({
    value     = ui.get("Brew.rating"),
    max       = 5,
    on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
  }),
  doc = "0-5 星点按打分。",
}

-- 2. 紧耦合卡片正文：专为 coffee/brew@1 定制 card/page 下的 body 槽，其余槽沿用默认卡框
view "coffee/brew_card@1" {
  match   = { schema = "coffee/brew@1", traits = { "coffee/Brew@1" } },
  slot    = "body",
  density = { "card", "page" },
  label   = "萃取参数",
  render  = ui.col({ gap = "sm" }, {
    ui.row({ gap = "sm", wrap = true }, {
      ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
      ui.metric({ label = "水温",   value = ui.fmt("{0} °C", ui.get("Brew.temp_c")) }),
      ui.metric({ label = "耗时",   value = ui.fmt("{0} s",  ui.get("Brew.seconds")) }),
    }),
    ui.when(ui.get("Brew.curve"),
      ui.sparkline({ points = ui.get("Brew.curve") })
    ),
    ui.when(ui.eq(ui.density(), "page"),
      ui.button({
        label  = "按此参数再冲一杯",
        kind   = "ghost",
        on_tap = ui.construct("coffee/brew@1", {
          bean  = ui.get("Brew.bean"),
          ratio = ui.get("Brew.ratio"),
        }),
      })
    ),
  }),
  doc = "粉水比 / 水温 / 耗时指标、萃取曲线与「按此参数再冲一杯」。",
}
```

### 3. `render` 是数据树，运行时才绑定值

`ui.*` 是插件解析时使用的构造函数。`render` 保存为纯数据树，不保留 Lua 闭包。客户端拿到具体实体或投影行后，才对 `ui.get` 等表达式求值。

例如，`ui.sparkline({ points = ui.get("Brew.curve") })` 只声明数据来源。宿主把数值数组按下标等距排列、按本组极值缩放。每张卡独立缩放，适合看走势，不能靠两张图的高度比较绝对值。

动态分支用 `ui.when`、`ui.switch` 或 `ui.each`；`render = function(d) … end` 会在加载时被拒绝。

### 4. 当前原型的 `ui.*` 词表

| 类别 | 原语 | 说明 |
| --- | --- | --- |
| **取值与表达式** | `ui.get(path)` · `ui.arg(name)` · `ui.density()` · `ui.param(name)` | `get` 读已声明的 `<Trait短名>.<field>`、投影 `row.<field>`、`each` 绑定的循环变量或 `id`；`get("id")` 仍是文本 ID。`arg` 读交互控件新值。`param` 读宿主参数：`entity_ref` 是当前实体的类型化引用，`input` 是终端当前输入 |
| **运算与格式化** | `ui.coalesce(…)` · `ui.fmt(tpl, …)` · `ui.eq / ne / gt / gte / lt / lte` · `ui.and_ / or_ / not_` | 由宿主对当前数据求值，`fmt` 用 `{0}`、`{1}` 等占位符 |
| **控制流** | `ui.when(cond, then_ui, else_ui?)` · `ui.switch(expr, cases, default?)` · `ui.each(list_expr, var_name, item_ui)` | 仅有的三种动态结构，无任意循环 |
| **布局容器** | `ui.col({ gap, align }, children)` · `ui.row({ gap, align, wrap }, children)` · `ui.section({ title, collapsible? }, child)` | `gap` 仅收语义 token（`"xs" \| "sm" \| "md" \| "lg"`），不收像素值。普通 `section` 仍画标题和子内容；页面根上带 `lens = "tab"` 的分区见 [§6.6](#6-页面根上的页签与菜单可选声明) |
| **文本与标签** | `ui.text(expr, { role, max_lines? })` · `ui.markdown(expr)` · `ui.badge(expr, { tone? })` · `ui.tag_list(list_expr)` | `role` 取 `"title" \| "subtitle" \| "body" \| "caption" \| "code"`；`tone` 取 `"neutral" \| "accent" \| "ok" \| "warn" \| "danger"` |
| **量化与媒体** | `ui.metric({ label, value, unit? })` · `ui.progress({ value, max })` · `ui.bar_chart({ items, label, value })` · `ui.sparkline({ points })` · `ui.media({ blob })` | 统一走宿主主题色板与明暗适配 |
| **交互控件** | `ui.button({ label, icon?, kind?, on_tap })` · `ui.toggle({ value, label?, on_change })` · `ui.stars({ value, max?, on_change })` · `ui.select({ value, options, on_change })` | 写入提交、禁用防重与错误回显由宿主统一承接（[011 §7](011-default-view.md#七编辑)） |
| **窄腰动作** | `ui.call(trait_id, method, args)` · `ui.construct(schema_id, prefill_args)` · `ui.open(ref_expr)` | 仅允许这三类动作描述；`construct` 若有未填必填项则弹出预填好的新建表单 |
| **递归组合** | `ui.embed({ ref, density? })` · `ui.container({ projection, key_prefix?, lens?, item_density? })` | `embed` 默认使用 `card`；容器默认按布局分配子项密度。`key_prefix` 可以是类型化引用或文本前缀。`lens = "tab"` 只在页面根的分区容器上提升为页签；其他 `lens` 保持原容器排法 |

### 5. 安装期四重静态校验

`plugin` 在草稿或 main 中装载 `view` 时，Rust 当场校验以下四项，任一不过即拒绝安装并给出定位报错：

| 校验项 | 规则 | 典型拒绝报错 |
| --- | --- | --- |
| **1. 选择器与字段路径** | `match` 引用的 Trait / Schema / Projection 必须在当前根（含同批安装的定义）中存在且带 `@major`（投影除外）；`ui.get("<Trait>.<field>")` 的字段必须存在于 `match.traits` 声明的 `read` 形状中；只有紧耦合了 `projection` 才允许读 `row.*` | ``view `…`: `ui.get("Brew.score")` refers to unknown field `score` on `coffee/Brew@1` `` |
| **2. 窄腰动作契约** | 检查 `ui.call` 的目标、写方法、参数名及必填项，拒绝已知的只读扩展；`ui.construct` 只检查目标和预填参数名，缺少的必填值可以交给表单补齐 | ``view `…`: `coffee/Brew@1` has no write method `rate` `` |
| **3. 组件与设计 Token** | 组件名、属性名、枚举型 token（`slot`、`density`、`gap`、`role`、`tone`、`kind`）必须全部属于宿主 UI API 白名单，不接受未知字段或裸像素/色值 | ``view `…`: `gap` must be one of xs/sm/md/lg, got `16` `` |
| **4. 大版本兼容性** | 同名同 `@major` 更新时，不可改 `slot`、不可删已支持的 `density`、不可收窄 `match` | ``view `…@1` removes density `row`; bump to `@2` `` |

静态校验检查契约形状，不保证运行时每条记录都能写。只读扩展、多头冲突等仍由内核裁决，详见 [011 §7](011-default-view.md#七编辑)。

### 6. 页面根上的页签与菜单（可选声明）

带 `std/Context@1` 的实体页仍按第 3 节选择 `page` 密度的根视图。当根 `ui.col` 的直接子项全部是下述页签分区或创建按钮，且至少有一个分区时，宿主按声明顺序展示页签。每个不可折叠的 `ui.section` 用 `title` 作为页签名，子项是一个 `lens = "tab"` 的 `ui.container`。只订阅当前页签，切换时释放旧窗口。混入其他内容的布局仍完整地按原树渲染。

项目页面根视图可以这样声明。该视图的 `match` 仍可绑定 `project/space@1` 以及 `std/Titled@1`、`std/Context@1`、`project/Stream@1`，因为渲染树要读这些字段。页签和菜单仍只看渲染树里的显式声明。

```lua
ui.col({ align = "stretch" }, {
  ui.section({ title = "记录" }, ui.container({
    projection = "project/feed",
    lens = "tab",
    item_density = "row",
    key_prefix = ui.param("entity_ref"),
  })),
  -- 「未解决」「决策」同样声明
  ui.button({
    label = "决策",
    on_tap = ui.construct("mem/note@1", {
      text = ui.param("input"),
      kind = "decision",
      subject = ui.get("Stream.subject"),
    }),
  }),
  -- 「摩擦」「待办」同样声明
})
```

`ui.param("entity_ref")` 是当前实体的类型化引用，适合作为投影前缀。`ui.get("id")` 仍是文本 ID，已有视图可以继续用它做字符串前缀。`ui.coalesce` 先取类型化引用，没有时再退回文本 ID。

创建入口用同层的 `ui.button` 声明。`on_tap` 必须是 `ui.construct`，且恰好有一个参数直接绑定 `ui.param("input")`。宿主按声明顺序将按钮放进「更多创建」，把输入框文字预填到这个参数，其他未指定的参数交给表单。提交时复核当前视图、动作和预设值。

固定视图和保存的视角选择优先。没有匹配视图时使用默认卡框；单独的普通分区、其他 `lens` 与字符串前缀的行为不变。

---

## 七、首批宿主内置原子件清单

下表是宿主职责的设计清单，不是可调用的 Lua 组件表。当前客户端提供列表、卡片、时间线和看板四种集合布局；`waterfall` 使用卡片布局。树、导图等是设计示例，不代表客户端已提供这些容器。

| 类别 | 内置件 |
| --- | --- |
| **默认卡框（1）** | 八槽骨架（`lead / title / meta / body / media / figures / trail / children`）× 四档密度（`chip / row / card / page`） |
| **标准 `children` 容器（5 + 1）** | 列表（List）、瀑布流（Waterfall）、树/大纲（Outline / Mindmap）、时间线（Timeline）、看板（Kanban），加集合对比图（Series BarChart）；可选扩展泳道时间线（复盘场景同时呈现时间轴与主题线索） |
| **标准属性部件（~10）** | `Titled`、`HasText`（含安全 Markdown）、`Checkable`（复选框 + `set_done`）、`Temporal`、`Tagged`、类型化 `ref` 胶囊、`Attention` 徽标、`Metric` 数值块、`Blob` 附件摘要、未知 Trait 折叠标签（[011](011-default-view.md)） |
| **通用动作与检查面（4）** | 未消费写方法菜单（含按签名自动生成的参数表单）、多选交集工具栏、「基于此新建」预填表单、宿主字段/历史/冲突检查面板 |
