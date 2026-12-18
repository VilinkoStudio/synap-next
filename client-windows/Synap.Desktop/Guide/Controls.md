# 控件与布局

## 怎样选控件

本章收录 Lua API 1 的 18 个布局与显示部件、3 种控制流、3 种动作和取值表达式。示例中的 `row.*` 需要 `match.projection` 和对应的行字段。复制片段时把它放到 `render =` 后面，或作为父容器的子节点。

### 在手册里试用

每个示例都配有预览。右上角的下拉框可切换样式或示例数据。点“Lua 代码”查看当前写法，点“复制”带走代码。试着展开分区、调整评分或切换阅读状态，操作只影响当前示例。

“效果预览”使用工作区的 WinUI 3 渲染器。“交互示例 · 模拟数据”提供离线的操作和布局参考。所有手册示例均不读写你的笔记。具体限制见“Windows 支持范围”。

### 按场景查找

笔记列表用 `ui.container` 选择数据，再用 `ui.col` 组合标题和摘要。标题大小由 `ui.text` 的 `role` 指定。多列信息优先用 `ui.row` 并开启换行。

待办用 `ui.toggle` 读取布尔值，配合 `ui.call` 回写。把提交、打开详情等操作交给 `ui.button`。标签用 `ui.tag_list`，单个状态用 `ui.badge`。

阅读长文用 `ui.section` 分组。汇总数字用 `ui.metric`，比例用 `ui.progress`，比较项目用 `ui.bar_chart`，观察变化用 `ui.sparkline`。

### 跨平台约束

插件声明内容、结构和语义。颜色、字号、圆角、触控区域和动画由宿主处理。按钮使用 `kind` 表达主次，不能指定“大按钮”“中按钮”的像素高度。布局参数不支持 XAML、CSS、任意颜色和绘制回调。

当前词表没有独立的日历、日期选择器、富文本编辑器、任意网格、自由定位或 HTML 控件。不要编写 `ui.calendar`、`ui.grid`、`ui.input` 等未注册名称。要增加新部件，需要同时扩展 Lua 构造器、Rust 安装校验和各端解释器。

## Windows 支持范围

### 当前能用的列表视图

工作区从 Rust 的 `catalog.views` 匹配 `row` 密度的 `root`、`title` 和 `trail`。root 替换整行，title 替换标题，trail 位于行尾。title 与 trail 可以同时使用。普通搜索结果和不兼容的视图继续用默认列表。文件试用步骤见“插件开发 → 在 Windows 试用”。

按 `match.projection` 匹配时，使用投影名和真实的 `row.*`。涉及 Schema 或 Trait 时，工作区会按投影提供的实体引用 `id` 批量获取完整类型和能力。聚合行没有引用时，只能使用投影已给出的数据，不能对当前实体执行写操作。

### 当前 WinUI 3 映射

布局支持 `ui.col`、`ui.row`、`ui.section`。横排开启 wrap 后，窄空间改为纵排。可折叠分区使用 Expander。

文字支持 `ui.text`、`ui.markdown`、`ui.badge`、`ui.tag_list`。Markdown 显示原文，标签按文本数组串联。状态用 InfoBar 呈现，neutral 和 accent 都使用信息色。

量化支持 `ui.metric`、`ui.progress`。条件支持 `ui.when`、`ui.switch` 和 `ui.each`。每行最多构建 160 个节点。超出预算或遇到未支持的节点时，整行回退到默认显示。

交互支持 `ui.button`、`ui.toggle`、`ui.stars` 和 `ui.select`。评分显示 1 至 10 颗星。按钮和变更事件可打开引用、调用写方法或打开预填新建表单。表单的文本字段直接填写，引用可填 UUID，其他参数按 JSON 输入。实际写入由内核校验。

### 图表、媒体与关联记录

`ui.bar_chart` 最多显示 32 个分类，`ui.sparkline` 最多绘制 2048 个有效数值。`ui.media` 支持点击加载 HTTPS 图片，未接入资料库二进制附件的解码。

`ui.embed` 读取指定记录。`ui.container` 按投影和可选键前缀读取前 12 条，点击带引用的子项可以查看原文。时间线显示时间，card、kanban 和 waterfall 暂用同一自适应卡片布局，尚无看板拖拽。子项使用内置样式，不继续展开插件树。

## 密度与八个槽位

### 先选匹配目标

`match.schema` 指定版本化类型，`match.projection` 指定投影名，`match.traits` 指定所需能力列表。至少选择一种，多个条件必须同时满足。实体读取真实 Trait 值，投影行读取 `row.*`。
`density` 是非空列表，决定视图能出现的空间。它不代表设备型号。手机上也有详情页，桌面上也有紧凑行。需要两种排版时，可以写两个密度互不重叠的视图，或用 `ui.density()` 分支。

