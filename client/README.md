# synap-client：单包多端

一个 Flutter 包，两种装配（`docs/007` §一、`docs/002` §二）：

| 构建 | 后端 | Rust | 说明 |
|---|---|---|---|
| `flutter build web --release` | `HttpBackend` 常驻远端 | 不编，无 wasm 后端 | 纯 Dart（`backend_factory.dart` 条件导出，Web 的 Dart 图里没有 FRB）；`synap-node` 托管 `build/web`（`docs/008` §二） |
| `android / ios / linux / macos / windows` | 默认 `FfiBackend` 本地内核 | `hook/build.dart` 随构建编 `synap-bridge` | 设置页可切远端节点（手机省空间模式，`docs/007` §一）；首次启动在应用目录建 `synap-vault` |

## 目录

```
client/
  lib/main.dart                    # 统一入口：接线 + SynapAppShell + 设置
  lib/backend/
    synap_backend.dart             # 窄腰抽象（007 §一 6 类）
    http_backend.dart              # 远端实现：HTTP read + WS watch（web/升级，
                                   #   dart:html → web_socket_channel）
    ffi_backend.dart               # 本地实现：转调 bridge_generated
    live_session.dart              # 连接、切库和元数据
    workspace_controller.dart      # 页面目录、当前页、详情栈和工作区操作
    workspace_pages.dart           # 页面来源、前缀与本地日窗口
    backend_factory{,_io,_web}.dart # 条件装配 + initBundledBackend
  lib/store/range_store.dart       # 通用行窗口（web WindowController 升级）
  lib/views/view.dart              # View 契约（007 §二.2）
  lib/views/generic_trait_view.dart # 通用 Trait 视图（web fallback_view 转正，011）
  lib/views/create_form.dart       # 按 construct.args 的新建表单
  lib/views/lab_pages.dart         # 查询/订阅/目录检查器（调试入口）
  lib/shell/                       # 应用壳、页面导航、录入、连接页/检查器/终端
  lib/bridge_generated/            # FRB 产物（`just gen-client` 再生）
  hook/build.dart                  # 原生端随构建编 ../crates/synap-bridge
```

`app/lib/src/rust/` 的旧 codegen 输出（`greet` demo）没搬：已被
`bridge_generated/` 取代。`app/` 已删除（内容全部并入本包）。`web/`
暂留：`web/lab/sources/` 还有未落地的实验，先等它搬走再删；删时同步改
007/008/011 里指向 `web/` 的路径。

## 导航

桌面、手机和浏览器共用一份页面目录。**视图**按规则看资料，**情景**可以接收新记录，**资料**直接打开一条普通记录。折叠分组不改资料。右键、长按或点行尾菜单可以改入口名和图标、在组内调整顺序或从侧栏移除。也可以拖动行尾手柄排序。隐藏的入口仍可搜索、打开或恢复。

点工作区名称可以切换或管理工作区。第一次用「新建情景」，之后点「情景」旁的加号。还有可添加的视图时，「视图」旁才显示加号。打开资料后可在详情里将它添加到侧栏。展开「隐藏的页面」即可逐条恢复。设备和中继在「设置 → 同步」里管理。

内置视图可以隐藏和恢复。删除自己建的视图或资料入口会保留原记录；删除情景会移除指向它的所有入口，包括已隐藏的入口，情景里的记录仍在。要把一篇笔记从当前情景拿掉，请在标题旁的「…」里选「移出情景」。选「删除笔记」则会从所有情景、时间线和侧栏移除该笔记。

壳自己画目录，页面内容才递归匹配视图。打开记录走详情栈，与当前选中的页面是两件事。

`synap.workspace/pages` 只含列出的页，按 `position` 排列；`all_pages` 是同一行形状的全部页面，`id` 都是引用，都不带分组标签。草稿预览读 `all_pages`，未列出的页也能打开。情景要出现在导航里，就登记成实体页，不另走一套目录。Linux 的 GTK3 标题栏、macOS 工具栏和 Windows 标题栏仍可打开搜索；搜的是记录，不是第二套页面目录。Web 把当前页面和打开的记录写进地址栏，支持刷新、前进和后退。

