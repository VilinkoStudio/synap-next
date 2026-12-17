# 012 UI 组合、匹配与声明式视图

> 状态：设计定稿，尚未合入 `synap-runtime`、`web/` 与 `app/`。现行已落地的无插件基线见 [011 默认视图](011-default-view.md)。

本文回答两件事：前端怎样只靠极少的基础设施，让新数据类型零代码或只写少量声明就长出丰富的界面；以及需要定制界面时，`view` 定义怎样以单条定义为粒度被后台管理、校验、同步与降级。

---

## 一、目标与三层金字塔

传统工具要么把数据塞进死板表格，要么每加一种功能就写一套独立页面（做成孤岛小程序）。Synap 的界面按三层分工，绝大多数类型不需要写任何 UI：

| 层级 | 占比 | 作者写什么 | 怎么渲染 |
| --- | --- | --- | --- |
| **零 UI 自举** | ~90% | 只写数据定义（`schema / trait / impl / projection`） | 宿主用**唯一默认卡框 + 标准 Trait 部件 + 标准容器**自动拼装 |
| **声明式 `view`** | ~9% | 在 `.lua` 插件里写 `view "ns/name@1" { … }`，产出纯数据 UI 树 | 作为独立定义进库、进草稿、跨端同步，`app/` 与 `web/` 共用薄解释器渲染 |
| **原生专属视图** | ~1% | 编译进宿主二进制的原生模块（复杂自由画布、高频手势编辑器等） | 注册进同一个客户端匹配器；在未编译该模块的端上自动降级到下两层 |

---

## 二、核心骨架：唯一卡框 × 四档密度 × 两层交替递归

数据层不引入任何 UI 新概念：普通记录、情景（`std/context`）、视图实例与对比集合全都是 **Entity（实体）**；一切状态读取来自 **Trait**（或投影覆盖值），一切修改走 `Trait` 写方法与 `Schema` 构造。

### 1. 容器与卡片之间只传一个参数：密度

取消旧设计里混杂了尺寸与语义的五种 `ViewForm`（`page / row / card / summary / tile`），收束为**四档纯空间密度**：

| 密度 | 典型场景 | 可见的槽位 |
| --- | --- | --- |
| `chip` | 正文内联引用、导航栏条目、反向链接角标 | `lead` · `title` |
| `row` | 树、大纲、列表、时间线的一行 | `lead` · `title` · `meta` · `trail` |
| `card` | 瀑布流、网格、看板卡片、首页磁贴、流内嵌集合 | 上述全部 + `body`（摘要）· `media` · `figures` · `children`（紧凑预览） |
| `page` | 打开该实体或视图实例的主画布 | 全部 + `body`（全文）+ **`children`（完整可滚动容器）** |

由此直接消掉三个特殊概念：
- **详情页不是另一套机制**，只是同一个实体在 `page` 密度下的呈现；
- **磁贴（`tile`）不是新形态**，只是一个视图实例实体在首页被分配了 `card` 密度；
- **摘要块（`summary`）不是新形态**，只是一个集合实体在情景或文档里被分配了 `card` 密度。

### 2. 八槽卡框（Frame）与容量预算

宿主提供**唯一一副默认卡框**。`root` 代表整张卡或整页；未被整卡接管时，卡框在内部开启 8 个固定语义槽位：

