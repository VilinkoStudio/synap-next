# 贡献约定

从旧 Synap 的 `CONTRIBUTING.md` 留下还能用的部分。平台 tag、分端发版、`core → ffi → 各端` 的提交顺序都绑在旧 monorepo 上，不搬过来。旧仓库的 ADR、桌面设计稿、构建说明留在 [旧 Synap 仓库](https://github.com/VilinkoStudio/Synap)。

`main` 的提交历史就是发布说明：GitHub Release 的正文由 `main` 上的提交生成，每条是一个功能级提交。日常开发在各自的开发线上随意提交，要进 `main` 时再挑出来、整理成这样的提交。下面的提交格式管的是进 `main` 的那些；开发线上能照着写更好，写不到也不要紧。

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
| 开发线（`dev/<名字>`，或自己 fork 里的任意分支） | 每人自己的日常开发 | 怎么提交都行：粗粒度、WIP、修修补补、merge commit 都可以 |
| `pick/*` | 往 `main` 送一件事 | 从 `main` 开，cherry-pick 整理好之后开 PR，合并后删掉 |
| `release/x.y` | 旧版本维护 | 需要同时支持两条已发布版本线时才建 |

没有公用的 `dev`：每件事都从 `main` 直接送进去，不需要先汇到一条集成分支上再整理。开发线只属于它的主人，别人不往上面推，它的历史也不进发布说明，所以不用为它整理。`main` 的历史是一条直线，每条都会出现在发布说明里，不往 `main` 直接推提交。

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

一件事做完了，就从 `main` 开一个 `pick/*` 分支，把开发线上属于它的提交挑过来，开 PR 到 `main`：

```bash
git fetch origin
git switch -c pick/store-syncid-index origin/main
git cherry-pick <shaA> <shaB>             # 开发线上属于这件事的提交
cargo test --workspace                    # 只带这几条，main 上也要能构建
git push -u origin HEAD
gh pr create --base main --title "feat(store): 块表加 SyncId 索引"
```

PR 标题和正文就是 squash 之后 `main` 上的提交，也是发布说明的一行，所以标题必须符合上面的提交格式；不合规、scope 不在词表里，`pr-title` 检查会直接失败，改了标题会自动重跑。squash 时 GitHub 会在标题后面加上 PR 号，比如 `feat(store): 块表加 SyncId 索引 (#12)`；`cliff.toml` 的 postprocessor 会把发布说明里的这一整行变成指向 PR #12 的链接（不调 GitHub API，本地预览也一样），点进去就是讨论和原始提交。CI 通过后 squash 合并，然后删掉这个分支：

```bash
gh pr merge --squash --delete-branch
```

一个 PR 只送一件事。开发线上一条提交混了几件事时，用 `git cherry-pick -n` 只暂存改动，再按事分开提交，或者干脆手工整理；分不开的（改一处必须连带另一处）就作为一件事送，标题写主功能。

`main` 上的提交是挑出来再压缩的，sha 和开发线上的不一样，开发线不会自动认出哪些已经送过了。送完以后把 `main` 合回自己的开发线，保持两边内容一致，下一次 cherry-pick 也不会冲突；别人送进 `main` 的改动也是这样拿到的：

```bash
git switch dev/alice && git fetch origin && git merge origin/main
```

## 发布

发布由 annotated tag 定义：tag 打在 `main` 上，推送后 `release` workflow 负责构建和发布。

先定版本。`app/pubspec.yaml` 的 `version` 是应用版本的唯一来源（Flutter 构建读它），改版本号也作为一件事送进 `main`（`chore(app): 版本 0.2.0`）。`0.x` 阶段加功能提 minor、修问题提 patch，不兼容变更也走 minor 并在提交里标 `!`；预发布用 `v0.2.0-rc.1`。

然后在 `main` 上打 tag：

```bash
git fetch origin
git tag -a v0.2.0 -m "v0.2.0" origin/main
git push origin v0.2.0
```

workflow 先校验三件事，任一不满足直接失败：

- tag 是 annotated（分支 HEAD 会动，发布身份只能是 tag）；
- tag 指向的提交在 `main` 上；
- tag 版本与 `app/pubspec.yaml` 一致。

校验通过后构建 `synap-node`、`synap-relay` 以及 Linux / Windows / Android 客户端，用 `cliff.toml` 取上一个 tag 到当前 tag 的提交生成发布说明，创建 GitHub Release；带 `-` 的版本（如 `v0.2.0-rc.1`）自动标为 prerelease。

打完 tag 后本地预览发布说明：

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