新库默认列出「最近」「今日」「待办」。「待处理」会写进库，默认不列出。「最近」读 `sys/timeline` 的最新头，后来的修改会把这条记录排到前面。「今日」仍是这条投影：页面标记 `window = today`，读取在翻页窗口旁边带半开键区间。本地日是当天 0 点含、次日 0 点不含；时间流的第一个键是 `-at_ms`，所以区间写成 `[1 - endLocalMs, 1 - startLocalMs)`。旧库把已有页面升到 `synap.workspace/page@2`，保留用户改过的入口和原 ID。升级时为已有情景一次性登记实体页，不复制成员。预设调整和冲突处理见 [007 页面导航](../docs/007-synap-app.md#4-页面导航)。

「记一条」或终端回车默认按原文保存。情景首页默认记入该情景，其他页面和下钻详情默认只记入资料库。可在保存前点归属临时改一次；保存失败可按原选择重试。即使在「决策」页签记下普通文字，它也只是一条记录。要创建决策、待办或关联资料，选「更多创建」。未发送的输入按页和下钻目标保留。

## 项目情景

项目流来自仓库里的 [`evals/plugins/mem.lua`](../evals/plugins/mem.lua) 和 [`evals/plugins/project.lua`](../evals/plugins/project.lua)。先装 `mem`，再装 `project`。客户端可在「设置 → 插件与定义」里「从文件安装」；对着已启动的节点，也可以用 [010](../docs/010-plugin-quickstart.md) 里的 `synap-node plugin --install --file`。把这两个文件放进库目录的 `plugins/` 后重新开库，节点会按收件箱装上。

装好后创建 `project/space@1`，参数是 `title` 和 `subject`，例如 `synap-node create --schema project/space@1 --args '{"title":"项目","subject":"alpha"}'`。要出现在导航里，再登记一条指向该实体的 `synap.workspace/page@2` 页面，写法见 [007 页面导航](../docs/007-synap-app.md#4-页面导航)。工作区「新建情景」创建的是 `std/context@1`，打开后是普通情景页。

打开项目页后，页签为「记录」「未解决」「决策」。同主题的记忆和手工加入的成员出现在「记录」里。未完成的待办、摩擦，以及挂在这些记录上的未完成勾选，出现在「未解决」。行下直接显示挂载，可在行上勾选完成。读 `project/feed` 时，前缀用该情景的引用。

## 构建

```bash
# Web 薄客户端（纯 Dart），由 synap-node serve --web-dir build/web 托管，默认连托管它的节点
flutter build web --release --no-web-resources-cdn
# 网页和节点不在同一个地址时，写明节点
flutter build web --release --dart-define=SYNAP_NODE_URL=https://node.example.com

# 桌面 / 手机（含后端）
flutter build linux --release        # / windows / macos / ipa
flutter build apk --release --split-per-abi    # 每种架构一个包，和发布一致
flutter run -d linux --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790

# FRB 再生（读 app/flutter_rust_bridge.yaml 同源配置）
just gen-client
```

`hook/build.dart` 的 native-assets 钩子在 Web 构建不执行（Web 不支持
native assets），Web 产物天然无 Rust。`SYNAP_NODE_URL` 也可在设置页里改。

## 现状与缺口

- Web + 远端节点：全链路可用（浏览 / 新建 / 详情 / 标准动作 / 检查器）。
- io 本地模式：`open/status/rows/read/get/create/call/metadata/plugin/draft/
  watch` 全通——`synap-bridge` 是 HTTP 路由表的 1:1 镜像（对照表见
  `crates/synap-bridge/src/api.rs` 头注释），进出同 JSON 字节，错误码共用
  `synap_surface::error_code`。

## 同步

都在「设置 → 同步」里，属于当前打开的本地库。

**加一台设备。** 在已有资料库的设备上选「添加设备」，把生成的邀请发到另一台；另一台选
「加入别处的资料库」，粘贴邀请。两边数字一样就各点一次确认。两台要在同一个局域网里。
新副本单独放一个目录，不会动当前打开的库。之后两边各自写，碰面时自动补齐，不用按同步。
整份资料库都会过去，包括库内的模型服务配置和聊天记录；目前还不能把设备移出。

**中继（可选）。** 设备总是碰不上面时，让一台一直开着的 `synap-relay` 代为转交密文。填它的
地址，例如 `wss://relay.example.com`；只写主机名会补成 `ws://`，此时 API Key 以明文经过网络。
地址和启停状态只存在本机，API Key 交给系统密钥库。移除中继不会删除它上面已有的数据。
同一个中继存储空间只给一份资料库用。中继只交换密文，不能让新设备加入：先按上面的办法加入，
或者恢复完整备份，再连同一个中继。

**出了问题。** 页面会说是哪台、能做什么。「复制诊断信息」只含状态、时间和缩短的标识，不含
名称、地址、密钥和资料内容。

远端 HTTP 模式不在客户端复制库，由 `synap-node serve --relay` 管理同步；节点的 HTTP 地址
不是中继地址。

## 本地库保护

新建库默认不启用加密保护，用户可在设置中主动开启。默认沿用 `Embedded` 存储格式，主密钥随库保存，持有完整库文件即可读取。开启后改为 `External`，从库内移除主密钥并交由系统密钥库保管。

设置中的「安全与恢复」支持生成与验证恢复码、系统密钥库保管主密钥、更换恢复码、创建完整加密备份及恢复到新目录。目录输入采用完整路径，备份与恢复目标必须尚不存在。恢复记录随备份目录保存，恢复码应另存到密码管理器或离线记录中。

Linux 需要 `libsecret` 及正在运行的 Secret Service。平台密钥库写入和读回验证成功后才启用保护。系统密钥库丢失时，可在同一页面输入恢复码重新解锁。macOS 使用登录钥匙串，不申请共享访问组。升级前请保存恢复码；如果旧版凭据无法读取，需要重新解锁资料库并重新填写中继密钥。Android 自动备份排除设备密钥库的共享偏好。具体存储格式与兼容性见 `docs/005-synap-store.md` 的库保护与离线恢复章节。

`flutter test test/vault_recovery_test.dart` 使用真实 Rust 引擎和 FFI，平台密钥库由内存替身模拟，覆盖重启、丢失密钥库和恢复记录。平台授权弹窗和钥匙串访问策略需要在目标设备验收。

## 库管理、数据与诊断

在侧栏或手机目录顶部点工作区名称，可以切换本地库和远端节点。在「设置 → 工作区」里创建工作区、打开已有库或添加远端节点。创建时选择尚不存在的目录；打开已有库会先检查配置和卷文件。切换失败会尝试返回原库。

工作区名称、位置和上次选择只存在这台设备上。升级时会接收原来的连接和最近用过的库。从列表移除工作区不会删除本地文件或远端资料。

「AI 模型」显示当前库保存的终端和 Recall 决策模型。终端使用聊天服务的基础地址，决策服务使用完整推理地址。两者分别保存，密钥随库同步和导出。节点启动时指定的决策服务可以覆盖库内配置。

「数据与备份」提供明文目录导出、导入草稿预览、确认应用、丢弃，以及未启用保护库的完整备份和恢复。导出包含当前记录与插件源码，可能包含模型服务凭据。导入会先在草稿中安装目录内的插件，再按草稿定义校验记录。文件错误会丢弃整份导入草稿，错误明细保留在界面。完整备份包括历史与设备身份，目标必须为新目录，复制后验证页数据。受保护库继续使用「安全与恢复」中的恢复码流程。

「库统计」（窄屏为「统计」）显示当前数据库文件的大小，不含备份。连接远端时，大小由节点报告；旧节点未报告时显示「未提供」。这里还展示记录、数据类型、插件、投影等数量。打开时复用会话目录，点「刷新统计」重新计数。性能一栏分别测量读取状态、读取目录和读取一行时间线的客户端耗时，连接远端节点时包含网络往返。

「关于与调试」提供应用版本、内核版本、库配置格式、卷文件大小和加载问题。可复制的诊断报告只包含明确列出的版本、状态和数量字段。目录选择由 `file_selector` 提供，桌面端可打开所在文件夹，iOS 使用路径输入。系统文件访问权限及持久访问能力仍需在各目标设备验收。