### 四档密度

`chip`　内联引用或角标。默认只开放 lead 和 title。
`row`　紧凑列表、时间线。增加 meta 和 trail。
`card`　卡片或看板。再增加 body、media、figures 和 children，正文与子集合适合截短。
`page`　详情页。正文可以展开，子集合可以完整滚动。

### 八个槽位与整卡接管

`lead`　开头放一个图标、勾选控件或小缩略图。
`title`　主标题通常一至两行，关键信息放在开头。
`meta`　时间、标签和附加信息。内容多时优先压缩。
`body`　摘要或正文。卡片限制行数，详情可展开。
`media`　图片与附件预览区域。
`figures`　多项指标或进度，适合相关的三四个数值。
`trail`　末尾放一个状态、评分或快捷操作。
`children`　内嵌引用、子项清单和关联集合。
`root`　四档均可选，命中后替换整张卡或整页。需要的标题、间距和打开操作要自行声明。只改角标时优先使用局部槽位。

## 横排、纵排和分区

### ui.col · 从上到下

`ui.col(opts, children)` 接收选项表和连续的子节点列表。`gap` 可选 `xs`、`sm`、`md`、`lg`，间距由小到大。`align` 可选 `start`、`center`、`end`、`stretch`。Flutter 原型省略时使用 sm 和 start。

```lua
ui.col({ gap = "xs", align = "stretch" }, {
  ui.text(ui.get("row.title"), { role = "title", max_lines = 1 }),
  ui.text(ui.get("row.excerpt"), { role = "body", max_lines = 3 })
})
```

### ui.row · 并排和换行

`ui.row(opts, children)` 支持相同的 gap 和 align，另有布尔选项 `wrap`。默认单行，设置 true 后空间不足时换行。标签、操作组和并列指标可优先换行，长正文建议独占一行。

```lua
ui.row({ gap = "sm", align = "center", wrap = true }, {
  ui.badge(ui.get("row.status"), { tone = "accent" }),
  ui.text(ui.get("row.author"), { role = "caption" })
})
```

### ui.section · 标题分组

`ui.section(opts, child)` 中 `title` 必须是固定字符串，`collapsible` 为可选布尔值，默认 false。第二个参数只接一个节点，多个子项先装进 `ui.col`。

```lua
ui.section({ title = "详细信息", collapsible = true },
  ui.col({ gap = "md" }, {
    ui.markdown(ui.get("row.body")),
    ui.tag_list(ui.get("row.tags"))
  })
)
```

## 集合和嵌套

### ui.container · 笔记列表

`projection` 必填，指向已注册且可读取的投影。`key_prefix` 可选，传表达式，结果应是排序键前缀的标量或列表，不能写临时过滤函数。`lens` 选择集合排法，`item_density` 决定如何呈现其中的每一项。两者都可省略。

```lua
ui.container({
  projection = "sys/timeline",
  lens = "row",
  item_density = "row"
})
```

### 选择集合布局

Flutter 参考实现中，`row` 为列表，`timeline` 为时间线，两者默认使用 row 密度。`card` 为卡片，`kanban` 为看板，默认使用 card 密度。`waterfall` 当前复用 card，不保证不等高瀑布流。未指定布局时按列表处理。
要构造日记视图，可以为日期建立排序键前缀，再按选定日期读取笔记集合。日期键的数据类型和顺序必须与投影一致。日历选日控件仍需宿主另行提供。

```lua
ui.container({
  projection = "std/attachments",
  key_prefix = ui.get("id"),
  lens = "card",
  item_density = "card"
})
```

### ui.embed · 单条引用

`ref` 必填，使用能求得实体引用的表达式。可选 `density` 取四档之一，默认 card。普通引用不会自动展开。只想跳转时用 `ui.open`，需要直接显示内容时才用 `ui.embed`。

```lua
ui.embed({ ref = ui.get("row.subject"), density = "chip" })
```

嵌入后，宿主会为新实体或每个子项重新选视图。避免让 A 嵌入 B、B 再嵌入 A。参考解释器按当前展开路径防环，嵌套深度默认上限为 6。不要在时间线每一行里再嵌入同一条完整时间线。

## 文字、徽标与标签

### ui.text · 标题和正文

`ui.text(value, opts)` 的 value 是表达式。`role` 必填，可选 `title` 大标题、`subtitle` 小标题、`body` 正文、`caption` 辅助说明、`code` 等宽代码。`max_lines` 可选，必须是大于等于 1 的整数。列表建议用一行标题和两三行摘要。

```lua
ui.text(ui.coalesce(ui.get("row.title"), "未命名"),
  { role = "title", max_lines = 2 })
```

