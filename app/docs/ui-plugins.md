# Synap 前端插件开发指南

本文适用于仓库中 `app/` 下的 Synap Android 客户端的 **UI 插件协议 v1**。安装好 Synap，再准备一个能保存 UTF-8 纯文本的编辑器，就可以制作、导入和分享自己的插件。三个完整示例都使用随应用提供的 `synap.notes` 数据库插件。

同一篇笔记可以出现在笔记列表里，也可以在日历中按天回看。**一个 UI 插件定义看板里的一个入口和打开后的页面。** 你选择用户要看的记录、页面布局和可执行的操作。Synap 客户端（下文称「宿主」）负责读取和保存记录，并按当前主题绘制界面。

| 我想做什么 | 从这里开始 |
| --- | --- |
| 从零制作一个插件 | [第一个插件](#第一个插件) |
| 按日期查看笔记，适配手机和平板 | [日历视图](#日历视图) |
| 用复选框更新任务状态 | [待办清单](#待办清单) |
| 查字段、控件和交互规则 | [文件格式](#文件格式) · [布局与组件](#布局与组件) · [数据绑定](#数据绑定) · [新建与编辑](#新建与编辑) |
| 接入自己的数据、排查错误或发布 | [对接数据库插件](#对接数据库插件) · [常见问题](#常见问题) · [发布与更新](#发布与更新) |

## 第一个插件

做一个「笔记索引」，让用户从标题和日期中找到一篇笔记，点开后阅读或编辑正文。它和内置的 Note List 共用记录，适合用来验证读写是否生效。

### 保存文件

复制下面的完整 JSON，用 UTF-8 编码保存为 `example.ui.index.synap`。如果编辑器自动添加了 `.txt`，去掉这个后缀。

```json
{
  "api": 1,
  "kind": "ui",
  "id": "example.ui.index",
  "name": "笔记索引",
  "version": "1.0.0",
  "icon": "notes",
  "dependencies": ["synap.notes"],
  "bounds": ["std/Titled@1", "std/HasText@1"],
  "query": {
    "projection": "synap.notes/all"
  },
  "create": {
    "schema": "synap.notes/note@1",
    "fields": ["title", "body", "date"]
  },
  "layouts": {
    "compact": {
      "type": "noteList",
      "title": {"bind": "item.title"},
      "subtitle": {"bind": "item.date"}
    },
    "expanded": {
      "type": "noteList",
      "title": {"bind": "item.title"},
      "subtitle": {"bind": "item.date"}
    }
  }
}
```

### 在 Synap 中验证

1. 打开 **设置 → 插件管理 → 导入插件**，选择刚保存的文件。确认弹窗中显示「笔记索引」和「UI 插件 · 1.0.0」，点 **导入**。
2. 回到 **看板 → 笔记索引**。已有笔记会列出标题和日期。空库会显示「暂无记录」。
3. 点 **新建**，标题填「车站附近的书店」，写一段正文，记下所选日期，点 **保存**。列表中应出现标题，下一行是日期。
4. 回到看板，打开 **Note List**，找到同一条记录。这里的副标题是正文。点开修改标题并保存，再打开「笔记索引」，两处应显示相同的新标题。

试着把两处 `item.date` 都换成 `item.body`，将 `version` 改为 `1.0.1`，保留 `id` 并重新导入。确认「更新插件？」后，原入口会展示正文的前几行。点开记录，仍能看到之前保存的日期。

### 读懂这份文件

| 设计问题 | 示例中的选择 | 谁负责 |
| --- | --- | --- |
| 从哪里读记录 | `dependencies` 指定数据库插件，`query.projection` 选择它提供的有序结果集（投影） | 数据库插件定义内容和顺序，宿主负责查询和翻页 |
| 一行怎么画 | `noteList` 重复显示每条记录，`item.title` 和 `item.date` 分别填入两行文字 | UI 插件安排信息层级，宿主绘制列表 |
| 新建什么记录 | `create.schema` 选择记录结构（Schema），`fields` 指定要收集的参数 | 宿主显示表单，数据库插件根据参数创建记录 |
| 现有记录能做什么 | `bounds` 描述视图期望的能力（Trait），如读写标题 | 宿主打开记录时检查它实际具备的能力 |
| 在不同窗口怎么排 | `layouts` 提供两棵组件树，简单列表可以共用相同设计 | 宿主按当前可用宽度选择布局 |

## 日历视图

把上面的笔记换一种方式呈现。用户选中某一天后，列表只显示当天的笔记。窄窗口先选日期再向下阅读，宽窗口左侧选日期，右侧显示当天的记录。将下面的内容保存为 `example.ui.journal.synap`，按相同步骤导入。

```json
{
  "api": 1,
  "kind": "ui",
  "id": "example.ui.journal",
  "name": "按日回看",
  "version": "1.0.0",
  "icon": "calendar",
  "dependencies": ["synap.notes"],
  "bounds": ["synap.notes/Dated@1"],
  "query": {
    "projection": "synap.notes/by_date",
    "datePrefix": true
  },
  "create": {
    "schema": "synap.notes/note@1",
    "fields": ["title", "body", "date"]
  },
  "layouts": {
    "compact": {
      "type": "column",
      "children": [
        {"type": "calendar"},
        {"type": "divider"},
        {
          "type": "noteList",
          "title": {"bind": "item.title"},
          "subtitle": {"bind": "item.body"}
        }
      ]
    },
    "expanded": {
      "type": "split",
      "children": [
        {"type": "calendar"},
        {
          "type": "column",
          "children": [
            {"type": "heading", "level": "small", "text": {"bind": "state.selectedDate"}},
            {
              "type": "noteList",
              "title": {"bind": "item.title"},
              "subtitle": {"bind": "item.body"}
            }
          ]
        }
      ]
    }
  }
}
```

日历和列表通过 **页面选中日期** 联动。选中日期后，`calendar` 更新 `state.selectedDate` 并重新查询。`datePrefix: true` 让宿主把所选日期作为索引键的第一项传给投影。这里的 `by_date` 按「日期、标题」排列，因此能准确取出当天的记录。

打开「按日回看」并选中上一步记下的日期，应看到那篇笔记。再选另一天，点 **新建**，表单的日期应自动填成新选中的那一天。保存后切回原日期，两天的列表应各自显示对应记录。

## 待办清单

待办需要同时声明**如何读取勾选状态**和**勾选时调用哪个方法**。将下面的内容保存为 `example.ui.tasks.synap`。它和内置的 To do 共享任务。

```json
{
  "api": 1,
  "kind": "ui",
  "id": "example.ui.tasks",
  "name": "待办清单",
  "version": "1.0.0",
  "icon": "checklist",
  "dependencies": ["synap.notes"],
  "bounds": ["std/Checkable@1"],
  "query": {
    "projection": "synap.notes/tasks"
  },
  "create": {
    "schema": "synap.notes/task@1",
    "fields": ["title"]
  },
  "layouts": {
    "compact": {
      "type": "todoList",
      "title": {"bind": "item.title"},
      "checked": {"bind": "item.done"},
      "toggle": {
        "trait": "std/Checkable@1",
        "method": "set_done",
        "argument": "done"
      }
    },
    "expanded": {
      "type": "todoList",
      "title": {"bind": "item.title"},
      "checked": {"bind": "item.done"},
      "toggle": {
        "trait": "std/Checkable@1",
        "method": "set_done",
        "argument": "done"
      }
    }
  }
}
```

新建「归还图书」后，任务默认未完成。点复选框时，宿主根据行内的实体引用找到任务，调用 `std/Checkable@1` 的 `set_done`，参数为 `{"done": true}`。取消勾选时传入 `false`。保存后列表按投影顺序重新排列。点标题可以编辑任务名称。

打开内置的 **To do**，检查任务名称与勾选状态是否一致。

## 文件格式

一个 `.synap` 文件包含一个 UTF-8 JSON 对象，支持 UTF-8 BOM，文件大小上限为 **1 MiB**。使用标准 JSON 双引号，去掉注释和末尾多余的逗号。字段名、组件名和绑定路径区分大小写。

| 顶层字段 | 类型 | 填写规则 |
| --- | --- | --- |
| `api` | 数字 | 必填。当前填 `1`，表示宿主协议版本 |
| `kind` | 字符串 | 必填。前端插件填 `"ui"`，数据库插件另用 `"database"` |
| `id` | 字符串 | 必填。2–512 个字符，以英文字母或数字开头，其余可用英文字母、数字、点、下划线和连字符 |
| `name` | 字符串 | 必填。1–512 个字符，须含非空白内容。看板入口和页面标题都用它 |
| `version` | 字符串 | 必填。三段数字，如 `"1.2.0"`，长度上限 512 个字符 |
| `icon` | 字符串 | 必填。用 `notes`、`calendar` 或 `checklist`。其他有效名称回退为笔记图标 |
| `dependencies` | 字符串数组 | 必填。填所需数据库插件的 ID，如 `["synap.notes"]`。无依赖时填 `[]` |
| `bounds` | 字符串数组 | 必填。每项包含命名空间、能力名和从 1 开始的主版本，如 `std/Titled@1`。可填 `[]` |
| `query` | 对象 | 必填。`projection` 为公共投影全名，运行时限 256 个 UTF-8 字节。`datePrefix` 为可选布尔值，默认 `false` |
| `create` | 对象 | 可选。设置时同时提供 `schema` 和 `fields`，宿主会提供「新建」入口 |
| `layouts` | 对象 | 必填。`compact` 和 `expanded` 各放一个根组件对象 |

`icon`、`create.schema` 以及 `toggle` 的三个字段都要求 1–512 个字符，并且要包含非空白内容。`dependencies` 和 `bounds` 中的每一项都要填非空字符串。

**为自己的插件选择独立的 ID。** 例如，名为 Acme 的团队可以用 `acme.ui.reading` 表示读书笔记视图。前缀 `synap.ui.` 留给内置视图。复制内置文件时先修改 `id` 和 `name`，否则同 ID 导入会走更新流程。使用同一份数据时，保留原来的数据库插件 ID、投影名和 Schema 名。

`api`、`version` 和 `std/Checkable@1` 中的 `@1` 分别表示宿主协议版本、你发布的插件版本、数据能力的主版本。只改布局时，通常只需更新 `version`。

## 布局与组件

宿主按**页面可用宽度**选择布局。小于 600 逻辑像素时使用 `compact`，从 600 起使用 `expanded`。旋转和分屏都可能触发布局切换。两棵树共用一份查询和页面状态，合计最多 **256 个组件节点**，每棵树最多 **16 层**，根节点算第 1 层。

每个节点都要有 `type`。下表列出了 v1 支持的全部节点和各自允许的属性。Android 宿主将它们映射到应用的 Material Design 3 Expressive 界面。明暗主题、强调色、字阶、间距、圆角、动效和触控区域由宿主统一处理。节点中加入 `color`、`fontSize`、`padding` 等自定义属性会导致导入失败。

| `type` | 可用属性 | 布局和交互 |
| --- | --- | --- |
| `column` | `children` | 必须传组件数组。纵向排列，列表等可伸展内容分配剩余高度 |
| `row` | `children` | 必须传组件数组。始终横向等分宽度，顶部对齐 |
| `split` | `children` | 必须恰好有两个子组件。窄窗口上下排列，宽窗口左右等分 |
| `card` | `child` | 包裹一个组件。卡片内有多项时，用一个 `column` 作为 `child` |
| `divider` | 无 | 水平分隔线 |
| `heading` | `text`、`level` | `large` 为大标题，`small` 为小标题，默认 `small` |
| `text` | `text` | 显示纯文本 |
| `button` | `text`、`size`、`action` | `size` 可用 `large` 或默认的 `medium`。`action` 必填，支持 `refresh` 和 `create` |
| `noteList` | `title`、`subtitle` | 每条记录一行，主标题最多两行，副标题最多三行。带有效实体引用时可点开 |
| `todoList` | `title`、`subtitle`、`checked`、`toggle` | 在列表行左侧显示复选框。`toggle` 必须提供 `trait`、`method` 和 `argument`，分别指定能力、写方法和布尔参数名 |
| `calendar` | 无 | 选择本地日期，可选范围为 1900-01-01 至 2200-12-31 |
| `chips` | `items` | 必须传字符串数组。全页单选，再点可取消，选中值写入 `state.filter` |

实际排版时，先安排主要操作，再决定是否添加辅助控件。

- 标题栏已显示插件名并提供刷新。声明 `create` 且依赖齐全时，页面右下角会显示「新建」按钮。需要额外的新建入口时，可以使用 `{"type": "button", "text": "写笔记", "action": "create"}`，并保留顶层 `create`。
- 列表自行滚动。窄窗口可以把日历或简短的分组标题放在列表上方，避免堆叠固定内容挤占列表高度。纯文本和卡片组成的普通纵向页面由宿主提供滚动。
- 窗口变窄时，用户仍应能完成同一项任务。使用 `split` 时让左右两栏服务于同一件事，例如左侧选日期、右侧读笔记。两栏都放列表时，它们会共用查询结果。

## 数据绑定

`text`、`title`、`subtitle` 和 `checked` 可以填写固定值或形如 `{"bind": "item.title"}` 的单键对象。文字用字符串，勾选状态用布尔值。下面是投影返回的**一行数据示意**，用于说明绑定路径，写插件时由宿主提供。

```json
{
  "id": {"$ref": "01941bd3-0e98-7d8f-8cf3-f13b3cb7d704"},
  "title": "车站附近的书店",
  "body": "二楼靠窗有一排旅行书。",
  "date": "2026-12-10"
}
```

| 绑定路径 | 作用域 | 结果 |
| --- | --- | --- |
| `item.title` | 列表行 | 这一行显示「车站附近的书店」 |
| `item.body` | 列表行 | 这一行显示正文 |
| `item.date` | 列表行 | 这条记录保存的日期 |
| `item.done` | 待办行 | 使用任务投影时，只有布尔值 `true` 显示为已勾选 |
| `state.selectedDate` | 整页 | 页面当前选中的本地日期，格式为 `YYYY-MM-DD`，初始值为打开页面当天 |
| `state.filter` | 整页 | 当前选中的标签文字，初始和取消后为空 |

宿主把每行的 `value` 作为 `item`，可在列表的 `title`、`subtitle`、`checked` 中读取。对象可以逐层取值，如 `item.author.name`。若投影返回单个标量，则读 `item.value`。路径的每一段只接受英文字母、数字和下划线。绑定只读取字段，表达式、字符串插值和数组下标均未开放。

普通标题、按钮等位于列表行之外，只能读取页面状态或显示固定文字。缺失的文本值显示为空，列表主标题为空时显示「未命名」，副标题为空时隐藏。

例如，把下面的两个节点放入 `column.children`，就可以在页面上显示刚选中的标签。这个片段只演示页面状态。

```json
[
  {"type": "chips", "items": ["待读", "已读"]},
  {"type": "text", "text": {"bind": "state.filter"}}
]
```

**选择标签只改变显示状态。** v1 查询只支持可选的日期前缀，`state.filter` 不参与查询。要固定显示某一类记录，可请数据库插件提供对应的公共投影。

## 新建与编辑

**新建记录**时，宿主将 `create.fields` 中的字段作为具名参数传给 `create.schema`。`fields` 必须是非空数组，只允许 `title`、`body`、`date`，每项最多出现一次。表单按标题、正文、日期的顺序显示所选字段。字段集合应匹配构造器所需的全部参数。

| 内置 Schema | `fields` | 初始值 |
| --- | --- | --- |
| `synap.notes/note@1` | `["title", "body", "date"]` | 标题和正文为空，日期取 `state.selectedDate` |
| `synap.notes/task@1` | `["title"]` | 标题为空，数据库将 `done` 初始化为 `false` |

**编辑已有记录**时，宿主从当前行的 `id` 读取实体引用，获取最新的记录，再根据实际具备的 Trait 生成表单。即使列表只展示标题和日期，编辑器也可以显示正文。

| 编辑字段 | 读取的能力和字段 | 保存时调用的方法 |
| --- | --- | --- |
| 标题 | `std/Titled@1` 的 `title` | `set_title(title)` |
| 正文 | `std/HasText@1` 的 `body` | `set_body(body)` |
| 日期 | `synap.notes/Dated@1` 的 `date` | `set_date(date)` |

行内 `id` 必须是仅含 `$ref` 的对象，其值为实体 UUID 字符串。宿主自动读取这个字段。普通字符串 ID 无法启用点按和勾选。

**只读列表**需要同时处理新建和编辑。省略顶层 `create`，移除布局中用于新建的按钮，再用 `noteList` 展示不带实体引用的投影。仅省略 `create` 时，带引用的记录仍可点开编辑。

一次编辑中的多项修改会一起提交。若记录已删除、存在冲突或在编辑期间被改过，宿主会拒绝写入。保存失败时表单保留输入，可以先记下修改，再刷新并重新打开记录核对。

## 对接数据库插件

如果想把笔记的副标题从正文改为日期，只要改 UI 文件里的绑定。要做一个按作者排序的读书清单，就需要能返回作者字段并按作者排列的投影。先检查现有投影，再决定是否需要新的数据库插件。

Synap 初始化时会在缺少 `synap.notes` 的库中安装随包定义。它提供以下三种公共投影。

| `query.projection` | 收录条件 | 索引键顺序 | 可绑定的行字段 |
| --- | --- | --- | --- |
| `synap.notes/all` | 有正文能力 `std/HasText@1` | 日期、标题 | `id`、`title`、`body`、`date` |
| `synap.notes/by_date` | 有日期能力 `synap.notes/Dated@1` | 日期、标题 | `id`、`title`、`body`、`date` |
| `synap.notes/tasks` | 可勾选 `std/Checkable@1` | 完成状态、标题 | `id`、`title`、`done` |

例如，一条有正文但没有日期能力的记录会出现在 `all` 中，日期为空。它不会进入 `by_date`。当前客户端只校验 `bounds` 的格式，决定列表有哪些行的是投影。打开页面时，宿主按 `dependencies` 检查数据库插件 ID，缺少依赖时会显示提示。

每个页面只有一条查询。宿主每次读取最多 50 行，滚动接近底部时继续加载，也可以点「加载更多」。顺序由投影决定。一次读取结果的大小上限为 1 MiB。自定义投影可提供简短摘要供列表使用，完整正文交给编辑器按实体读取。

### 和数据作者约定什么

如果要展示一组新的记录，先请数据库插件作者提供以下信息。拿到一行真实的投影样例，就能先完成列表绑定，再逐项接入写入操作。

| 需要确认 | 以待办为例 |
| --- | --- |
| 数据库插件 ID 和已验证的版本 | `synap.notes`，随包版本 `1.0.0` |
| 投影全名、筛选条件和排序键 | `synap.notes/tasks`，可勾选的记录，按完成状态和标题排列 |
| 每行返回哪些字段，哪些可能缺失 | `id` 为实体引用，`title` 为字符串，可为空，`done` 为布尔值 |
| 新建时需要哪些参数 | `synap.notes/task@1` 只接收 `title`，初始状态由数据库设置 |
| 哪些操作可写，方法接收什么参数 | `std/Titled@1` 提供标题编辑，`std/Checkable@1` 的 `set_done` 接收布尔参数 `done` |

自定义投影里的文字可以直接绑定到列表。需要按日查询时，请让投影索引键的第一项为升序的本地日期文本 `YYYY-MM-DD`。只在返回值里添加 `date` 字段无法实现按日查询。

如果记录还需要金额输入、附件上传或其他专用编辑控件，先核对[布局与组件](#布局与组件)和[新建与编辑](#新建与编辑)的范围。v1 的 UI 文件只声明预设组件与操作，无法注入 Dart、HTML、Lua 脚本或直接调用平台 API。超出这些范围的交互需要宿主扩展协议。数据库作者变更投影或能力时，请一起更新字段样例、主版本和迁移说明，并用旧记录验证新版视图。

## 常见问题

| 现象 | 检查方法 |
| --- | --- |
| 导入时报「UI 节点必须是对象」 | 检查 `compact` 和 `expanded` 是否都有根节点。多个同级节点用 `column.children` 包起来，`card` 用单个 `child` |
| 提示「不支持的组件」或「不支持属性」 | 对照组件表检查拼写和大小写。移除节点中的自定义样式、额外属性，例如 `chips` 只接收 `items` |
| 导入时出现「更新插件？」 | 当前设备上已有相同的 UI 插件 ID。希望两个入口并存时，取消导入，换一个新 ID |
| 导入成功，看板却找不到入口 | 在 **设置 → 插件管理 → UI 插件** 检查开关。同 ID 更新会保留原来的停用状态 |
| 页面提示「请先导入数据插件」 | 核对 `dependencies` 中的 ID，导入对应数据库插件后重开页面 |
| 提示投影未知 | 导入只校验声明格式。核对已安装数据库插件提供的投影全名和版本，确认 `query.projection` 指向可用投影 |
| 每行显示「未命名」或没有副标题 | 对照投影的行样例检查 `item` 路径和字段是否为空。行外的标题用固定文本或 `state` |
| 列表有内容却点不开，复选框呈灰色 | 确认每行都返回 `id`，且值为只含 `$ref` 的实体引用。正在提交时操作也会暂时禁用 |
| 日历换日后列表没有变化 | 检查 `datePrefix` 是否为布尔值 `true`，以及投影键首项是否为日期。若更改了记录日期，请切到新日期查看 |
| 点「新建」后无法保存 | 核对 `create.schema` 的完整名称和主版本，逐项比对 `fields` 与构造参数。内置笔记需要传齐标题、正文和日期 |

## 发布与更新

1. **检查两套布局。** 在可用宽度低于 600 和至少 600 逻辑像素的窗口各打开一次。试用长标题、空列表和多页数据，确认主要操作可达，深浅色下信息层级清楚。
2. **核对数据。** 按插件提供的操作新建、编辑或勾选一条记录。关闭并重新打开 Synap，在另一个使用相同数据的视图中核对结果。
3. **分享文件。** 在 **设置 → 插件管理** 中点插件右侧的分享按钮。系统会分享名为 `<id>.synap` 的插件定义。用户的笔记、待办和其他插件不会随 UI 文件打包。使用自定义数据库插件时，单独提供对应文件、兼容版本和安装顺序，建议先导入数据库插件。
4. **验证收件人的体验。** 在另一份测试环境中导入分享出的文件，确认看板入口、依赖和读写功能。再用同一 ID 导入新版，验证旧记录可用、启用状态正确。

更新时保留 `id`，递增 `version`。当前宿主在用户确认后按 ID 替换定义，同版本和低版本也能覆盖。UI 定义和启用状态保存在本机，停用只隐藏看板入口，记录仍可由其他视图读取。

### 随包示例

可直接对照应用实际加载的文件。基于它们制作新插件时，记得先换成自己的 UI 插件 ID。

- [Note List](../assets/plugins/notes.synap) 用标题和正文展示笔记。
- [日历](../assets/plugins/calendar.synap) 展示窄屏纵排与宽屏分栏。
- [To do](../assets/plugins/todo.synap) 展示复选框和写入方法。
- [笔记与待办数据](../assets/plugins/notes-database.synap) 定义以上三个视图使用的投影、记录结构和日期能力。

## 附录

<details>
<summary>数据库插件的打包与兼容规则</summary>

数据库类 `.synap` 在 `source` 字段内携带完整 Lua 源码，宿主校验清单 ID 与 Lua `plugin` ID 一致后交给 Rust 草稿安装流程。插件定义与实体保存在同一个卷中。名称和版本按 Rust 定义指纹关联保存，安装失败时继续展示当前已安装修订的清单。分享时读取 Rust 当前定义并携带对应清单。导出后的 Lua 源码格式和注释可能与原文件有差异。

数据插件的定义可能被已有实体依赖，当前管理页提供导入与分享。数据库内已经安装的数据插件也可以从注册表导出，标准库随应用发行。

旧版数据库插件缺少分发清单时，内置定义匹配其随包清单，其他既有定义使用 ID 作为名称、`0.0.0` 作为迁移版本。导入带完整清单的 `.synap` 后使用作者声明的名称和版本。

数据库插件的最小包结构如下，`source` 中的 Lua 可继续声明 Trait、Schema、Component、Impl 和 Projection。

```json
{
  "api": 1,
  "kind": "database",
  "id": "example.notes",
  "name": "我的笔记数据",
  "version": "1.0.0",
  "source": "plugin \"example.notes\" { api = 1 }\n"
}
```

</details>

<details>
<summary>Flutter 宿主与 Rust 引擎如何通信</summary>

以下接口供宿主维护者联调。UI 插件使用上文的声明字段，宿主负责构造这些请求。

`SynapBackend` 是 Flutter 的替换边界。当前 `NativeSynapBackend` 在独立 worker isolate 上串行调用 JSON C ABI，Rust Engine 固定在拥有它的线程。引擎使用 redb 持久化卷，Lua 插件安装、构造、Trait 调用和投影读取均进入现有 Rust 实现。

| op | 主要输入 | 返回 |
| --- | --- | --- |
| open | path | ok |
| catalog | 无 | 运行时目录 |
| data_sources | 无 | 已安装数据插件的 id、revision 与可导入 Lua 定义 |
| validate_data | source | 插件 id、api、revision |
| plugin | source、install | 草稿安装报告 |
| read | queries | snapshot、results，每个结果含 rows、next |
| get | id | 当前实体、traits、heads、history、deleted |
| construct | schema、args | id |
| call | id、trait、method、args | ok |
| edit | id、expected_history、changes | 草稿批次原子应用结果 |
| close | 无 | ok |

所有响应为 `{"result":...}` 或 `{"error":"原因"}`，FFI 分配的响应由调用者释放。业务数据使用运行时 CanonicalValue JSON 编码，保留 `$ref` 等标签。Flutter 通过 Trait 访问实体能力。`edit.expected_history` 传入编辑开始时 `get.history` 的原值，Rust 在提交前核对版本，过期时返回错误供用户重新打开。本进程写入成功后宿主通知页面重新读取投影。分页时原样传递 `next` 游标。

导入时，Android 使用通用 MIME 类型选择文件，并按内容校验，以兼容文件提供器重命名缓存副本的行为。UI 描述由 Flutter 在本地解析。其他平台可复用语义组件与数据契约，原生渲染和构建需分别适配。

- [清单校验](../lib/plugins/plugin_manifest.dart) 和 [UI 协议解析](../lib/plugins/ui_plugin.dart)
- [布局渲染与交互](../lib/plugins/plugin_page.dart) 和 [插件管理](../lib/screens/settings/plugin_settings_page.dart)
- [插件加载与持久化](../lib/plugins/plugin_controller.dart)、[Flutter 数据接口](../lib/backend/synap_backend.dart) 和 [Rust 桥接](../../crates/synap-app-bridge/src/lib.rs)

控件与构建接口参考 [Flutter CalendarDatePicker](https://api.flutter.dev/flutter/material/CalendarDatePicker-class.html)、[Flutter ListTile](https://api.flutter.dev/flutter/material/ListTile-class.html)、[Material Design 按钮规格](https://m3.material.io/components/buttons/specs)、[Dart build hooks](https://dart.dev/tools/hooks)。

</details>
