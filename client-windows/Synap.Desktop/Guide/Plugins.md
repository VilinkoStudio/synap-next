# 插件开发

## 从哪里开始

想改变一条待办的外观，可以直接复用已有数据，写一个视图。想记录新的字段、支持新的操作或增加查询方式，先定义数据，再设计界面。

### 先分清四个对象

`Schema` 定义怎样创建和存储一条实体，例如 `synap.workspace/todo@1`。`Trait` 定义读写能力，例如 `std/Checkable@1` 提供 `done` 和 `set_done`。
`Projection` 把符合条件的实体整理成有序的行，供列表查询。`View` 选择一行或一条实体，把字段绑定到控件，并声明用户操作。

### 两个插件可以独立发布

数据作者负责 Schema、能力实现和投影。界面作者在独立的 `.lua` 文件里声明 `view`，引用已注册的 ID。也允许在同一个插件里同时声明数据和视图。每个文件以 `plugin "命名空间" { api = 1 }` 开头。

先尝试“待办视图示例”，它只依赖标准库。再阅读“数据插件示例”，给待办增加自己的投影。两份完整文件都可以用代码块右上角的按钮复制。

### 目前支持到哪里

Rust 运行时负责解析、安装校验和存储声明式视图。Flutter 原型可以解释 `ui.*`。Windows 已支持部分列表视图与交互预览。先看“Windows 支持范围”，再选择控件。可在“设置 → 插件管理”导入、更新和导出插件。
本手册以仓库当前的 Lua API 1 为准。控件参考中的例子是视图表达式，除标明“完整文件”的例子外，需要放进对应的 `render`，并提供示例所依赖的字段。

## 待办视图示例

### 完整文件 · task_view.lua

试试下方开关，再把密度从 `card` 切到 `row`。卡片和详情显示完成状态，列表只显示标题与开关。预览使用 Rust 解析下方代码，交互只改变示例状态，不写入资料库。

复制代码，保存为 UTF-8 文本文件。这个视图匹配同时有标题和勾选能力的实体。切换开关后，视图把新的布尔值传给原有的写方法。

```lua
plugin "guide.tasks" { api = 1 }

view "guide.tasks/checklist@1" {
  match = { traits = {
    "std/Titled@1", "std/Checkable@1"
  } },
  slot = "root",
  density = { "row", "card", "page" },
  label = "简洁待办",
  render = ui.col({ gap = "sm" }, {
    ui.row({ gap = "sm", wrap = true }, {
      ui.toggle({
        label = "完成",
        value = ui.get("Checkable.done"),
        on_change = ui.call(
          "std/Checkable@1", "set_done",
          { done = ui.arg("value") }
        ),
      }),
      ui.text(ui.get("Titled.title"), {
        role = "subtitle", max_lines = 2
      }),
    }),
    ui.when(ui.ne(ui.density(), "row"),
      ui.when(ui.get("Checkable.done"),
        ui.badge(ui.fmt("{0}", "已完成"), { tone = "ok" }),
        ui.badge(ui.fmt("{0}", "待处理"), { tone = "accent" })
      )
    ),
  }),
}
```

### 逐项检查

`match.traits` 中的两个条件必须同时成立。用 `ui.get("Titled.title")` 读取短名和字段，调用方法则使用完整的 `std/Checkable@1`。只有 `done` 的投影行未必提供可写的 Trait。
`slot = "root"` 会接管整张卡。只想替换前导控件时，改用 `lead` 并把 `render` 缩减为开关。已经发布过的视图若更换槽位，要升大版本或换一个视图 ID。
`ui.arg("value")` 来自本次开关操作。用旧的 `ui.get("Checkable.done")` 回写，会导致用户点击后状态不变。

## 在 Windows 试用

### 从设置安装