### ui.markdown · 长正文

`ui.markdown(value)` 只接正文表达式。详情页优先绑定完整的 `HasText.body` 并在 match 中声明 `std/HasText@1`。Flutter 当前声明式节点按正文文本显示，不要依赖 HTML、脚本或特定 Markdown 扩展。

```lua
ui.markdown(ui.get("HasText.body"))
```

### ui.badge · 单个状态

`ui.badge(value, opts)` 使用短文本。可选 `tone` 默认为 `neutral`，另有 `accent`、`ok`、`warn`、`danger`。写明“已完成”或“需复核”，避免只靠颜色表达状态。

```lua
ui.badge(ui.fmt("{0}", "需复核"), { tone = "warn" })
```

### ui.tag_list · 多个标签

`ui.tag_list(value)` 接收一个表达式，优先返回文本数组，例如 `{"阅读", "摘录"}`。参考实现会跳过空标签并自动换行。只有单个状态时选择 badge。

```lua
ui.tag_list(ui.get("row.tags"))
```

## 指标、图表和媒体

### ui.metric · 单项数值

`label` 是必填的固定标题，`value` 是必填表达式，可选 `unit` 为单位字符串。并排显示多项指标时，在外层用 `ui.row` 开启换行。

```lua
ui.metric({ label = "阅读时长", value = ui.get("row.minutes"), unit = "分钟" })
```

### ui.progress · 进度条

`value` 和 `max` 都必须是表达式节点。建议提供正数上限。参考实现把比例约束在 0 到 1，上限为 0 时显示空进度。若固定上限为 100，可用 `ui.coalesce(100)` 提供常量节点。

```lua
ui.progress({ value = ui.get("row.finished"), max = ui.get("row.total") })
```

### ui.bar_chart · 柱状对比

`items` 是返回数组的表达式。`label` 和 `value` 均为必填的字段名字符串。假设数组中的一项是 `{ day = "周一", count = 3 }`，则取 day 作为分类名，count 作为数值。参考实现侧重柱高，关键标签可另配文字。

```lua
ui.bar_chart({ items = ui.get("row.days"), label = "day", value = "count" })
```

### ui.sparkline · 趋势线

`points` 必填，表达式返回按时间排好的数值序列。至少提供两个有效点。折线按下标等距绘制，按当前序列单独缩放。不同卡片的高度不能直接比较绝对值。

```lua
ui.sparkline({ points = ui.get("row.trend") })
```

### ui.media · 媒体预览

`blob` 必填，传入媒体来源表达式。显示方式取决于宿主支持的媒体类型，Flutter 原型能对 HTTP 或 HTTPS 图片地址发起请求，不支持的内容显示占位。提供文字说明，离线时仍能阅读要点。

```lua
ui.media({ blob = ui.get("row.cover") })
```

## 按钮、开关与选择

### ui.button · 执行动作

`label` 和 `on_tap` 必填。`kind` 可选 `primary` 主操作、`secondary` 次操作、`ghost` 轻量操作、`danger` 危险操作。`icon` 是可选图标名。Flutter 参考实现识别 add、plus、edit、delete、refresh、open、external、star、check、close。图标不替代操作文字。

```lua
ui.button({
  label = "查看笔记", icon = "open", kind = "ghost",
  on_tap = ui.open(ui.get("id"))
})
```

### ui.toggle · 布尔开关

`value` 为布尔表达式，`label` 为可选字符串，`on_change` 为必填动作。这个例子在 match 中要求 `std/Checkable@1`。点击后，宿主提供新的布尔值。

```lua
ui.toggle({
  value = ui.get("Checkable.done"), label = "完成",
  on_change = ui.call("std/Checkable@1", "set_done",
    { done = ui.arg("value") })
})
```

### ui.stars · 星级评分

`value` 读取当前分数，`max` 是可选正整数，默认为 5，Flutter 原型显示 1 到 10 颗星。`on_change` 接收新的整数分数。下面依赖 `evals/plugins/coffee.lua` 声明的能力。

```lua
ui.stars({
  value = ui.get("Brew.rating"), max = 5,
  on_change = ui.call("coffee/Brew@1", "set_rating",
    { rating = ui.arg("value") })
})
```

### ui.select · 单选菜单

`value` 读取当前值，`options` 是从 1 开始且无空洞的 Lua 列表，`on_change` 接收选择的新值。下面用字符串选项演示设置标题，实际项目请换成业务 Trait 的状态写方法。选项需包含当前值，避免把显示的默认项误当成已提交的值。

```lua
ui.select({
  value = ui.get("Titled.title"),
  options = { "待读", "在读", "读完" },
  on_change = ui.call("std/Titled@1", "set_title",
    { title = ui.arg("value") })
})
```

