# 019 下载与发布

前三节写给下载的人，从 §4 起写给维护的人。

## 1. 我的设备该选哪个

所有文件在 [Releases](https://github.com/VilinkoStudio/synap-next/releases) 页面，`<版本>` 是 `v0.2.0` 这样的版本号。

<!-- guide:release -->
| 你的设备 | 下载 |
|---|---|
| **Android 手机和平板，先选这个**（64 位 ARM，也写作 arm64、aarch64） | `synap-client-<版本>-android-arm64-v8a.apk` |
| 只有 32 位系统的旧 Android 设备，上一个提示不兼容时再用 | `synap-client-<版本>-android-armeabi-v7a.apk` |
| Intel / AMD 芯片的 Android 设备和模拟器 | `synap-client-<版本>-android-x86_64.apk` |
| Windows 电脑（Intel / AMD） | `synap-client-<版本>-windows-x86_64.zip` |
| Mac，Apple 芯片和 Intel 芯片都用这一个 | `synap-client-<版本>-macos-universal.dmg` |
| Linux 桌面（Intel / AMD） | `synap-client-<版本>-linux-x86_64.tar.gz` |
| 常开的 Linux 主机、NAS、云服务器（Intel / AMD），运行个人节点或中继 | `synap-<版本>-linux-x86_64.tar.gz` |
| 树莓派、ARM 小主机和 NAS（64 位系统，`uname -m` 显示 aarch64），运行个人节点或中继 | `synap-<版本>-linux-arm64.tar.gz` |
| 已经在跑个人节点，想用浏览器打开它。只是网页，不含本地库 | `synap-web-<版本>.tar.gz` |
<!-- /guide -->

- 不确定手机是哪种，就下 `arm64-v8a`。装不上也不会影响手机里的东西，再换另一个。
- 不确定 Linux 是哪种，运行 `uname -m`：`x86_64` 选 x86_64，`aarch64` 选 arm64。
- `synap-client-` 开头的是有界面的客户端，自带本地库，不需要另外装节点。`synap-` 开头的是没有界面的个人节点和中继，两个程序都在包里。
- `v0.1.0-alpha.1` 只有一个 Android 通用包，三种架构装在一起，约 100 MiB。之后每种架构单独一个包。

下面这些只有预览，没有放进正式发布。它们由维护者手动构建，登录 GitHub 后在 [Actions](https://github.com/VilinkoStudio/synap-next/actions/workflows/release-preview.yml) 的运行记录里下载，14 天后过期。文件名里是版本号加提交号，不要和正式版混用。

<!-- guide:preview -->
| 你的设备 | 下载 |
|---|---|
| Linux 桌面（ARM64） | `synap-client-<版本>-linux-arm64.tar.gz` |
<!-- /guide -->

## 2. 核验和运行

把 `SHA256SUMS` 和安装包下到同一个目录：

```bash
sha256sum --check --ignore-missing SHA256SUMS        # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS    # macOS
```

```powershell
# Windows PowerShell，换成自己下载的文件名；输出 True 才对
$file = "synap-client-<版本>-windows-x86_64.zip"
(Select-String -Path SHA256SUMS -SimpleMatch $file).Line.StartsWith((Get-FileHash $file).Hash.ToLower())
```

摘要只能说明文件下载完整，不能证明是谁发布的。它不等于签名。

**Android**：打开 APK，按提示允许安装。

**Windows**：先解压整个 zip，再运行 `synap_app.exe`，不要单独拿出这一个文件。提示缺少 `VCRUNTIME140.dll` 时，安装微软的 [Visual C++ 运行库](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)。

**Mac**：把 Synap 拖进「应用程序」。这个包没有 Apple 开发者签名，也没有公证，首次打开会被拦下。确认文件来自本仓库的 Releases 后，在「系统设置 → 隐私与安全性」里允许打开。

**Linux 桌面**：需要 GTK 3 和 libsecret，常见桌面发行版一般已有。

```bash
mkdir synap && tar -xzf synap-client-<版本>-linux-x86_64.tar.gz -C synap
./synap/synap_app
```

**个人节点**：要求 glibc 2.36 以上，也就是 Debian 12、Ubuntu 24.04 或更新的系统。用 `ldd --version` 查看。

```bash
mkdir synap && tar -xzf synap-<版本>-linux-arm64.tar.gz -C synap
./synap/synap-node serve --data-dir ./data        # 首次运行会建库
```

包里还有 `synap-luau-check`，`synap-node check` 用它做插件静态检查；开库、同步和运行都不依赖它。

**用浏览器打开节点**：解压网页，启动时告诉节点它在哪里，再打开 <http://127.0.0.1:8790>。

```bash
mkdir synap-web && tar -xzf synap-web-<版本>.tar.gz -C synap-web
./synap/synap-node serve --data-dir ./data --web-dir ./synap-web
```

网页只是界面，不含本地库，关掉节点就用不了。网页和节点用同一个版本。节点默认只听本机。**它还没有登录和 HTTPS**，加上 `--listen 0.0.0.0:8790` 后，同一网络里的任何人都能读写你的库。只在信得过的网络里这样做，不要暴露到公网。

## 3. 从旧版升级

桌面客户端和节点解压新版替换旧版即可，库不在程序目录里。节点的库在 `--data-dir`，先停掉节点再换。库格式在原型期没有兼容承诺，升级前先备份。

**Android 目前不能保证覆盖安装。** 正式的签名密钥还没有配置，每次构建用的是当时机器上生成的调试密钥。两次发布的签名不同，系统会拒绝更新，只能先卸载。**卸载会删掉手机里的本地库。** 升级前先在「设置 → 数据与备份」备份或导出，把结果移出 Synap 的目录，确认能读到后再卸载。

从通用包换到分包也是这样。另外，Flutter 给分包的内部版本号是「架构前缀 × 1000 + pubspec 的 build 号（`+` 后面的数字）」：armeabi-v7a 加 1000、arm64-v8a 加 2000、x86_64 加 4000。例如 `0.2.0-alpha.1+2` 的三个包分别是 1002、2002、4002，比旧通用包 `v0.1.0-alpha.1` 的 1 大；以后 build 号增加，三个包一起增加。装过分包后，系统会把换回通用包当成降级。

## 4. 发布清单

[`release/targets.json`](../release/targets.json) 是唯一的清单，[`scripts/release.py`](../scripts/release.py) 读它。构建计划、文件名、包内检查、发布前核对和上面的下载表都从这里来。

- `channel` 为 `release` 的目标每次都发，少一个就不发布。`preview` 只在预演里构建。
- 从预览转正，要先有一次通过的预演，再由有设备的人实际打开过，然后改这一个字段。
- `layouts` 写同一类包里必须有什么，各架构共用。服务端每种架构都带 `synap-node`、`synap-relay` 和 `synap-luau-check`，打包后逐个检查架构、权限和能否运行。

改完清单后更新 §1 的两张表，否则测试会失败：

```bash
python3 scripts/release.py guide --label '<版本>'
python3 scripts/release.py guide --label '<版本>' --channel preview
python3 -B scripts/test_release.py    # 约 2 秒，只需要 Python 3.11 以上；架构用例还要 Linux 和 readelf
```

### 加一个架构要改哪里

以 Windows ARM64 为例：

1. 在 `targets.json` 复制 `client-windows-x86_64`，改 `id`、`arch`、`runner`、`file`、`who`，`channel` 先写 `preview`。
2. 在 `crates/synap-bridge/rust-toolchain.toml` 加 `aarch64-pc-windows-msvc`。
3. 在 `build.yml` 的 `windows` 里处理两处写死的 `x86_64`：Rust 的 `target` 和构建输出目录 `windows\x64`。
4. 更新 §1 的表，跑测试，再预演这一个目标。

发布前会挡住：架构名写错、文件名重复、任何一个原生文件不是 ARM64、少了 Flutter 引擎或本地内核、包内版本不对、内核在 ARM64 机器上加载失败、正式清单里的包没有构建出来。
挡不住：界面能否正常显示、系统权限弹窗、真机上的安装和升级。

## 5. 预演

发布前先预演。它和正式发布用同一个 [`build.yml`](../.github/workflows/build.yml) 和同一套核对，只有读权限，不会建 Release。

```bash
gh workflow run release-preview.yml --ref main -f targets=server-linux-arm64    # 一个目标
gh workflow run release-preview.yml --ref main -f targets=release               # 和正式发布相同的一整套
```

- `targets` 可以是 `release`、`preview`、`all`，或逗号分隔的 id。写错会列出可选项。`client-web` 会自动带上用来托管它的 x86_64 节点。
- GitHub 只允许手动触发默认分支上已有的工作流，所以 `release-preview.yml` 要先进 `main`。之后可以用 `--ref` 预演别的分支。
- 每个目标的安装包和检查记录（`*.record.json`）在同名的 artifact 里，三个 Android 包都在 `client-android`。`checksums` 里是摘要和体积。全部保留 14 天。
- 在 `main` 上预演会留下构建缓存，随后的 tag 能直接用。tag 和 PR 不写缓存。
- macOS 另有 [`macos-dmg`](../.github/workflows/macos-dmg.yml)，在开发线和相关 PR 上自动出预览包，走的也是这条路。

失败时看是哪一步：

| 失败的步骤 | 说明 |
|---|---|
| 生成构建计划 | 清单或 `targets` 写错了 |
| 打包并校验 | 日志最后一行写明哪个文件不对：缺文件、架构、版本、依赖，还是启动失败 |
| 核对产物、核对全部产物 | 一次列出缺的、多的、重名的、版本不符的和内容变过的文件 |
| 发布 | 上传后又下载回来核对。没通过时只留下草稿，用户看不到，重跑会清掉它 |

## 6. 每个包检查了什么

都在最终文件上检查，不看构建目录。

| 包 | 结构 | 在 CI 里运行 |
|---|---|---|
| 全部 | 文件名、必需文件、没有重复路径、每个原生文件的架构 | |
| Android | 只有一个 ABI，依赖都在包里或由系统提供，没有外部 `__clear_cache`，包名、版本、与 ABI 对应的 versionCode、签名有效 | 不运行 |
| Windows、Linux 客户端 | 版本；Linux 另查可执行权限和动态依赖 | 加载随包的本地内核 |
| macOS | 映像完整，所有程序和框架都是双架构，签名完整、临时签名权限与发布配置一致，版本 | 在 Intel 构建机上加载 x86_64 内核，不启动界面。签名或钥匙串策略变更时另做实机启动验收 |
| 节点、中继和静态分析器 | 可执行权限、glibc 不高于 2.36、构建信息 | 在 Debian 12 里建库、写入、重开后读回；中继启动应答；静态分析器报告版本 |
| 网页 | 版本、从根路径加载、渲染引擎随包 | 由同一次构建的节点托管，逐个取回资源 |

记录里写着 `没有运行` 的，只能证明包的结构，不能当作支持该设备的证据。

## 7. 体积

每次预演和发布的运行摘要里都有体积表。正式发布另附 `synap-<版本>-sizes.json`，下一次发布用它作对照。第一次没有这份文件时，只比较上一版同名文件的下载大小。

- 「下载」是安装包本身，「解包」是里面全部文件的大小之和。后者包含 Flutter、Dart、Rust 和其他，不要再和下载大小相加。
- universal 包含两份架构，不能和单架构的包直接比。
- 服务端包里的 `synap-luau-check` 算「其他」，不和 Rust 写的节点、中继混在一起。
- 通用 APK 换成分包后显示「不可比」。变小是因为不再重复分发，不是内核优化。
- 体积变化只提示，不阻断发布。大小来自哪个依赖，见 [018](018-footprint.md)。

## 8. 还没有支持的平台

| 平台 | 现状 | 卡在哪里 | 下一步 |
|---|---|---|---|
| Linux ARM64 桌面 | 有预览构建路径 | 没有人打开过界面 | 预演通过后找一台设备试启动、中文输入和密钥库，再转正 |
| Windows ARM64 | 没有构建 | Flutter 3.50.1 有引擎，但没有 ARM64 的 SDK 压缩包；LuaJIT 在这个平台的编译没有试过 | GitHub 有 `windows-11-arm` runner，按 §4 的例子加预览目标 |
| macOS、Windows 节点 | 没有构建 | 桌面客户端已经在两个平台上编译同一个内核，但节点程序没有编译和运行过 | 先在 CI 里编译并跑一次 §6 的读写 |
| Linux musl | `Dockerfile` 用 musl 编 x86_64 节点 | CI 不构建它，中继和 ARM64 没有试过 | 需要支持 Alpine 或更旧的系统时，再加进清单 |
| iOS | 有工程目录 | 没有签名和分发渠道，工具链清单里没有 iOS 目标，也没有在 CI 编译过 | 先做不签名的编译检查 |
| Android 正式签名、Apple 公证 | 没有 | 需要长期保管的密钥和付费开发者账号 | 由维护者决定。做好后 §3 的卸载步骤才能去掉 |
