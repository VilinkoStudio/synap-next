# Synap Windows

Windows x64 本地客户端，使用 .NET 10、原生 WinUI 3 和嵌入式 Rust 内核。采用非打包模式，随应用携带 Windows App SDK 运行时。最低系统版本为 Windows 10 2004（19041）。

## 开发

在 Windows 上安装支持 .NET 10 的 SDK、Visual Studio 的 WinUI 应用开发工具、MSVC C++ 工具链、Windows SDK 和 Rust stable x86_64-pc-windows-msvc。确保 Visual Studio 进程能在 PATH 中找到 cargo。

打开 [Synap.sln](Synap.sln)，选择 Synap.Desktop 为启动项目，按 F5。也可在仓库根目录运行以下命令。

```powershell
dotnet build client-windows/Synap.sln
dotnet run --project client-windows/Synap.Desktop --no-build
dotnet test client-windows/Synap.sln
pwsh -File client-windows/Synap.Tests/WindowSmoke.ps1
```

Synap.Client 的 MSBuild 目标自动构建 crates/synap-native 并复制 synap_native.dll。修改 Rust 或依赖后请重新生成客户端。调试时可以在 Visual Studio 中使用 XAML 热重载，修改原生库后需要重启应用。

## Windows 预览版安装包

打开 GitHub Actions 的 `ci` 运行记录，在 Artifacts 中下载 `Synap-WinUI-…-Setup.exe`。文件名包含客户端版本和实际构建的 Git 提交短哈希。PR 构建使用 GitHub 临时合并提交。产物保留 14 天，运行摘要列出 SHA256。预览版未签名，Windows 可能提示未知发布者，请只使用可信构建。

安装向导支持中文和英文，默认安装到 `%LOCALAPPDATA%\Programs\Synap Preview`，添加开始菜单入口，可选桌面快捷方式。关闭应用后运行新版安装包即可覆盖安装。卸载会保留资料库。也可下载 `…-Portable.zip`，完整解压到新目录后运行 `Synap.exe`。两种方式共用下文的默认资料库，测试前请备份，不要同时打开同一份库。

涉及 Windows 代码和相关 Rust 模块的 PR 会自动构建。工作流进入默认分支后，也可在 `Actions → ci → Run workflow` 选择包含这套配置的分支手动运行。带有该工作流的 `feat/windows-app-ui` 分支推送会触发预览构建。现有 Flutter Windows 正式发布流程保持不变。

本地打包使用 PowerShell 7.3 以上和 Inno Setup 6.7.4。脚本会下载并校验简体中文语言文件。在仓库根目录运行以下命令，输出位于 `target/windows-preview/`。

```powershell
pwsh -File client-windows/packaging/Build-Preview.ps1
# 仅生成 ZIP 时可省略 Inno Setup
pwsh -File client-windows/packaging/Build-Preview.ps1 -PortableOnly
```

## 本地数据

默认资料库位于 `%LOCALAPPDATA%\Synap\Windows\Vaults\Default`。首次打开时由 synap-engine 创建。窗口和主题偏好位于 `%LOCALAPPDATA%\Synap\Windows\window.json`。当前只支持普通本地库，不提供外部密钥解锁流程。不要同时让其他客户端或 synap-node 占用同一个资料库。

设置环境变量 `SYNAP_WINDOWS_PROFILE` 可替换整个 Windows 用户配置目录。单独指定 `SYNAP_WINDOWS_VAULT` 时，该路径优先于配置目录中的默认库。自动化测试使用临时目录。WindowSmoke.ps1 在交互式桌面启动 Debug 客户端，验证启动摘要、状态、插件和类型目录、导航、搜索、保存和重启。

## 验证 Rust 连接

1. 启动后，工作区标题下方显示 Rust 返回的库名、内核版本、插件数与数据类型数。
2. 进入「设置 → 本地资料库」。首次启动会创建库，已有库会直接打开。展开「资料库状态」可查看密钥托管方式、加载问题数和当前根哈希。展开「插件与定义」可查看插件版本哈希、类型标识、所属插件和实体数。
3. 创建一条笔记，再进入设置查看新的根哈希。关闭应用并重新启动，确认笔记仍可读取。未发生其他写入时，根哈希应与保存后相同。