1. 复制上一章的完整示例。进入“设置 → 插件管理 → 粘贴源码”，粘贴后点“预览变更”。已有文件时可点“导入插件”，选择 UTF-8 编码的单文件 Lua 源码，扩展名可以是 `.lua` 或 `.synap`。
2. 核对插件 ID、修订、定义变更和迁移记录数。选“取消”会丢弃本次草稿。确认安装会将完整定义写入当前资料库。只试效果时，使用上一章的交互预览即可。
3. 打开“待办”查看效果。纯 UI 插件会改变匹配行的展示方式。要为新的数据投影创建独立入口，请按下节操作。

### 把投影添加到导航栏

1. 依次安装“数据插件示例”中的 `demo.lua` 和 `demo_view.lua`。前者提供数据和查询，后者负责列表标题。只安装前者也可以用默认列表。
2. 打开“设置 → 插件管理 → 导航页面”，在“页面投影”中选择 `demo/open`。填写“演示待办”，点“添加到导航”。
3. 打开“演示待办”，点“新建记录”，在 `title` 中填入“整理会议笔记”，点“创建”。此投影只收录带标题的未完成项，勾选后记录会离开清单。
4. 再次选择同一个投影，可点“从导航隐藏”或“恢复到导航”。页面和记录保存在当前资料库，重启后仍会保留。

这里列出已安装插件用 `index = true` 公开的投影，排除系统和内置插件。每个投影复用一个不带前缀的完整列表页。需要键前缀的集合可用 `ui.container` 嵌入其他视图。

“新建记录”会列出投影所属插件的类型。只有一种类型时直接打开表单，没有类型时隐藏新建按钮。按构造参数填写字段，文本直接输入，引用可填 UUID，其他类型使用 JSON，例如布尔值填 `true`，文本列表填 `["工作","会议"]`。创建成功后，只有符合投影条件的记录会出现在当前列表。

### 更新和分享

同一插件 ID 再次导入时，检查变更中有没有意外移除的定义。先点“查看源码 → 导出源码”保存旧版，再导入新版本。导出的文件包含插件源码，不包含笔记或其他插件。依赖多个插件时先导入提供数据和能力的插件。Windows 将 `.synap` 视为单文件 Lua 文本，不支持压缩包或旧客户端的其他封装。

资料库在预览期间变更时，请重新导入并核对。遇到迁移失败或可能使其他插件失效的更新，先在独立库中检查。若插件由启动时的源码提供，请维护原始来源，避免重启后被覆盖。

### 在独立资料库中验证待办视图

先将“待办视图示例”中的完整文件保存为 `task_view.lua`。下面的 PowerShell 7 命令从仓库根目录运行，使用本机 .NET 10 和 Rust 工具链。它会创建全新的测试目录，仅在启动测试进程时设置环境变量，不会修改默认库。

```powershell
$profileDir = [IO.Directory]::CreateTempSubdirectory("SynapGuide-").FullName
$vault = Join-Path $profileDir "Vault"
$plugins = New-Item -ItemType Directory -Path "$vault/plugins" -Force
Copy-Item -LiteralPath ./task_view.lua -Destination $plugins.FullName -ErrorAction Stop
$oldProfile = $env:SYNAP_WINDOWS_PROFILE
$oldVault = $env:SYNAP_WINDOWS_VAULT
try {
    $env:SYNAP_WINDOWS_PROFILE = $profileDir
    $env:SYNAP_WINDOWS_VAULT = $vault
    Write-Output $vault
    dotnet run --project client-windows/Synap.Desktop
}
finally {
    $env:SYNAP_WINDOWS_PROFILE = $oldProfile
    $env:SYNAP_WINDOWS_VAULT = $oldVault
}
```

1. 在设置中核对资料库路径与命令打印的路径相同，再展开“插件与定义”，确认有 `guide.tasks` 和已注册的视图。
2. 在“待办”页面新建一项“买咖啡豆”。行首应出现带“完成”文字的开关。点击后该项会离开清单，在“最近”可以重新打开它。
3. 回到“文档”切换预览开关。预览不会改变刚才的数据。若只看到默认复选框，请核对文件扩展名、插件加载问题数和视图密度。