| 槽位 | 排他 / 叠放 | 容量预算 | 典型来源 |
| --- | --- | --- | --- |
| `lead` | 排他 | 1 个小控件 | `Checkable` 复选框、类型图标、缩略图 |
| `title` | 排他 | 1～2 行 | `Titled.title`，缺省回退正文首行或短 ID（[011 §3](011-default-view.md#三详情页)） |
| `meta` | 叠放 | 单行，溢出折为 `+N` | `Temporal` 时间、`Tagged` 标签、未知 Trait 折叠标签 |
| `body` | 排他 | `card` 限高摘要，`page` 全文 | `HasText.body` 或领域自定义正文视图 |
| `media` | 排他 | 1 块媒体区 | 图片、附件预览 |
| `figures` | 叠放 | 最多 3～4 项量化指标 | `Metric` 数值、金额、进度条 |
| `trail` | 排他 | 1 个状态或快捷控件 | 评分星级、`Attention` 徽标、主状态 |
| `children` | 叠放 | `card` 限前 k 项预览，`page` 完整区 | `Tree`、`Context`、视图集合，以及宿主的反向链接区 |

槽位预算是视觉下限的硬保险：一个实体挂了再多插件与扩展 Trait，卡片也不会被撑爆。未被任何槽位部件消费的 Trait `write` 方法，由卡框统一收入右上角/右键动作菜单（多选时取所选实体共有写方法的交集放入多选栏）。

### 3. 两条不可模糊的界限

虽然属性部件和列表容器都围绕 Trait 工作，但系统严格死守两条界限，不做无差别的“万能盒子”抽象：

1. **数据能力（Trait）≠ 视觉排法（Lens），两者是一对多。**
   数据上只有 `std/Tree`、`std/Context` 或集合查询（表达“包含哪些子项”），**绝不把“瀑布流”或“思维导图”定义成数据侧的 Trait**。列表、瀑布流、大纲树、思维导图、时间线、看板、对比柱状图，是同一个集合/结构能力在 UI 侧可随时切换的不同视图（Lens）。
2. **卡框排「单个实体的异构特征」，`children` 容器排「一群同级子实体」。**
   - **卡框**负责单张卡片内部的语义秩序（勾选在左、标题在上、正文在中、指标在下），绝不用瀑布流去排同一张卡的勾选框和标题；
   - **`children` 槽里的容器**负责 0～N 个子实体的空间布局、基于 `RangeStore`（[007 §2.1](007-synap-app.md)）的虚拟滚动窗口与跨项拖放手势（排序、嵌套、拖入情景、看板换列），对子实体内部结构一无所知，只向每个子实体传递下一档**密度**。

```mermaid
flowchart LR
  E["Entity（携带 SchemaId 与一组 Trait）"] --> M{"UI 匹配器<br/>slot = root ?"}
  M -->|"命中整卡/整页专属视图"| R["专属视图直接渲染"]
  M -->|"默认走宿主卡框"| F["八槽卡框 Frame（按当前密度开槽）"]
  F -->|"属性槽（lead / title / body / figures…）"| P["属性视图：画自身字段 + 绑对应 Trait 写方法"]
  F -->|"children 槽（Tree / Context / 集合）"| C["宿主容器：列表 / 瀑布流 / 树 / 时间线 / 图表"]
  C -->|"RangeStore 取子项，分配下一档密度"| E
```

整套界面由此自举闭合：
- **首页**是一个带子项列表的根实体，以 `page` 密度打开，`children` 容器将各个视图实例按 `card` 密度排成磁贴；
- **导航栏**是根实体的子项在 `chip` 密度下的呈现：顶区放内置默认投影（首页、今天、待处理、待办），下方平铺用户的所有页面（无论是情景文档还是每周账单看板，底层同为「数据源 + 视图渲染器」，侧栏不向用户暴露“情景 / 视图 / 工具”等技术分类）；
- **打开任何记录或视图**都是同一件事：把目标实体推到 `page` 密度，面包屑即展开路径。

按 [015](015-records-and-attachments.md) 的挂载设计，在 A 上预览 B 时只用已订阅的具名投影行，不逐行 `get`，也不沿引用隐式递归读取。当前密度放不下预览，或 B 已在展开路径上时，只保留打开 B 的链接；投影或目标不可用时就地标明，A 仍可阅读。

---

## 三、UI 匹配运行时：从紧耦合到松耦合的分层接管

内核的 Lua 类型系统是**一对一确定性实现表** `(TraitId, SchemaId) → Impl`；而客户端的 UI 匹配运行时是一套类似 CSS 选择器的**多候选槽位解析器**。两者哲学同源，但运行时职责完全分开。

### 1. 五级特异性阶梯

当宿主需要在 `(目标 target, 槽位 slot, 密度 density)` 渲染内容时，从客户端 `ViewRegistry` 筛选所有 `slot` 匹配、支持当前 `density` 且选择器被满足的视图，按以下特异性从高到低排序：

1. **显式指定（Pinned Lens）**：当前视图实例或用户偏好明确点名的 `view_id`；
2. **紧耦合选择器（Schema / Projection）**：明确绑定具体 `schema = "reading/book@1"` 或具体 `projection = "reading/shelf"` 的专属视图；
3. **多 Trait 组合选择器**：同时要求多个 Trait（含容器对子项的 Trait 约束，如“集合 + 子项均具备同一 `Metric`” → 柱状对比图），所需 Trait 数量越多优先级越高；
4. **单标准 Trait 视图**：宿主内置的标准属性部件（`Titled`、`Checkable`、`HasText`、`Temporal`、`Tagged`…）与标准容器（`Tree`、`Context`…）；
5. **通用证据兜底（[011](011-default-view.md)）**：未识别的 Trait 按规范值类型渲染并在 `card / row` 下折叠进 `meta`；无专用行视图的投影行按稳定字段展示覆盖值。

排在第一位的候选直接渲染；同一槽位（主要是 `root` 和 `children`）其余满足条件的候选自动收入界面的**「切换视角（Lens）」**菜单，无需额外写切换逻辑。

### 2. 为什么放开“紧耦合”不会退化成孤岛小程序

公共数据池的底线依然是**公共投影、通用容器与宿主接缝只认 Trait**。在此前提下，允许 UI 视图紧耦合到具体 `Schema` 或具体 `Projection` 不仅安全，而且解决了两个实际痛点：

- **精致工具与滚动性能兼得**：读书架、刷题卡、咖啡萃取记录可以直接针对 `reading/shelf` 的覆盖值（无需每行 `get` 实体）或 `coffee/brew@1` 画专属界面，不必为了迎合“通用”而硬造假 Trait；
- **按 `(slot, density)` 局部接管、跨场景自动降级**：
  - 局部定制只需接管单个槽（如 `slot = "body", density = {"card", "page"}`），标题、时间、标签和右键动作继续复用宿主卡框；
  - 重度工具即使接管了 `(slot = "root", density = {"page"})`，当这条记录出现在情景时间线（`row`）、正文提及（`chip`）、全局搜索结果里，或者同步到尚未安装该视图的设备上时，匹配器在该密度下找不到 `root` 接管者，自动回落到默认卡框与标准 Trait 部件——**永远打得开、看得懂、能交互，绝不变成死链或裸 JSON**。

---

## 四、顺序与聚合：顺序归记录，聚合归编辑

真实记录往往是穿插的（`21:00 实验 A → 21:05 记一条待办 → 21:10 实验 B → 21:12 写两段思路`）。一条记录同时处于两种秩序中：**写下它的时间/上下文顺序**，以及**它关于什么的主题归类**。

如果让容器在排版层自动把实验 A、B、C 挪到一起吸成一张图，要么刚敲回车的新记录从眼前“嗖”地消失被吸回上方，要么时间线碎成满屏幽灵跳转刻度。因此规定**容器绝不擅自搬运改变记录顺序**，按关系的来源分三档处理：

| 关系来源 | UI 处理方式 | 是否自动 | 例子 |
| --- | --- | --- | --- |
| **物理相邻**：紧挨着的同类项 | **温和折叠**：只缩合显示（如 `+2 条待办`），不改顺序，点开即原位展开 | 自动 | 连续随手记的三条待办 |
| **显式引用**：写入时即挂上的 `ref` | **原位线索**：在流中画连接线或层级缩进；点开按连续正文或树阅读 | 自动（关系本在数据中） | 续写链（`Continuation`）、父子树（`Tree`） |
| **共同属性**：穿插各处但共享同一指标/特征 | **独立集合**：系统只在顶部安静提示（如「发现 3 条 latency 记录 · 对比」），由人或 AI 显式创建一个**集合实体** | **只提示，不自动挪动** | 三次穿插的延迟实验生成一张横向对比柱状图 |

**集合实体（Collection）的四条性质：**

1. **原始记录原地不动**：实验 A、B、C 留在各自的时间点，完整保留“做完 A 想起待办、随后再做 B”的因果链，身上只多一枚反向链接角标 `→ 延迟对比`。
2. **集合有自己的自然位置**：21:30 点下“对比”，集合实体就落在 21:30 的流里（“此时做了一次对比”本身就是过程的一部分）；事后复盘时创建，就嵌在复盘文档里；也可以钉到首页当磁贴。
3. **规则是活的**：集合记录的是成员或筛选规则（如 `本情景 ∩ Metric(ref: latency)`，其中指标定义本身作为独立实体被 `ref` 引用，从根源上避免 `latency / delay / 耗时` 的字符串漂移）。21:40 新记下实验 D，它出现在流末尾，同时自动进入上方的对比图。
4. **阅读态聚合，编辑态原子化**：在连续正文或对比集合里阅读是整体的；点击修改其中某一段或某一次实验时，原位退回**单条实体的原子编辑**（走单实体 Trait 写方法），不引入跨实体富文本拆分与多实体并发写冲突。

---

## 五、UI 插件存储与生命周期：同库按条管理

UI 视图定义由后端统一管理，**不单开第二个底层数据库**，而是与数据定义一样存进当前库的 `sys/definition` 块与 `Root.defs` 状态树（[005 §2](005-synap-store.md#2-状态是一组树库是一个根)，在 `DefKey` 中新增 `View(VersionedName)`）。

### 1. 为什么进同一个库

- **单条 `view` 是最小管理与版本单位，文件只是批量加载载体**：延续 [006 §6.1](006-synap-runtime.md#61-版本落在每条定义上) 的机制。一个 `.lua` 文件可以装十几个纯 UI 的 `view`，也可以把 `trait + schema + impl + projection + view` 写在一起作为完整小工具一次装入。加载时拆成独立的 `DefKey::View` 记录，各自按规范字节算 `BLAKE3` 修订哈希；改其中一条 `view`，同文件其他定义与任何投影的哈希都不动。
- **草稿原子预览**：AI 在同一个 `draft`（[006 §13](006-synap-runtime.md#13-草稿先做看过再应用)）里同时安装新 `schema`、新 `view` 并写入测试实体；`web/` 或 `app/` 带上 `draft=<id>` 即可直接预览新界面，不满意直接 `discard`，库里不留任何痕迹。
- **全端同步与薄客户端直用**：定义块天然随 `blockset` 端到端加密同步，桌面端生成的卡片，手机端与浏览器 `web/` 薄客户端自动获得同一份视图定义；明文 `export / import` 也走同一套导出目录。

### 2. 与数据定义的唯一生命周期差异：随时可停用卸载

数据 `Schema` 一旦有实体块存在就不能物理卸载，因为解码历史块依赖它；而**没有任何实体块依赖 `View` 解码**。因此：

- 任意一条 `DefKey::View` 都可以随时从 `Root.defs` 中**停用或移除**；
- 移除后数据毫发无损，钉住了该 `view_id` 的视图实例不会报错变死链，而是自动回退到匹配阶梯的下一级（通用 Trait 部件与默认卡框）。

### 3. 版本规则与窄腰接口增量

- **兼容修订（同 `@1`，新哈希）**：调整内部排版与组件属性、放宽 `match` 条件、新增支持的 `density`。已引用 `ns/name@1` 的视图实例自动生效新外观。
- **破坏性升级（须升 `@2`）**：更改目标 `slot`、收窄 `match`（增加必填 Trait 或更换绑定 Schema/投影）、删减已声明的 `density`、修改视图必填 `params`。
- **元数据接口（与 `/v1/schemas`、`/v1/traits` 同构）**：
  - `GET /v1/catalog`（及 FFI `catalog`）新增 `views` 数组：仅列出 `{ id, revision, match, slot, density, label }` 供客户端启动时构建匹配索引，不传输 UI 树；
  - `GET /v1/views?id=<ns/name@major>`（支持 `draft=<id>`）：按需拉取单条视图经校验后的规范化 UI AST，客户端按 `(id, revision)` 缓存。

---

## 六、声明式 `view` 语法与安装期校验

### 1. 为什么不采用裸 `.rfwtxt` 与 `package:rfw` 运行时

早期原型（`app/lib/shell/rfw_demo.dart`）试验过 Flutter 的 `rfw`（Remote Flutter Widgets），正式方案**借鉴其“宿主注册受控本地组件库”的思路，但放弃 `.rfwtxt` 文本语法与 `package:rfw` 运行时依赖**：

1. **安装期静态校验**：无头 `synap-node` 是纯 Rust 进程，不含 Dart 运行时。若存裸 `.rfwtxt` 字符串，AI 拼错 Trait 字段名或写方法名在 `plugin` 安装时无法检出，只能留到前端白屏；用 Lua 声明式构造器，Rust 可在草稿试装的同一毫秒完成全部类型与契约核对。
2. **单一语言心智**：避免在同一个插件里混写 Lua（`=`、`{}`）与类 Dart 的 `.rfwtxt`（`:`、`[]`），大幅降低 AI 生成的语法幻觉率。
3. **锁死设计系统与零过桥损耗**：禁止像 `rfw_demo` 那样暴露 `core.material` 和硬编码像素 `padding: [16, 16, 16, 16]`；同时省去将带标签的 `CanonicalValue`（`$ref`、`$hlc`、`$map`）反复洗成 RFW `DynamicContent` 原始类型的损耗。受控语义零件只有约 20 个，前端用两百余行原生 Dart 解释器即可在 `app/` 与 `web/` 直接渲染成无状态 `Widget`。

### 2. 语法形态

沿用 [010](010-plugin-quickstart.md) 的统一句式 `keyword "id" { 字段表 }`，新增关键字 `view`：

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
}

-- 3. 紧耦合投影行：直接消费 reading/shelf 覆盖索引的 row 字段，滚动零额外 get
view "reading/shelf_row@1" {
  match   = { projection = "reading/shelf" },
  slot    = "root",
  density = { "row" },
  render  = ui.row({ gap = "md", align = "center" }, {
    ui.badge(ui.get("row.status"), { tone = "neutral" }),
    ui.text(ui.get("row.title"),   { role = "title", max_lines = 1 }),
    ui.text(ui.get("row.author"),  { role = "caption", max_lines = 1 }),
  }),
}
```

### 3. 编译期求值铁律：`render` 是纯数据树，不是运行期函数

浏览器薄客户端与 60fps 滚动线程不运行 Lua 虚拟机。`ui.*` 是 `synap-runtime` 在**插件解析期**注入沙箱的一组纯数据构造函数：执行完文件即得一棵规范化的 `CanonicalValue` AST，不保留任何 Lua 闭包。

- **严禁写 `render = function(d) … end`**：传入 Lua 函数会在加载时直接报错：`view '…': 'render' must be a declarative ui.* tree, not a function (use ui.when / ui.switch / ui.each)`。
- 因为上下文中没有运行期数据变量 `d`，作者不可能误写出 `if d.Brew.rating > 3 then` 这种在加载期被静默求值为 `false` 的隐蔽 bug——一切动态数据只能经 `ui.get(...)` 表达为 AST 节点。

### 4. `ui.*` 受控词表（v1 规格）

| 类别 | 原语 | 说明 |
| --- | --- | --- |
| **取值与表达式** | `ui.get(path)` · `ui.arg(name)` · `ui.density()` · `ui.param(name)` | `get` 读已声明的 `<Trait短名>.<field>`、投影 `row.<field>`、`each` 绑定的循环变量或 `id`；`arg` 读交互控件新值 |
| **运算与格式化** | `ui.coalesce(…)` · `ui.fmt(tpl, …)` · `ui.eq / ne / gt / gte / lt / lte` · `ui.and_ / or_ / not_` | 纯表达式节点，数值与时间按宿主语言环境安全格式化 |
| **控制流** | `ui.when(cond, then_ui, else_ui?)` · `ui.switch(expr, cases, default?)` · `ui.each(list_expr, var_name, item_ui)` | 仅有的三种动态结构，无任意循环 |
| **布局容器** | `ui.col({ gap, align }, children)` · `ui.row({ gap, align, wrap }, children)` · `ui.section({ title, collapsible? }, child)` | `gap` 仅收语义 token（`"xs" \| "sm" \| "md" \| "lg"`），不收像素值 |
| **文本与标签** | `ui.text(expr, { role, max_lines? })` · `ui.markdown(expr)` · `ui.badge(expr, { tone? })` · `ui.tag_list(list_expr)` | `role` 取 `"title" \| "subtitle" \| "body" \| "caption" \| "code"`；`tone` 取 `"neutral" \| "accent" \| "ok" \| "warn" \| "danger"` |
| **量化与媒体** | `ui.metric({ label, value, unit? })` · `ui.progress({ value, max })` · `ui.bar_chart({ items, label, value })` · `ui.sparkline({ points })` · `ui.media({ blob })` | 统一走宿主主题色板与明暗适配 |
| **交互控件** | `ui.button({ label, icon?, kind?, on_tap })` · `ui.toggle({ value, label?, on_change })` · `ui.stars({ value, max?, on_change })` · `ui.select({ value, options, on_change })` | 写入提交、禁用防重与错误回显由宿主统一承接（[011 §7](011-default-view.md#七编辑)） |
| **窄腰动作** | `ui.call(trait_id, method, args)` · `ui.construct(schema_id, prefill_args)` · `ui.open(ref_expr)` | 仅允许这三类动作描述；`construct` 若有未填必填项则弹出预填好的新建表单 |
| **递归组合** | `ui.embed({ ref, density })` · `ui.container({ projection, key_prefix?, lens?, item_density? })` | 嵌入另一个实体（走同一匹配器与卡框）或嵌入一个宿主标准容器 |

### 5. 安装期四重静态校验

`plugin` 在草稿或 main 中装载 `view` 时，Rust 当场校验以下四项，任一不过即拒绝安装并给出定位报错：

| 校验项 | 规则 | 典型拒绝报错 |
| --- | --- | --- |
| **1. 选择器与字段路径** | `match` 引用的 Trait / Schema / Projection 必须在当前根（含同批安装的定义）中存在且带 `@major`（投影除外）；`ui.get("<Trait>.<field>")` 的字段必须存在于 `match.traits` 声明的 `read` 形状中；只有紧耦合了 `projection` 才允许读 `row.*` | ``view `…`: `ui.get("Brew.score")` refers to unknown field `score` on `coffee/Brew@1` `` |
| **2. 窄腰动作契约** | `ui.call` 目标 Trait 必须非只读（非已知仅扩展）、方法名与参数名必须匹配 `Trait.write` 签名，且值表达式类型兼容；`ui.construct` 参数名必须属于目标 Schema 的 `construct.args` | ``view `…`: `coffee/Brew@1` has no write method `rate` `` |
| **3. 组件与设计 Token** | 组件名、属性名、枚举型 token（`slot`、`density`、`gap`、`role`、`tone`、`kind`）必须全部属于宿主 UI API 白名单，不接受未知字段或裸像素/色值 | ``view `…`: `gap` must be one of xs/sm/md/lg, got `16` `` |
| **4. 大版本兼容性** | 同名同 `@major` 更新时，不可改 `slot`、不可删已支持的 `density`、不可收窄 `match` | ``view `…@1` removes density `row`; bump to `@2` `` |

> 注：与 [011 §7](011-default-view.md#七编辑) 一致，静态校验通过代表“契约形状合法”，不代表每个具体实体在运行期都必然可写（例如某实体使用了只读扩展 Impl 或正处于多 Head 分叉）；运行期最终裁决仍在内核，被拒时宿主保留界面状态并提示原因。

---

## 七、首批宿主内置原子件清单

生态的丰富度来自正交原语的乘积，宿主自身只需做精以下约 20 个原子件：

| 类别 | 内置件 |
| --- | --- |
| **默认卡框（1）** | 八槽骨架（`lead / title / meta / body / media / figures / trail / children`）× 四档密度（`chip / row / card / page`） |
| **标准 `children` 容器（5 + 1）** | 列表（List）、瀑布流（Waterfall）、树/大纲（Outline / Mindmap）、时间线（Timeline）、看板（Kanban），加集合对比图（Series BarChart）；可选扩展泳道时间线（复盘场景同时呈现时间轴与主题线索） |
| **标准属性部件（~10）** | `Titled`、`HasText`（含安全 Markdown）、`Checkable`（复选框 + `set_done`）、`Temporal`、`Tagged`、类型化 `ref` 胶囊、`Attention` 徽标、`Metric` 数值块、`Blob` 附件摘要、未知 Trait 折叠标签（[011](011-default-view.md)） |
| **通用动作与检查面（4）** | 未消费写方法菜单（含按签名自动生成的参数表单）、多选交集工具栏、「基于此新建」预填表单、宿主字段/历史/冲突检查面板 |
