# evals

评测让 agent 在隔离的 Synap 库里做任务。传统场景用检查器验证库状态；`memory-recall` 让 agent 跨会话回忆材料，按答卷判分。设计见 [docs/009](../docs/009-evaluation.md)。

`batch` 把结果和轨迹写到本地输出目录。目前还没有连接跨批次的汇总库（`eval/run`）。

```
evals/
  Cargo.toml
  src/
    main.rs             CLI：agent / check / batch
    agent.rs            运行器：对着节点跑一个 prompt，写出轨迹
    batch.rs            批量跑：多场景多轮、节点子进程、汇总
    session.rs          独立 agent 会话、超时与只读工具面
    recall.rs           memory-recall 的 MCP 交卷与逐题评分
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

传统检查器输出一行 JSON：`{"passed": bool, "failed": [没通过的检查…]}`。新增此类任务时，除 `tasks/<id>/` 外，还要在 `src/tasks/mod.rs` 注册同名检查函数。`checker = false` 的任务不能单独用 `check` 判定。

`task.toml` 字段（除 `id` 外全部可选，缺省行为和以前一致）：

| 字段 | 缺省 | 含义 |
| --- | --- | --- |
| `tags` | `[]` | 标签 |
| `runs` | `3` | 每个版本跑几次 |
| `timeout_s` | `600` | 单个 agent 会话的上限（秒）。超时记 `timeout`，再照常收尾 |
| `holdout` | `false` | `true` = 平时不跑，只在大版本验收时跑 |
| `seed` | `""` | 初始库的明文导出目录；空 = 空库 |
| `checker` | `true` | 是否用传统检查器查库判定；`memory-recall` 的答卷由 `batch` 另行评分 |
| `max_turns` | 运行器默认 24 | 覆盖单次运行的模型轮数 |
| `max_tool_calls` | 运行器默认 64 | 覆盖单次运行的工具调用数 |

## 批量跑

```bash
cargo build --release -p synap-node   # batch 不自己构建，二进制必须先存在
cargo run -p synap-eval -- batch --node-bin target/release/synap-node
```

常用开关：`--task <id>` 只跑指定场景（可重复），`--runs <n>` 覆盖每个场景的轮数，`--concurrency <n>` 并发数，`--include-holdout` 把验收场景也跑上，`--out <dir>` 输出目录（默认 `runs/<UTC时间>-<短commit>`），`--dry-agent` 跳过模型、只验证 harness 通路。模型参数（`--model`、`--base-url`、`--api-key`、`--temperature`）与 `agent` 子命令是同一套定义、同一批环境变量（`SYNAP_AI_MODEL` 等）。

每次运行使用独立的库和节点进程（端口从 `--port-base` 起分，避开 8790–8793）。传统场景保留运行目录；`memory-recall` 只保留整批共用的结果和轨迹。

输出目录结构（`<task>-<n>` 是一次运行）：

```
<out>/
  batch.json      整批信息：commit、是否干净、node 二进制与版本、模型、并发、场景列表、开始时间
  results.jsonl   每次运行一行（outcome / passed / reopen_ok / frictions / tool_errors / repeated_errors …）
  report.md       给人读的中文汇总
  recall-traces.jsonl  memory-recall 共用轨迹，每行带运行和阶段标识
  <task>-<n>/    仅传统场景
    vault/        这次运行的库
    node.log      节点子进程的 stdout/stderr
    trace.jsonl   agent 事件轨迹
    issues.json   收尾时 describe 的 issues
    notes.json    friction 与 log 笔记（含正文）
    export/       收尾时停节点后导出的明文
```

`report.md` 怎么看：头部是 commit、模型、运行数与耗时；"各场景"表每场景一行（无检查器的通过列写"—"）；"异常"列出崩溃、重开失败、导出失败、有 issue、起节点失败的运行（含 `node.log` 尾）；"摩擦"按场景分组列出标题、标签与正文；"重复报错"列出同一工具连续失败的段与第一条报错。

退出码：整批跑完就是 0，任务通不通过不影响；只有 harness 自身的问题（参数、二进制不存在、输出目录写不了）才非零。

## 记忆召回（`memory-recall`）

```bash
cargo run -p synap-eval -- batch --task memory-recall --runs 1 \
  --node-bin target/release/synap-node
```

1. **记录（`store`）**：只给一段虚构项目历史，不给问题。Agent 自己决定如何用 `mem/note`、自建 schema 或投影来记录，写入草稿后要应用到主库。
2. **召回（`recall`）**：新会话只看问题，拿不到前一个会话的消息或工具输出。它只能读主库，通过评测专用 MCP 工具 `submit_answers` 提交强类型答案。工具只校验结构，不反馈答案对错；评分器用私有答案逐题比较，不查 agent 存成了什么样子。
3. **空库对照（`control`）**：相同模型、工具和问题另跑一次，库里没有记录阶段的数据。空库答对不改变召回的得分，但说明这些题可能靠提示或猜测作答。
   材料故意没回答其中一道题；这道题填 `unknown` 才正确。空库对照在这道题得分，不代表泄漏。

三个阶段分别使用 `timeout_s` 和调用预算，并分别记录耗时、调用数和 token。`results.jsonl` 保留逐题判定，区分答错、明确不知道和未交卷；`report.md` 并排显示召回与空库对照。节点和库只在运行期间使用临时目录，不保留每次运行的 `vault/` 或 `export/`。`--dry-agent` 不调模型，也不给召回打分。

## 传统场景的一次运行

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
