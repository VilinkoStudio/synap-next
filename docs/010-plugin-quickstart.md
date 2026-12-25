# 010 插件语法快速入门

一页写完：怎么写一个数据插件、装上、建立数据、查询。完整语义见
[006 runtime](006-synap-runtime.md)；本文只讲语法和常用校验。

## 一条规则

一个插件就是**一个 Lua 文件**。每条声明都长一个样：

```lua
keyword "id" { 字段表 }
```

文件按 [Luau](https://luau.org) 解释执行（锁定 0.748），后缀仍是 `.lua`。Lua 5.1 的写法照旧能用，类型注解、`if a then b else c` 表达式、`x += 1`、`continue` 和反引号插值是可选的。

数据声明使用 `plugin`、`trait`、`component`、`schema`、`impl`、`projection`。当前原型还支持可选的 `view` 声明。
声明顺序无关，函数都是纯函数。定义里的函数**不要捕获文件顶层的 `local`**：每条定义要能单独存取，要复用的辅助函数复制进函数体里。

## 最小插件：不写 trait 也不写 impl

能力先从组件拿。`std/Check@1` 自带 `Checkable`，`std/Title@1` 自带 `Titled`：

```lua
plugin "demo" { api = 1 }

schema "demo/task" {
  compose = { title = "std/Title@1", check = "std/Check@1" },
  args = { title = "text" },
  construct = function(args)
    return { title = args.title, done = false }
  end,
}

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

装好后 `demo/open` 就是"所有实现了 Checkable 且没勾的东西"，不管它属于哪个 schema。

## 自定义能力：trait + impl

组件给不了的能力（比如 `priority`），自己声明 trait，再写 impl。下面这段接着写在上面的文件里，`plugin` 块只写一次：

```lua
trait "demo/Priority@1" {
  read = { priority = "u8" },
  write = { set_priority = { args = { priority = "u8" } } },
  doc = "优先级 0-9。",
}

schema "demo/item" {
  compose = { title = "std/Title@1" },
  fields = { priority = "u8" },
  args = { title = "text", priority = "u8?" },
  construct = function(args)
    return { title = args.title, priority = args.priority or 2 }
  end,
}

impl "demo/Priority@1" {
  schema = "demo/item@1",
  extract = function(r) return { priority = r.priority } end,
  set_priority = function(r, a) r.priority = a.priority; return r end,
}
```

`impl` 给自己的 schema 写时，Trait 有几个写方法就必须写几个。给**别人的** schema 写 impl（扩展 Impl）只能读，带写方法会被拒绝。

## 组件用 Lua 实现能力

组件里的 `impl` 可以直接写 Trait 名字，按同名字段委托；也可以写 Lua，函数只拿到并修改自己的组件分区：

```lua
trait "demo/Estimated@1" {
  read = { minutes = "u16" },
  write = { set_minutes = { args = { minutes = "u16" } } },
  doc = "预计耗时（分钟）。",
}

component "demo/Minutes@1" {
  fields = { minutes = "u16" },
  impl = {
    ["demo/Estimated@1"] = {
      extract = function(r) return { minutes = r.minutes } end,
      set_minutes = function(r, a, ctx) r.minutes = a.minutes; return r end,
    },
  },
  construct = function(a) return { minutes = a.minutes or 0 } end,
}
```

组件函数看不到也改不到其它组件或 Schema 自有字段。Schema 自己手写的 `impl` 优先于组件实现；两个组件提供同一个 Trait 时仍要 `delegate` 消歧。

## 声明速查

| 声明 | 作用 | 必填 | 可选 |
| --- | --- | --- | --- |
| `plugin "id"` | 文件身份 | `api = 1` | — |
| `trait "id@major"` | 能力合同 | — | `read`、`write`、`doc`（至少写一个有意义的） |
| `component "id@major"` | 可复用字段 + 能力 | `fields`、`construct` | `merge`、`impl`、`upgrade`、`doc` |
| `schema "ns/name"` | 实体类型 | — | `compose`、`fields`、`args`、`construct`、`entry`、`merge`、`delegate`、`upgrade`、`on_delete_conflict`、`doc` |
| `impl "trait@major"` | 一条实现 | `schema`、`extract` | 写方法（自己的 schema 必须写全；别人的 schema 只能读）、`doc` |
| `projection "ns/name"` | 只读索引或插件私有中间流 | `from`、`map` 或 `flat_map`、`index = true` 或 `index = false` | `filter`、`join`、`distinct` |
| `view "ns/name@major"` | [声明式视图原型](012-ui-composition.md#六声明式-view-语法与安装期校验) | `match`、`slot`、`density`、`render` | `label`、`doc` |

内置组件：`std/Title@1`、`std/Text@1`、`std/Check@1`、`std/Time@1`、`std/Tags@1`、`std/Children@1`、`std/Members@1`、`std/Attention@1`、`std/Attachment@1`。内置能力：`Titled`、`HasText`、`Checkable`、`Temporal`、`Tagged`、`Tree`、`Context`、`Attention`、`Searchable`、`Attributes`、`AttachedTo`。内置能力载体：`std/check@1`（`std/Check@1 + std/Attachment@1`，只为已有实体提供 `Checkable`，不带标题）。

## 类型

`bool`、`u8/u16/u32/u64`、`i8/i16/i32/i64`（`int` = `i64`）、`float`、`text`、`bytes`、`ref`、`blob`、`time`（`hlc`）、`map`、`any`、`[T]`、`T?`。

`?` 表示可为 `null`。认不出的类型在加载时报错，不会悄悄关掉校验。

`map` 是字符串键的开放映射，可嵌套规范值。映射中的显式空值在 Lua 里是 `synap.null`，缺键是 `nil`。用 `synap.patch(原映射, 改动映射)` 按顶层键覆盖，保留未改动的值以及空列表、字节串和浮点数的类型。

整数除了满足字段类型，还必须落在 −2^53 到 2^53 之间（含端点）。构造参数和插件返回值都按这个范围检查。Luau 用双精度数做运算，检查无法恢复计算中已经舍入的位；要原样保留更大的编号，请用 `text`。

## 静态检查（可选）

在文件第一行写 `--!strict`，再运行 `synap-node check`，拼错的字段、没判空的可选值、错误的参数会在装载之前按行列报出来：

```lua
--!strict
plugin "demo.shelf" { api = 1 }

projection "demo.shelf/by_priority" {
  from = "demo/Priority@1",
  map = function(t)
    local title = if t.Titled then t.Titled.title else "无标题"
    return { t.Priority.priority, title }, { id = t.id, title = title }
  end,
  index = true,
}
```

```bash
synap-node check --url "$U" --file shelf.lua                # 按 main 的定义检查
synap-node check --url "$U" --draft "$D" --file shelf.lua   # 按草稿检查，认得只在草稿里的 Trait
synap-node check --url "$U" --draft "$D" --file shelf.lua --types   # 只列出可用的类型
```

```text
shelf.lua:7:36: error: Key 'titel' not found in table 'Read_std_Titled_1'
```

- 退出码：0 没有错误，1 有诊断错误，2 没能检查（缺分析器、节点不可达、草稿不存在）。`--json` 输出同样的内容给脚本用。
- **回调参数不用写注解。** `t`、`args`、`r`、`a` 的类型从同一条声明的 `from`、`args`、`schema` 得出。来源 Trait 的读值一定在；别的能力都可能缺席，用之前先判断。
- **要写注解时用现成的名字**，规则是种类加 id，标点换成 `_`，大版本总在末尾：`Read_std_Titled_1`、`Record_demo_item_1`、`Args_demo_item_1`、`Args_demo_Priority_1_set_priority`、`Input_demo_shelf_by_priority`。两个 id 拼成同一个名字时都不占用它，改带 `__1`、`__2`，`--types` 的输出里会注明。
- **上游投影的 `t.value` 是 `unknown`**，因为覆盖值没有声明类型。写明你依赖的形状：`local item = t.value :: { id: Ref, title: string }`。
- 函数里自己写的辅助函数，参数要写类型。`type` 声明和辅助函数一样写在函数体内，文件顶层的类型不能被定义引用。
- 文件头以第一条模式指令为准。严格文件里要放宽某条定义，就在它的上一行单独写 `--!nonstrict`，只影响紧接着的第一条声明。没有 `--!strict` 的文件也能检查，只报确定的错误。
- 循环、变量或函数拼出来的声明读不出 id 和字段，检查器给一条 `warning` 说明没检查到哪里，不猜。

检查只读一次节点的定义元数据（`describe`）。它不执行插件、不开草稿、不写库，源码也不离开本机。它不能代替试装：取值范围、`impl` 是否写全、`ui.get` 的路径、投影是否成环，仍由 `plugin --file` 判断。

检查要用分析器 `synap-luau-check`，开库和运行都不需要它。GitHub Release 的服务端压缩包里已经带上；从源码安装需要 CMake 3.24+ 和 C++17 编译器，首次构建会下载锁定版本的 Luau 源码并核对摘要：

```bash
just install-luau-check
# 或者
cmake -S tools/luau-check -B target/luau-check -DCMAKE_BUILD_TYPE=Release
cmake --build target/luau-check --target synap-luau-check --parallel
```

`synap-node` 依次找 `--analyzer`（或环境变量 `SYNAP_LUAU_CHECK`）、自己旁边的同名程序和 `PATH`。分析器与运行时的 Luau 版本不同就拒绝检查。

## 日期与文本

在构造、写方法、`extract` 或投影函数中直接调用 `synap.date` 和 `synap.text`。它们只读参数，不访问设备时钟、时区或语言设置。写入时可传 `ctx.now.physical_ms`；投影里用记录已有的时间。

```lua
local day = synap.date.from_ms(0, 480)       -- "1970-01-01"，UTC+08:00
local next_day = synap.date.add_days(day, 1) -- "1970-01-02"
local p = synap.date.parts(next_day)
local week = {"一", "二", "三", "四", "五", "六", "日"}
local title = string.format("%d月%d日 · 周%s", p.month, p.day, week[p.weekday])
local preview = synap.text.excerpt("  下雪了\n 去实验室  ", 5) -- "下雪了 去…"
```

- `synap.date.iso(2024, 2, 29)` 用整数年月日生成 `"2024-02-29"`。`parts(day)` 和 `add_days(day, n)` 只读严格的 `YYYY-MM-DD`。`parts` 返回 `year`、`month`、`day`、`weekday`（周一为 1，周日为 7）；天数 `n` 可为负。
- `from_ms(ms, offset_minutes)` 把 Unix 毫秒数换成本地日历日，必须给出相对 UTC 的固定偏移分钟数（−1439 到 1439）。日期按公历计算。日期串格式错误、日期不存在或年份超出 0001–9999 时返回 `nil`。
- `synap.text.clip_bytes(text, n)` 取不超过 `n` 字节的最长完整 UTF-8 前缀，保留空白，不加省略号。`excerpt(text, n)` 去掉首尾空白，连续空白合成一个空格，按 Unicode 标量值截取；还有正文时另加 `…`。两者的 `n` 为非负整数，0 返回空串。
- 参数类型不符、无效 UTF-8、偏移或长度不合法会报 Lua 错误。数值参数须为绝对值小于 2^53 的整数，文本数字先用 `tonumber` 转换。

## 保存记录，基于它添加能力或创建待办

1. 构造 `std/record@1`，传 `{"body":"试用感受","attributes":{"score":8.0}}`。正文和属性可只给一项，创建时至少一项非空。记下返回的 ID 为 A。
2. 在 A 上调用 `std/Attributes@1.patch`，传 `{"values":{"score":null}}` 保留键和空值。要删键，用 `remove` 并传 `{"key":"score"}`。正文走 `std/HasText@1.set_body`。
3. 给 A 加勾选：`synap-node attach "$A" --url "$U" --trait std/Checkable@1`，得到 B（`std/check@1`：只有勾选状态和来源，不复制标题或正文，A 不变；在草稿里加 `--draft "$D"`）。省略 `args` 时是 `{}`，不要自己传 `subject`。等价 HTTP：`POST /v1/entities/{A}/attachments[?draft={D}]`，请求体 `{"trait":"std/Checkable@1"}`，成功返回 `201 {"id":"B"}`。
4. 要一个带标题的独立待办，构造 `synap.workspace/todo@1`，传 `{"title":"复测","subject":{"$ref":"A 的 UUID"}}`；省略 `subject` 就直接建独立待办。它保持原有形状（`Title + Check`、自己的可选 `subject` 字段和显式 `AttachedTo` 实现），入口是普通构造入口，不带 `provides`，所以通用 `attach` 不会选它。
5. 用 `{"queries":{"items":{"projection":"std/attachments","prefix":[{"$ref":"A 的 UUID"}]}}}` 读挂载项。行里 `id` 是 B 的引用，`subject` 指向 A，带 `schema` 与可用时的 `title`/`done`。对 B 调用 `std/Checkable@1.set_done`；用 `std/AttachedTo@1.set_subject` 改挂、`detach` 解除。工作区待办投影 `synap.workspace/todos` 的覆盖值也带 `subject`。

B 指向 A 不把 `Checkable` 转给 A，A 也不会变成可勾选；直接 Trait 始终是实例自己实现的。C 还可以再挂到 B 上，两条挂载关系互不转发，也不继承。

构造器可声明 `entry = { label = "基于此新建待办", subject = "subject", prefill = "title" }`。`subject` 指向构造参数中的 `ref` 或 `ref?`，`prefill` 可选，指向 `text` 或 `text?`。`requires = "std/HasText@1"` 按来源 A 的**当前实例**能力筛选；`provides = "std/Checkable@1"` 才让这个 Schema 成为通用 `attach` 的候选。没有 `provides` 的入口（如工作区待办）仍可用于普通构造和预填。这些是发现信息，写入时运行时仍会校验来源存在、`requires`、`args` 不得包含或覆盖 `subject`、以及 B 的挂载指向和承诺能力。

## 自定义挂载能力

复用 `std/Attachment@1` 加自己的组件与 Trait，就能得到同样的挂载、改挂和解除行为，不需要手写 `std/AttachedTo@1`：

```lua
plugin "demo" { api = 1 }

trait "demo/Estimated@1" {
  read = { minutes = "u16" },
  write = { set_minutes = { args = { minutes = "u16" } } },
  doc = "预计耗时（分钟）。",
}

component "demo/Minutes@1" {
  fields = { minutes = "u16" },
  impl = {
    ["demo/Estimated@1"] = {
      extract = function(r) return { minutes = r.minutes } end,
      set_minutes = function(r, a) r.minutes = a.minutes; return r end,
    },
  },
  construct = function(a) return { minutes = a.minutes or 0 } end,
}

schema "demo/estimate" {
  compose = { attachment = "std/Attachment@1", minutes = "demo/Minutes@1" },
  args = { subject = "ref", minutes = "u16" },
  entry = { label = "加预计耗时", subject = "subject", provides = "demo/Estimated@1" },
  construct = function(a) return { subject = a.subject, minutes = a.minutes } end,
}
```

调用 `synap-node attach "$A" --trait demo/Estimated@1 --args '{"minutes":30}'`。`args` 不能包含 `subject`；多个合格提供者时必须用 `--schema`（HTTP/MCP 是 `schema`）指定。`requires` 可选，例如 `requires = "std/HasText@1"`。

## 投影：实体源只认能力，组合可接上游

- 实体源 `from = "std/Checkable@1"` 写 **trait**（或 trait 列表），不写 schema：所有实现者都进这条投影；`extract` 返回 `nil` 的实体不在里面（成员资格是动态的）。函数里能看到的：`t.id`、`t.<Trait短名>`（如 `t.Checkable`、`t.Priority`），以及 schema 组合进来的其它能力。**看不到 schema 私有字段**——要给人看，就写进 trait 的 `read` 并在 `extract` 里交出去。直接 Trait 只来自实体自己的实现，不由引用转发或继承。
- `map` 返回两个值：**key 元组**（只放标量，决定排序）和 **value 表**（覆盖索引里给列表看的字段；可放 `ref`，如 `id = t.id`、`subject`，保持引用类型）。一条输入要产出多行时用 `flat_map`，返回 `{ key = {...}, value = {...} }` 列表。`filter` 可选，在 `map`/`flat_map` 之前跑。
- 组合上游写 `from = { projection = "ns/name" }`，输入用 `t.key` 和 `t.value`；上游可以是同插件的私有流，也可以是其他插件的公开投影。`join = { projection = "ns/right", on = N }` 可选，只和这种 `from` 搭配：`N` 必须是正整数，按两侧前 N 个带类型的逻辑键分量相等配对，不比较隐藏物理后缀；下游看到 `t.left` 和 `t.right`，各有 `key`/`value`。`distinct = true` 对 `map`/`flat_map` 后的相同逻辑键和覆盖值按贡献数去重（`0 ↔ 正数` 才增删），先定身份再补显示。
- `aggregate = "sum"` 按完整逻辑键合并整数贡献。例如 `map = function(t) return { t.value.category }, t.value.minutes end`，每个类别得到 `{count, sum}`，`sum` 为零不会消失，撤销最后一项才会。和 `distinct` 二选一。
- 只想让部分文字参与检索，就实现 `std/Searchable@1`，返回 `title`、`corpus`、`tags` 中需要的字段。空表明确排除，未实现才取标准标题、正文和标签。
- 想让 Recall 顺着记录找到另一条资料，可在用户实体里保存有类型的 `ref`。目标还要有自己的检索语料。公开一个含 `ref` 的投影可供 `query` 读取，不会自动给 Recall 新增一条路径。见 [016 搜索与回忆](016-search-and-recall.md)。
- `index = true` 是公开投影，可读取、订阅、被 `view` 匹配，也可作其他插件的上游；`index = false` 是插件私有流，不能读取、不能被 `view` 引用，也不能跨插件作上游。公开上游可以跨插件；上游缺失或依赖成环在安装时报错；定义修订沿上游传递。私有的一元流可以不落成树。
- 读挂载用 `std/attachments`（键前缀 `[{"$ref": A}]`，覆盖值含 `id`、`subject`、`schema` 以及可用时的 `title`/`done`）；`sys/backlinks` 的前缀也接受 `[{"$ref": A}]` 或 A 的 UUID，但它列出所有引用字段（包括 `std/Context` 成员），不能代替挂载投影。

按情景列未完成待办：每个待办从自身 ID 和 `subject` 发出路径，与成员引用按第一分量连接，`(K, B)` 去重后带标题公开。只覆盖直接成员待办和挂在直接成员下的一跳：

```lua
projection "demo/member_refs" {
  from = { projection = "synap.workspace/members" },
  map = function(t)
    return { t.value.id }, { context = t.value.context }
  end,
  index = false,
}

projection "demo/todo_paths" {
  from = { projection = "synap.workspace/todos" },
  flat_map = function(t)
    local b = t.value
    local paths = { { key = { b.id }, value = { id = b.id, title = b.title, subject = b.subject } } }
    if b.subject and b.subject.id ~= b.id.id then
      paths[#paths + 1] = { key = { b.subject }, value = { id = b.id, title = b.title, subject = b.subject } }
    end
    return paths
  end,
  index = false,
}

projection "demo/context_todos" {
  from = { projection = "demo/member_refs" },
  join = { projection = "demo/todo_paths", on = 1 },
  map = function(t)
    local id, context = t.right.value.id, t.left.value.context
    return { context, id }, {
      id = id, context = context, title = t.right.value.title, subject = t.right.value.subject,
    }
  end,
  distinct = true,
  index = true,
}
```

然后按 `[{"$ref":"<K>"}]` 读 `demo/context_todos`。作者自己的中间流保留 `index = false`，只把最终结果设为 `index = true`；环、未知上游与私有流跨插件引用都会在安装时被拒绝。

## 会被当场拒绝的写法

| 写法 | 报错（原文） |
| --- | --- |
| Trait 声明 3 个写方法，impl 只写 2 个 | ``impl `…` for `…` is missing write method `x` `` |
| `extract` 少交 `read` 里的必填字段 | ``impl `…` for `…`: extract returned no `x`, but read declares it`` |
| `extract` 交了 `read` 没声明的字段 | ``impl `…` for `…` returned unknown field `x` `` |
| 投影写了 `fitler` | ``projection `…`: unknown field `fitler` `` |
| 投影没写 `map` / `flat_map`，或两个都写 | ``projection `…` needs exactly one of `map = function ... end` / `flat_map = function ... end` `` / ``projection `…`: `map` and `flat_map` are mutually exclusive`` |
| 投影没写 `index = true` 或 `index = false` | ``projection `…` needs `index = true` or `index = false` `` |
| `join.on` 不是正整数，或 `join` 没有上游 `from` | ``projection `…`: `join.on` must be a positive integer, got `0` `` / ``projection `…`: `join` is only allowed with an upstream projection source`` |
| `construct` 收到没声明的参数 | ``schema `…` constructor does not take `x` `` |
| 必填字段 / 必填组件缺失 | ``schema `…` field `x` is missing`` / ``schema `…` is missing required component partition `x` `` |
| 给别人的 schema 写 impl 且带写方法 | ``extension impls are read-only`` |
| 函数用了文件顶层的 `local` 或 `type` | ``function captures a local from outside its definition: `x`; move it inside the function`` |
| 改写标准库，如 `table.insert = nil` | `attempt to modify a readonly table` |
| 对中间有 `nil` 的数组取 `#` 或 `table.concat` | ``length of a list with a gap: [2] is nil but [3] is set; …`` |
| 不能换成 `continue` 的 `goto`、弱表、另起一行的 `(` | 见 [006 §11](006-synap-runtime.md#11-插件运行环境) |
| `attach` 的 `args` 带入口绑定的来源参数 | ``attach binds <参数名> from entity; omit it from args`` |
| `attach` 有多个合格提供者但没给 `schema` | ``multiple attachment providers for …; specify schema: …`` |
| 没有 `entry.provides` 匹配请求的 Trait，或来源不满足 `requires` | 没有合格提供者的错误，不会降级成普通构造 |

可选 `read` 字段缺席时补 `null`；必填字段缺席直接失败，不会留到列表里变成 nil。

## 版本

- 引用 Trait 或 Schema 处（`impl` 的 `schema`、`entry.requires` / `provides`、以 Trait 为源的 `from`）**必须写 `@major`**；投影引用写 `ns/name`，不带版本（`from = { projection = "ns/name" }`、`join.projection`）。
- 声明处（`schema`、`component`）可以省略，默认 `@1`。
- 写了类型、新语法或 `--!strict` 的定义，旧版 Synap（LuaJIT）读不了。先升级同一个库的全部设备，再把这样的插件应用到 main（见 006 §11）。
- 同一大版本只能做兼容修改（加可选字段、加方法）；删字段、加必填字段、删方法要起新大版本并写 `upgrade`（见 006 §6）。

## 试装、安装、使用

在 App 的「设置 → 插件与定义」中选择「从文件安装」，可先查看定义差异和记录迁移结果。更新已有插件时，先打开该插件并导出完整 Lua，再修改文件。更新文件里省略的旧定义会在预览中列为「将撤下」。

下面的 `U` 指向你自己的**测试库**的 App HTTP；不要拿日常使用的库做写入实验。

```bash
# 开一份草稿，把插件暂存在里面。下面每条读写都显式带上同一个 ID。
D=$(synap-node draft open --url "$U" | jq -r .id)
synap-node plugin --url "$U" --draft "$D" --install --file demo.lua
synap-node describe --url "$U" --draft "$D"
ID=$(synap-node create --url "$U" --draft "$D" --schema demo/task@1 --args '{"title":"买咖啡"}')
synap-node rows --url "$U" --draft "$D" --projection demo/open

# 只有要让人从工作区打开的工具才需要页面。更新插件时先查已有页面，不要重复创建。
synap-node rows --url "$U" --draft "$D" --projection synap.workspace/all_pages
synap-node create --url "$U" --draft "$D" --schema synap.workspace/page@2 \
  --args '{"title":"演示待办","projection":"demo/open"}'
synap-node rows --url "$U" --draft "$D" --projection synap.workspace/pages

synap-node call --url "$U" --draft "$D" "$ID" --trait std/Checkable@1 --method set_done --args '{"done":true}'
synap-node draft changeset --url "$U" --id "$D"

# 满意才发布；不要这次修改就用 discard 代替 apply。
synap-node draft apply --url "$U" --id "$D"
```

`index = true` 让投影可查询，不会自动添加导航入口。上例在带工作区的测试库里创建了一个投影页。也可以用 `entity` 代替 `projection`，把一条记录固定为页面。设置 `listed: false` 只从导航里隐藏页面，不影响数据。详见 [007 页面导航](007-synap-app.md#4-页面导航)。
如果只想检查源码，`plugin --file demo.lua` 不加 `--install`：它会建临时草稿，返回变更集后丢弃。不带 `--draft` 的 `plugin --install` 则会直接发布到 main。

`plugins/*.lua` 是收件箱：节点每次开库会把目录里的插件装一遍。

集合只读已注册的投影。临时看一次也按投影名和窗口读，`query` 不接受现写的过滤函数。需要新的组织方式时，先在草稿里装带投影的插件，读同一份草稿验证。关系投影的设计见 [015](015-records-and-attachments.md)。

## 现在还没有的

- 多个扩展 Impl 争同一对 `(Trait, Schema)`：报 `AmbiguousImpl`，没有"用户选一个"。
- `ask` / 写回管线还是设计稿（006 §10.7）。
