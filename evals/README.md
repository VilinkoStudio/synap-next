# evals

评测回路：每个版本起很多个容器，让 agent 在全新的 Synap 库里做任务，按检查器判结果，把指标和它记下的摩擦汇总到一个库里。设计见 [docs/009](../docs/009-evaluation.md)。

编排多个任务的 `batch` 子命令已经可用（见"批量跑"一节）；汇总库（`eval/run`）还没建，`batch` 只写本地目录。

```
evals/
  Cargo.toml
  src/
    main.rs             CLI：agent / check / batch
    agent.rs            运行器：对着节点跑一个 prompt，写出轨迹
    batch.rs            批量跑：多场景多轮、节点子进程、汇总
    report.rs           report.md 生成
    meta.rs             task.toml 解析
    model.rs            模型参数（agent / batch 共用）
    check.rs            读 task.toml，按 id 调对应的 Rust 检查器
    tasks/
      mod.rs            任务注册表
      grades_basic.rs   grades-basic 的检查逻辑
  agent.md              给 agent 的协议：怎么做任务、怎么记摩擦
  plugins/
    mem.lua             摩擦与日志用的记忆插件，和自用的同一份
    eval.lua            运行记录 eval/run 与汇总投影，只装在汇总库里
  tasks/<id>/
    task.md             给 agent 的目标，只写要什么
    task.toml           harness 用的元数据：跑几次、超时、是否留作验收、
                        是否有检查器（checker）、覆盖轮数（max_turns、
                        max_tool_calls）
    seed/               可选：初始库的明文导出
  runs/                 手动跑的产物；batch 默认写到仓库根 runs/，不进仓
```

## 手动跑一次

```bash
# 1. 跑 agent（--check 只连节点做自省）
cargo run -p synap-eval -- agent --url http://127.0.0.1:8790 \
  --system-prompt-file evals/agent.md \
  --prompt "$(cat evals/tasks/grades-basic/task.md)" \
  --trace runs/grades-basic.jsonl

# 2. 对还在跑的节点判结果，退出码 0 = 通过
cargo run -p synap-eval -- check grades-basic --url http://127.0.0.1:8790
```

检查器输出一行 JSON：`{"passed": bool, "failed": [没通过的检查…]}`。新增任务时，除 `tasks/<id>/` 外，还要在 `src/tasks/mod.rs` 注册同名检查函数。`checker = false` 的开放场景不注册，`check` 遇到直接报错并以非零码退出。

`task.toml` 字段（除 `id` 外全部可选，缺省行为和以前一致）：

| 字段 | 缺省 | 含义 |
| --- | --- | --- |
| `tags` | `[]` | 标签 |
| `runs` | `3` | 每个版本跑几次 |
| `timeout_s` | `600` | 一次运行的上限（秒），超时记 `timeout` 后照常收尾 |
| `holdout` | `false` | `true` = 平时不跑，只在大版本验收时跑 |
| `seed` | `""` | 初始库的明文导出目录；空 = 空库 |
| `checker` | `true` | `false` = 开放场景，没有 Rust 检查器，跳过判定 |
| `max_turns` | 运行器默认 24 | 覆盖单次运行的模型轮数 |
| `max_tool_calls` | 运行器默认 64 | 覆盖单次运行的工具调用数 |

## 批量跑

```bash
cargo build --release -p synap-node   # batch 不自己构建，二进制必须先存在
cargo run -p synap-eval -- batch --node-bin target/release/synap-node
```

常用开关：`--task <id>` 只跑指定场景（可重复），`--runs <n>` 覆盖每个场景的轮数，`--concurrency <n>` 并发数，`--include-holdout` 把验收场景也跑上，`--out <dir>` 输出目录（默认 `runs/<UTC时间>-<短commit>`），`--dry-agent` 跳过模型、只验证 harness 通路。模型参数（`--model`、`--base-url`、`--api-key`、`--temperature`）与 `agent` 子命令是同一套定义、同一批环境变量（`SYNAP_AI_MODEL` 等）。

一次运行（场景 × 第 n 次）就是"一次运行"那六件事，`batch` 把它自动化了：每个场景跑若干次，每次一个独立的库、一个独立的节点子进程（端口从 `--port-base` 起分，绝不碰 8790–8793），跑完把结果、摩擦和异常汇总到输出目录里。

输出目录结构（`<task>-<n>` 是一次运行）：

```
<out>/
  batch.json      整批信息：commit、是否干净、node 二进制与版本、模型、并发、场景列表、开始时间
  results.jsonl   每次运行一行（outcome / passed / reopen_ok / frictions / tool_errors / repeated_errors …）
  report.md       给人读的中文汇总
  <task>-<n>/
    vault/        这次运行的库
    node.log      节点子进程的 stdout/stderr
    trace.jsonl   agent 事件轨迹
    issues.json   收尾时 describe 的 issues
    notes.json    friction 与 log 笔记（含正文）
    export/       收尾时停节点后导出的明文
```

`report.md` 怎么看：头部是 commit、模型、运行数与耗时；"各场景"表每场景一行（无检查器的通过列写"—"）；"异常"列出崩溃、重开失败、导出失败、有 issue、起节点失败的运行（含 `node.log` 尾）；"摩擦"按场景分组列出标题、标签与正文；"重复报错"列出同一工具连续失败的段与第一条报错。

退出码：整批跑完就是 0，任务通不通过不影响；只有 harness 自身的问题（参数、二进制不存在、输出目录写不了）才非零。

## 一次运行（`batch` 做的事）

1. 新建数据目录，装 `mem.lua`；有 `seed/` 就先导入。
2. 起 `synap-node serve`，把 agent 指到它的 HTTP 端点，提示词是 `agent.md` + `task.md`。
3. 等 agent 结束或超时，保存它的完整轨迹。
4. `checker = true` 时跑对应检查器；开放场景跳过判定。
5. 记 `describe` 的 issues，读 `mem/by_kind` 的 friction 与 log，检查节点是否还活着，停节点后用同一目录重开验证，`synap-node export` 到 `<run>/export/`。
6. 往 `results.jsonl` 追加一行，整批结束写 `report.md`。

## 汇总库里怎么看（汇总库还没建；以下是建好以后的样子）

```bash
synap-node rows --projection eval/by_version --key '["<commit>"]'   # 一轮的全部结果
synap-node rows --projection eval/by_task --key '["grades-basic"]'  # 一个任务跨版本的历史
synap-node rows --projection eval/failures                          # 没通过的运行
synap-node rows --projection mem/by_kind --key '["friction"]'       # 所有摩擦
```