### 试用与安装的区别

打开资料库时，内核会处理库目录下的 `plugins/*.lua`。该操作会把定义写入测试库。移除源码文件不能撤销已写入的定义。要完全重做，可用新测试目录。不要把没有审阅的插件直接放入日常资料库。若要在发布前查看变更，请使用“试装与发布”的节点草稿流程。

## 笔记列表示例

### 完整文件 · note_list.lua

想在 Windows 上试一个纯展示插件，可以把下面的代码保存为 `note_list.lua`，按上一章的方法放进独立测试库的 plugins 目录。它复用 `sys/timeline`，无需新建类型或页面。“最近”和“今日”使用同一投影，都会应用这个视图。

```lua
plugin "guide.notes" { api = 1 }

view "guide.notes/summary@1" {
  match = { projection = "sys/timeline" },
  slot = "title",
  density = { "row" },
  label = "记录分类",
  render = ui.col({ gap = "xs" }, {
    ui.when(ui.eq(ui.get("row.schema"), "std/record"),
      ui.text(ui.fmt("{0}", "笔记"), { role = "caption" })
    ),
    ui.text(ui.coalesce(
      ui.get("row.title"), ui.get("row.excerpt"), "未命名记录"
    ), { role = "subtitle", max_lines = 1 })
  }),
}
```

### 为什么只接管 title

宿主继续展示时间、正文摘要和原有的待办操作。时间线上的普通记录使用 `row.excerpt`，待办通常有 `row.title`。投影给出的 `row.schema` 是不带版本号的类型名，和声明中带大版本的 `match.schema` 用途不同。

如果同时装了“待办视图示例”，待办的 root 视图会优先接管整行。要验证标题视图，先在“最近”新建一条普通笔记，检查标题上方是否出现“笔记”。

## 数据插件示例

### 完整文件 · demo.lua

下面的插件复用标准库的标题与勾选组件，创建待办类型，并公开一个按标题排序的未完成清单。投影保留实体 ID，让宿主能定位原记录。

```lua
plugin "demo" { api = 1 }

schema "demo/task" {
  compose = {
    title = "std/Title@1",
    check = "std/Check@1",
  },
  args = { title = "text" },
  construct = function(a)
    return { title = a.title, done = false }
  end,
}

projection "demo/open" {
  from = "std/Checkable@1",
  filter = function(t)
    return t.Titled ~= nil and not t.Checkable.done
  end,
  map = function(t)
    return { t.Titled.title, t.id }, {
      id = t.id, title = t.Titled.title, done = false
    }
  end,
  index = true,
}
```

### 数据从哪里来

`compose` 复用带读写实现的组件。`args` 声明调用者可传的构造参数。这里创建时只传 `title`，`done` 在构造函数中初始化。字段类型可用 `text`、`bool`、`int`、`float`、`ref`、`time`、`blob`、`map` 等。`[text]` 是文本列表，`text?` 允许空值。
`from` 选择输入能力。这个例子会收集所有带标题且未勾选的实体，包括其他插件创建的兼容待办。要限定范围，请另外提供并过滤明确的来源信息。
`map` 返回排序键和行值。`index = true` 让投影可以直接查询。视图只能消费实际输出的字段；`row.title` 来自这个例子的行值。

### 完整文件 · demo_view.lua

先装 `demo.lua`，再装下面的独立 UI 插件。它只替换标题。没有提供这个投影的库会拒绝安装。

```lua
plugin "demo.ui" { api = 1 }

view "demo.ui/open_title@1" {
  match = { projection = "demo/open" },
  slot = "title",
  density = { "row", "card" },
  label = "待办标题",
  render = ui.text(ui.get("row.title"), {
    role = "subtitle", max_lines = 2
  }),
}
```

## 试装与发布

### 1　准备独立测试库