## 数据与表达式

### ui.get · 读取绑定值

`ui.get("id")` 读取当前目标的引用。`ui.get("Titled.title")` 读取已声明 Trait 的字段。`ui.get("row.title")` 读取投影输出。`ui.get("item.name")` 只在对应的 each 循环作用域内有效。聚合行可能没有 ID，不要为这样的行绑定针对实体的写操作。

### ui.arg、ui.param 和 ui.density

`ui.arg("value")` 读取开关、评分或菜单本次提交的新值。`ui.param("name")` 读取宿主提供的参数；宿主没有传参时请提供回退。`ui.density()` 返回 chip、row、card 或 page，可用于切换排版。

### ui.coalesce 和 ui.fmt

`ui.coalesce(a, b, …)` 至少传一个值，返回首个非空值。空字符串、false 和 0 都是有效值。`ui.fmt(template, …)` 按 `{0}`、`{1}` 顺序填入数据，返回文本表达式。

```lua
ui.text(ui.fmt("{0} · {1} 分钟",
  ui.coalesce(ui.get("row.title"), "未命名"),
  ui.get("row.minutes")
), { role = "caption" })
```

### 比较与布尔运算

`ui.eq`、`ui.ne` 判断相等和不等。`ui.gt`、`ui.gte`、`ui.lt`、`ui.lte` 分别表示大于、大于等于、小于、小于等于。每个比较传两个值。
`ui.and_(a, b)` 和 `ui.or_(a, b)` 每次合并两个条件，`ui.not_(a)` 对单个值取反。下划线是函数名的一部分。

```lua
ui.when(ui.and_(
  ui.gt(ui.get("row.total"), 0),
  ui.not_(ui.get("row.done"))
), ui.badge(ui.fmt("{0}", "进行中"), { tone = "accent" }))
```

## 条件与重复

### ui.when · 按空间取舍

`ui.when(condition, yes, no)` 接受条件节点、成立时的节点和可选的回退节点。例子中 page 读全文，其他密度显示两行。声明 `match.traits = { "std/HasText@1" }` 后使用。

```lua
ui.when(ui.eq(ui.density(), "page"),
  ui.markdown(ui.get("HasText.body")),
  ui.text(ui.get("HasText.body"), { role = "body", max_lines = 2 })
)
```

### ui.switch · 多个状态

`ui.switch(expr, cases, default)` 按值选择一个分支。cases 的键只能是字符串或数字，数字键会转成字符串。最后一个节点可省略。

```lua
ui.switch(ui.get("row.status"), {
  open = ui.badge(ui.fmt("{0}", "未开始"), { tone = "neutral" }),
  done = ui.badge(ui.fmt("{0}", "完成"), { tone = "ok" })
}, ui.badge(ui.fmt("{0}", "其他"), { tone = "warn" }))
```

### ui.each · 重复少量子项

`ui.each(list, name, child)` 在给定数组中逐项绑定变量。变量只在 child 内可用。适合卡片内的短清单。长列表建议用 `ui.container` 从已索引投影按窗口读取。

```lua
ui.each(ui.get("row.chapters"), "item",
  ui.text(ui.get("item.name"), { role = "body", max_lines = 1 })
)
```

## 打开、写入和创建

动作只能绑定在 `on_tap` 或 `on_change` 上。没有任意脚本回调，也没有 `ui.delete`。删除图标和 danger 样式本身都不会删除数据。

### ui.open · 打开引用

传入一个引用表达式。目标页密度由宿主决定，不能附加 density。示例要求投影行有 subject 引用。该字段可空时先用 `ui.when` 判断。

```lua
ui.when(ui.get("row.subject"),
  ui.button({ label = "打开原文", on_tap = ui.open(ui.get("row.subject")) })
)
```

### ui.call · 修改当前实体

传入完整 Trait ID、已声明的写方法和具名参数表。方法签名要求的字段必须写全。渲染前确认当前目标具备对应能力；只读扩展、多头冲突和已经删除的记录仍可能拒绝写入。

```lua
ui.button({
  label = "标记完成", kind = "primary", icon = "check",
  on_tap = ui.call("std/Checkable@1", "set_done", { done = true })
})
```

### ui.construct · 创建新实体

参数为带版本的 Schema ID 和预填参数表。字段名以 `construct.args` 为准，缺少的必填项可交由支持表单的宿主补齐。下面用当前实体的标题新建普通记录，要求 `std/Titled@1`。

```lua
ui.button({
  label = "另存为笔记", kind = "secondary", icon = "add",
  on_tap = ui.construct("std/record@1", { body = ui.get("Titled.title") })
})
```
