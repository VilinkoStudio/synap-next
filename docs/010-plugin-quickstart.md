# 010 插件语法快速入门

一页写完：怎么写一个数据插件、装上、建立数据、查询。完整语义见
[006 runtime](006-synap-runtime.md)；本文只讲语法和常用校验。

## 一条规则

一个插件就是**一个 Lua 文件**。每条声明都长一个样：

```lua
keyword "id" { 字段表 }
```

`keyword` 只有 `plugin`、`trait`、`component`、`schema`、`impl`、`projection`。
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
  filter = function(t) return not t.Checkable.done end,
  map = function(t) return { t.Titled.title }, { id = t.id, title = t.Titled.title } end,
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

## 声明速查

| 声明 | 作用 | 必填 | 可选 |
| --- | --- | --- | --- |
| `plugin "id"` | 文件身份 | `api = 1` | — |
| `trait "id@major"` | 能力合同 | — | `read`、`write`、`doc`（至少写一个有意义的） |
| `component "id@major"` | 可复用字段 + 能力 | `fields`、`construct` | `merge`、`impl`、`upgrade`、`doc` |
| `schema "ns/name"` | 实体类型 | — | `compose`、`fields`、`args`、`construct`、`merge`、`delegate`、`upgrade`、`on_delete_conflict`、`doc` |
| `impl "trait@major"` | 一条实现 | `schema`、`extract` | 写方法（自己的 schema 必须写全；别人的 schema 只能读）、`doc` |
| `projection "ns/name"` | 只读索引 | `from`、`map`、`index = true` | `filter` |
| `view "ns/name@major"` | 声明式视图 | `match`、`slot`、`density`、`render` | `label`、`doc` |

内置组件：`std/Title@1`、`std/Text@1`、`std/Check@1`、`std/Time@1`、`std/Tags@1`、`std/Children@1`、`std/Members@1`、`std/Attention@1`。内置能力：`Titled`、`HasText`、`Checkable`、`Temporal`、`Tagged`、`Tree`、`Context`、`Attention`。

## 类型

`bool`、`u8/u16/u32/u64`、`i8/i16/i32/i64`（`int` = `i64`）、`float`、`text`、`bytes`、`ref`、`blob`、`time`（`hlc`）、`any`、`[T]`、`T?`。

`?` 表示可为 `null`。认不出的类型在加载时报错，不会悄悄关掉校验。

## 投影：只认能力，不认类型

- `from` 写 **trait**，不写 schema：所有实现者都进这条投影；`extract` 返回 `nil` 的实体不在里面（成员资格是动态的）。
- `map` 返回两个值：**key 元组**（只放标量，决定排序）和 **value 表**（覆盖索引里给列表看的字段）。
- `filter` 可选，在 `map` 之前跑。
- 函数里能看到的：`t.id`、`t.<Trait短名>`（如 `t.Checkable`、`t.Priority`），以及 schema 组合进来的其它能力。**看不到 schema 私有字段**——要给人看，就写进 trait 的 `read` 并在 `extract` 里交出去。

## 会被当场拒绝的写法

| 写法 | 报错（原文） |
| --- | --- |
| Trait 声明 3 个写方法，impl 只写 2 个 | ``impl `…` for `…` is missing write method `x` `` |
| `extract` 少交 `read` 里的必填字段 | ``impl `…` for `…`: extract returned no `x`, but read declares it`` |
| `extract` 交了 `read` 没声明的字段 | ``impl `…` for `…` returned unknown field `x` `` |
| 投影写了 `fitler` | ``projection `…`: unknown field `fitler` `` |
| 投影没写 `map` / `index = true` | ``projection `…` needs `map = function ... end` `` / ``needs `index = true` `` |
| `construct` 收到没声明的参数 | ``schema `…` constructor does not take `x` `` |
| 必填字段 / 必填组件缺失 | ``schema `…` field `x` is missing`` / ``schema `…` is missing required component partition `x` `` |
| 给别人的 schema 写 impl 且带写方法 | ``extension impls are read-only`` |

可选 `read` 字段缺席时补 `null`；必填字段缺席直接失败，不会留到列表里变成 nil。

## 版本

- 引用处（`impl` 的 `schema`、投影的 `from`、Trait 引用）**必须写 `@major`**。
- 声明处（`schema`、`component`）可以省略，默认 `@1`。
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
synap-node call --url "$U" --draft "$D" "$ID" --trait std/Checkable@1 --method set_done --args '{"done":true}'
synap-node draft changeset --url "$U" --id "$D"

# 满意才发布；不要这次修改就用 discard 代替 apply。
synap-node draft apply --url "$U" --id "$D"
```

如果只想检查源码，`plugin --file demo.lua` 不加 `--install`：它会建临时草稿，返回变更集后丢弃。不带 `--draft` 的 `plugin --install` 则会直接发布到 main。

`plugins/*.lua` 是收件箱：节点每次开库会把目录里的插件装一遍。

## 现在还没有的

- `extend`（扩展组件）：加载报 `not implemented`。
- 多个扩展 Impl 争同一对 `(Trait, Schema)`：报 `AmbiguousImpl`，没有"用户选一个"。
- 临时查询：只能读已注册的投影；`ask` / 写回管线还是设计稿（006 §10.7）。
