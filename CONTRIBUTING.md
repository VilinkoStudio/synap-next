# 贡献约定

从旧 Synap 的 `CONTRIBUTING.md` 留下还能用的部分。平台 tag、分端发版、`core → ffi → 各端` 的提交顺序都绑在旧 monorepo 上，不搬过来。旧仓库的 ADR、桌面设计稿、构建说明留在 [旧 Synap 仓库](https://github.com/VilinkoStudio/Synap)。

`main` 的提交历史就是发布说明：GitHub Release 的正文由 `main` 上的提交生成，每条是一个功能级提交。日常提交可以随意，开 PR 时再整理标题和正文。下面的提交格式管的是进 `main` 的那些；开发线上能照着写更好，写不到也不要紧。

## 提交

格式沿用 Conventional Commits：

```text
<type>(<scope>): <summary>

[正文]
```

`type` 用 `feat`、`fix`、`refactor`、`perf`、`docs`、`test`、`build`、`ci`、`chore`。

`scope` 取改动所在的模块，只从这张表里选：

| scope | 范围 |
|---|---|
| `core` | `crates/synap-core`：块、编解码、ID、密钥 |
| `store` | `crates/synap-store`：落盘、帧管道、索引 |
| `runtime` | `crates/synap-runtime`：实体、投影、合并 |
| `sync` | `crates/synap-sync`：对账、Merkle、传输 |
| `node` | `crates/synap-node`：个人节点二进制 |
| `relay` | `crates/synap-relay`：中继 |
| `http` | `crates/synap-http`：HTTP/MCP 网关 |
| `bridge` | `crates/synap-bridge`：Flutter Rust Bridge 边界 |
| `ai` | `crates/synap-ai`、`crates/synap-tools`、`evals`：工具契约、模型接口、评测运行器与检查器 |
| `app` | `client/`：Flutter 应用 |
| `design` | `design/`：品牌标识、参数化生成脚本与设计产物 |
| `repo` | 工作区配置、`justfile`、脚本 |
| `ci` | `.github/` |
| `deps` | 依赖升级 |

一次提交只写一个 scope。跨模块的原子改动取主要归属，其余在正文里说明：

```text
feat(core): 帧格式改为按 SyncId 分片

涉及 store 的帧表与 sync 的对账边界，必须同时升级。
```

拆提交会破坏可构建性时不要拆，把范围写清楚即可。不要用业务词当 scope（`editor`、`notes`），发布说明按 scope 分组，词表一漂移分组就失效。

文档提交的 scope 写文档主题（`philosophy`、`readme`、`004`），不受上表限制。

`summary` 写具体做了什么，不要写「更新文档」「修了一些问题」。破坏性变更加 `!`（`feat(core)!: …`）或在正文写 `BREAKING CHANGE:`，发布说明会单独标出来。

进 `main` 的一条提交做一件事，文档和无关代码不要捆在一起。

## 分支

| 分支 | 用途 | 规则 |
|---|---|---|
| `main` | 默认分支、发布线 | 只通过 PR 前进，每个 PR squash 成一条功能级提交；tag 打在这里 |
| `feat/*` | 独立功能 | 从 `origin/main` 开，直接用原分支提 PR |
| `dev/<名字>` | 个人探索和集成试用 | 可以合入多个功能一起用，允许 WIP 和合并提交 |
| `pick/*` | 从混合历史拆出一件事 | 从 `origin/main` 开，只挑这次要送审的改动 |
| `release/x.y` | 旧版本维护 | 需要同时支持两条已发布版本线时才建 |

没有公用的 `dev`，别人不往你的开发线上推。试用时把功能合进自己的 `dev`，不要把整条 `dev` 合进功能分支。功能间有依赖时，从前置分支继续做，在 PR 里注明合并顺序。

连续几个 PR 可以在 GitHub 上组成以 `main` 为基线的 Stack。每层检查从 `main` 到该层的累计改动，彼此可以并行；需要 macOS 预览包时只打栈顶。所有层都通过后，在栈顶选 squash 一次合入，`main` 上仍是每个 PR 一条提交。也可以只合入从栈底开始连续通过的几层。没有组栈的分支，在前置 PR squash 后把后续提交移到最新的 `origin/main` 上。

## 开发

从 `main` 开自己的开发线，在上面开发，推之前在本地跑一遍 CI 会跑的检查：

```bash
git switch -c dev/alice origin/main          # 第一次
# 改动、提交……
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git push origin dev/alice
```

推到 `main` 或开发线时跑全量检查；到 `main` 的 PR 按改动路径选检查。启用 GitHub 合并队列后，PR 入队前仍要通过标题和代码检查，队列再对包含前序 PR 的合并结果跑全量检查：

- `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo nextest run --workspace --all-targets`（`Cargo.toml` 存在时）；
- `flutter analyze`（`client/pubspec.yaml` 存在时）；
- `design/source/*.py` 语法校验与 `synap_logo_2d.py --all` 产物一致性检查（`design/source/synap_logo_2d.py` 存在时）。

纯文档 push 和 PR 不跑构建。依赖真实 redis 的 relay 集成测试默认跳过，设了 `SYNAP_RELAY_TEST_REDIS` 才跑。

## 送进 main

在功能 worktree 里直接开 PR。只有改动已经混在开发线上时，才另开 `pick/*` worktree，用 `git cherry-pick` 挑出相关提交，单独检查、推送后再开 PR。

```bash
gh pr create --base main --title "feat(store): 块表加 SyncId 索引"
```

PR 标题和正文就是 squash 之后 `main` 上的提交，也是发布说明的一行，所以标题必须符合上面的提交格式；不合规、scope 不在词表里，`pr-title` 检查会直接失败，改了标题会自动重跑。squash 时 GitHub 会在标题后面加上 PR 号，比如 `feat(store): 块表加 SyncId 索引 (#12)`；`cliff.toml` 的 postprocessor 会把发布说明里的这一整行变成指向 PR #12 的链接（不调 GitHub API，本地预览也一样），点进去就是讨论和原始提交。CI 通过后 squash 合并，然后删掉这个分支：

```bash
gh pr merge --squash --delete-branch
```

一个 PR 只送一件事。开发线上一条提交混了几件事时，用 `git cherry-pick -n` 只暂存改动，再按事分开提交，或者干脆手工整理；分不开的（改一处必须连带另一处）就作为一件事送，标题写主功能。

批量送审前，在开发线上用 `snapshot=$(git rev-parse HEAD)` 记下提交号。在临时 worktree 里从同一个 `origin/main` 起步，按顺序逐个 `git merge --squash`，每次解决冲突后提交。用 `git diff "$snapshot" HEAD` 核对整棵文件树，尤其留意只在合并时改过的代码。逐项说明留在开发线的工作和送审后的修复；有解释不了的差异就先补齐。

实际合并后，在个人开发线的 worktree 里先比较再回合。回合成功不代表没有漏挑：只在开发线上存在的改动可能原样留在那里。

```bash
git fetch origin
git diff "$snapshot" origin/main  # snapshot 是送审前记下的开发线提交号
# 核对差异后，在自己的 dev 分支执行
git merge origin/main
```

## 发布

发布由 annotated tag 定义：tag 打在 `main` 上，推送后 `release` workflow 负责构建和发布。

先定版本。`client/pubspec.yaml` 的 `version` 是应用版本的唯一来源（Flutter 构建读它），改版本号也作为一件事送进 `main`（`chore(app): 版本 0.2.0`）。`0.x` 阶段加功能提 minor、修问题提 patch，不兼容变更也走 minor 并在提交里标 `!`；预发布用 `v0.2.0-rc.1`。

打 tag 之前，在 `main` 上预演一次完整发布。它走同一套构建和校验，但不会发布任何东西，漏包和架构错误在这里就能看到：

```bash
gh workflow run release-preview.yml --ref main -f targets=release
```

预演通过后在 `main` 上打 tag：

```bash
git fetch origin
git tag -a v0.2.0 -m "v0.2.0" origin/main
git push origin v0.2.0
```

workflow 先校验三件事，任一不满足直接失败：

- tag 是 annotated（分支 HEAD 会动，发布身份只能是 tag）；
- tag 指向的提交在 `main` 上；
- tag 版本与 `client/pubspec.yaml` 一致。

校验通过后构建 `release/targets.json` 里 `channel` 为 `release` 的全部目标，逐包检查，和清单核对无误才创建 GitHub Release。少一个包就不发布。上传先建成草稿，下载回来按 `SHA256SUMS` 核对后才公开；中途失败只留下草稿，用户看不到缺件的版本。发布说明由下载表和 `cliff.toml` 从上一个 tag 到当前 tag 的提交生成；带 `-` 的版本（如 `v0.2.0-rc.1`）自动标为 prerelease。

清单、预演、每个包检查了什么、怎么加新的平台，见 [019 下载与发布](docs/019-distribution.md)。

打完 tag 后本地预览发布说明的变更部分：

```bash
git cliff --latest --strip header
```

已发布的 tag 和 Release 正文不改。发布说明来自提交，手改会在下次生成时丢掉；需要更正就在下一版用一条提交写清楚。

## 设计资产

品牌标识与图标由 `design/source/` 里的参数化脚本生成，产物落在 `design/output/`，仓库以脚本为单一事实来源：

- **不要手改 `design/output/` 里的生成文件**；改几何、配色或变体一律改 `design/source/` 并重跑生成，再一并提交。
- **2D 矢量**（零依赖，CI 会校验脚本与 `design/output/*.svg` 一致）：
  ```bash
  python3 design/source/synap_logo_2d.py --all
  ```
- **3D 实体与预览图**（`build123d` 生成 STEP/STL/OBJ，`render_3d_preview.py` 出 PNG）：
  ```bash
  uv run --with build123d python3 design/source/synap_logo_3d_build123d.py
  python3 design/source/render_3d_preview.py --res 1024 --ssaa 2
  ```
- **入库边界**：SVG、3D 预览 PNG 与 `synap-logo.step` 进仓，供 README 与各端直接取用；体积较大的网格中间/打印产物（`*.obj`、`*.stl`）已写入 `.gitignore`，按需本地生成。
- **品牌边界**：仓库代码采用 Apache-2.0；依据 Apache-2.0 第 6 条，许可证不授予商标权，`Synap` 名称与品牌标识仅用于指代或宣传本项目，不得直接用作 fork 产品的独立品牌标识。

## 文档

产品概念写在 `docs/000` 起的编号文档里，按顺序读。还没拍板的写在对应文档里，不要写进 README 当已决定的事。

不把聊天记录、长谈导出原文放进仓库。