下面使用 PowerShell 和仓库的 `synap-node` 命令行工具。请先启动自己的测试节点，把地址换成它的 App HTTP 地址。Windows 桌面版内嵌内核，不会自动启动这个 HTTP 服务。不要让节点和桌面端同时打开同一目录。

先把 `task_view.lua`、`demo.lua` 和 `demo_view.lua` 保存到当前目录。只检查待办视图时，可使用临时试装命令，返回变更集后自动丢弃。

```powershell
$U = Read-Host "测试节点的 App HTTP 地址"
synap-node describe --url $U
synap-node plugin --url $U --file task_view.lua
```

### 2　在同一草稿验证数据和视图

```powershell
$D = (synap-node draft open --url $U | ConvertFrom-Json).id
if (!$D) { throw "未取得草稿 ID" }
synap-node plugin --url $U --draft $D --install --file demo.lua
synap-node plugin --url $U --draft $D --install --file demo_view.lua
synap-node describe --url $U --draft $D
synap-node create --url $U --draft $D --schema demo/task@1 --args '{"title":"买咖啡豆"}'
synap-node rows --url $U --draft $D --projection demo/open
```

检查输出里是否有“买咖啡豆”和它的实体 ID。如果只想发布定义，请在另一个干净的草稿中只执行安装步骤，避免把测试记录一起发布。

### 3　需要导航入口时再创建页面

Windows 客户端可以直接使用“插件管理 → 导航页面”。使用节点命令时，先查看 `synap.workspace/all_pages`，避免重复创建。工作区插件存在时，可用下面的命令创建投影页。`projection` 和 `entity` 二选一。`listed = false` 仅隐藏导航入口。页面注册和视图匹配彼此独立。

```powershell
synap-node rows --url $U --draft $D --projection synap.workspace/all_pages
synap-node create --url $U --draft $D --schema synap.workspace/page@2 --args '{"title":"演示待办","projection":"demo/open"}'
synap-node draft changeset --url $U --id $D
```

### 4　选择保留或丢弃

核对迁移失败数、撤下的定义和测试数据。若这次只为验证，执行丢弃。需要发布到测试库时，单独执行下面的应用命令。两者只选一个。

```powershell
synap-node draft discard --url $U --id $D
```

```powershell
synap-node draft apply --url $U --id $D
```

## 版本与排错

### 安装时报错

找不到组件或属性时，核对大小写和可用参数。`ui.text` 需要 `role` 和一个表达式节点。`ui.text("标题")` 会失败，常量可以用 `ui.fmt("{0}", "标题")` 包装。`gap = 12`、`color = "#ff0000"` 不在白名单内。
找不到字段时，检查 `match.traits` 是否声明了对应 Trait，`row.*` 是否有 `match.projection`。方法不存在时，核对完整 Trait ID、写方法、参数名称和所有必填项。自定义视图的 `render` 必须是声明式树，不接受运行时 Lua 函数。

### 安装成功但没有匹配

核对行值是否真的有声明的字段、密度是否覆盖当前容器、槽位是否对该密度开放。宿主按用户指定、Schema 或投影、多 Trait、单 Trait、默认显示的优先级选取。先检查是否已有 `root` 视图接管整张卡。
用 `GET /v1/catalog` 查看 `views`，再按版本化 ID 读取 `GET /v1/views?id=demo.ui/open_title@1`。试装时两次请求都要带同一 `draft` 参数。目录只含匹配信息，完整渲染树在视图详情中。

### 升级与兼容

文件是批量加载的载体。每条视图独立存储，不能捕获文件顶层的局部辅助函数。兼容的样式修改可沿用 `@1`。改槽位、删密度或收窄匹配条件时需要新大版本，例如 `@2`。更新前先导出完整源码并查看差异，检查是否意外遗漏旧定义。
进一步阅读仓库中的 `docs/010-plugin-quickstart.md`、`docs/011-default-view.md` 和 `docs/012-ui-composition.md`。曲线、评分和预填构造示例见 `evals/plugins/coffee.lua` 与 `evals/plugins/coffee_journal.lua`。