原生函数声明见 [synap_native.h](../crates/synap-native/synap_native.h)。`synap_engine_version` 和 `synap_preview` 可在打开资料库之前调用。打开会话后，`synap_request` 支持 `status`、`catalog`、`view`、`read`、`get`、`create`、`call`、`delete` 和 `search`。退出窗口时通过 `SafeHandle` 释放资料库会话。

## 界面与数据

- Ctrl+N 在普通工作区写入 std/record@1，在待办页写入 synap.workspace/todo@1。点击列表项会按实体 ID 读取全文。可编辑普通记录和工作区笔记的正文、独立待办的标题。其他类型只显示详情。
- 待办页只列出未完成项。勾选后可在「最近」或「今日」取消完成。编辑弹窗内的删除操作需要二次确认，取消确认会保留输入。确认删除会调用内核的逻辑删除接口，客户端目前没有回收站。
- Ctrl+K 搜索全库，Esc 清空搜索，Alt+左箭头返回。
- 导航来自 synap.workspace/pages。按本地自然日读取今日，列表最多显示首批 100 项，搜索最多显示 50 项。
- 「设置 → 插件管理 → 导航页面」从内核目录选择插件投影，通过 synap.workspace/all_pages 查找已有入口，创建 page@2 或调用 set_listed 隐藏及恢复。插件页的 Ctrl+N 使用投影所属插件的 Schema 构造表单。
- 打开库后先用 synap_watch 订阅当前会话的 MainWatcher，再读取页面。后台线程通过 synap_wait 等待主根变化，按原页面和搜索条件刷新结果与资料库状态。连续提交可合并成一次刷新。退出时 synap_cancel_watch 唤醒等待者，再释放订阅和会话。
- 「设置 → 插件管理」支持按 ID 搜索、按定义筛选、查看和导出源码、粘贴或导入单文件 Lua 插件。`.lua` 和 `.synap` 均为 UTF-8 源码。跨设备同步尚未接入。
- `plugin_source` 读取源码，`stage_plugin` 在当前会话的独立草稿中校验。确认时 `finish_plugin` 使用预览中的草稿 ID 和根哈希提交，主库变化时要求重新预览。取消或正常关闭会话会丢弃待确认草稿。专项验证可运行 `dotnet test client-windows/Synap.Tests --filter FullyQualifiedName~PluginTests`。

## 内置文档和列表视图

选择「文档」可离线阅读[使用指南](Synap.Desktop/Guide/Usage.md)、[插件开发](Synap.Desktop/Guide/Plugins.md)和[控件与布局](Synap.Desktop/Guide/Controls.md)。这些 Markdown 文件作为程序集资源嵌入。一级标题为分类，二级标题为章节，三级标题为小节，行内代码和围栏代码块由 WinUI 控件显示。文档页顶部搜索限定在手册内。

「插件开发 → 待办视图示例」通过 `synap_preview` 在内存中用标准库校验 Lua，预览只操作样例值。工作区通过 `catalog` 选择 row 密度的 root、title 和 trail 视图，按 ID 和修订读取 `view`。有实体引用的行可通过 `get_many` 批量获取能力，通过 `schema` 读取新建表单。支持的声明和限制见「控件与布局 → Windows 支持范围」。示例安装方法见「插件开发 → 在 Windows 试用」。

「控件与布局」中的每个 Lua 表达式由 ControlSample 包装为独立视图并交给 Rust 解析。修改手册示例时，请同时检查 SampleVisuals 中的数据字段。手册用模拟数据演示交互，工作区通过 ViewActions 和 NestedViews 读写实际记录。样式下拉框会同步更新可复制的源代码。密度和槽位示意图由 SlotPreview 提供。

内容更新后，从仓库根目录运行 `cargo test --locked -p synap-native --test guide` 校验手册中的完整 Lua 文件和控件表达式。重新构建 Debug 客户端后，运行 `./client-windows/Synap.Tests/WindowSmoke.ps1` 检查搜索、预览和测试库中的待办与笔记视图。

## 模块

- Synap.Desktop 使用 AppWindow 和 SetTitleBar 管理系统标题栏。NavigationView 负责响应式导航，Frame 管理工作区与设置页的过渡、返回栈。
- Synap.Client 提供资料库会话、工作区状态、查询模型与原生句柄封装。
- crates/synap-native 用 C ABI 包装 synap-engine 和 synap-surface。Rust 拥有会话和 UTF-8 返回缓冲区，.NET 使用 SafeHandle 管理会话，并在解析后调用 synap_free 释放缓冲区。
