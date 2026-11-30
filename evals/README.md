# evals

评测让 agent 在临时 Synap 库里分阶段做任务，再按阶段判分。设计见 [docs/009](../docs/009-evaluation.md)。

一个场景就是一个 `tasks/<id>/task.toml`，里面按顺序列出若干阶段，全部跑在同一个临时库上：

- **写入阶段（`access = "write"`）**：给完整工具面和 `agent.md` 系统提示，agent 自己决定怎么往库里记。
- **读取阶段（`access = "read"`）**：新会话，只能读已提交的 main，通过评测专用 MCP 工具 `submit_answers` 交强类型答案，由 `quiz` 指向的题库确定性判分。
- **对照（`control = true`）**：同一个读取阶段在全新空库上再跑一遍，单独判分，不参与该场景的通过与否。

只有一条执行路径：每个场景都按阶段判定，`batch` 负责建库、起节点、跑阶段、收尾和出报告。每个场景至少要有一个评分阶段，否则配置不合法。

```
evals/
  Cargo.toml
  README.md
  agent.md              给 agent 的协议：怎么做任务、怎么记摩擦
  src/
    main.rs             CLI：只有 `batch`
    meta.rs             task.toml 解析：阶段、轮次、超时、验收标记
    batch.rs            批量跑：场景 × 轮次、临时库、节点子进程、汇总
    model.rs            模型参数（命令行与 `SYNAP_AI_*` 环境变量）
    session.rs          agent 会话、超时与各阶段的工具面
    recall.rs           回忆题的题库、交卷工具与逐题评分
    report.rs           report.md 生成
  plugins/
    mem.lua             摩擦与日志用的记忆插件，和自用的同一份
    eval.lua            汇总库的 eval/run 契约；batch 不装它，目前只被运行时测试当样例
  tasks/<id>/
    task.toml           harness 用的元数据：阶段、轮次、超时、是否留作验收
    <prompt>.md         各阶段的提示词，由 task.toml 的 `prompt` 相对任务目录引用
```

## 跑一次

```bash
# batch 不自己构建节点，二进制必须先存在
cargo build --release -p synap-node

# 跑一个场景，一轮
cargo run -p synap-eval -- batch --task memory-recall --runs 1 \
  --node-bin target/release/synap-node --out runs/recall
```

`--task` 可重复，缺省跑 `tasks/` 下所有场景。每次尝试都新建临时库和节点进程，端口从 `--port-base` 起分，避开 8790–8793（开发库）。跑完看 `report.md`；逐题结果在 `results.jsonl`；完整轨迹在 `traces.jsonl`。

常用开关：

| 开关 | 缺省 | 含义 |
| --- | --- | --- |
| `--task <id>` | 全部场景 | 只跑指定场景，可重复 |
| `--runs <n>` | 场景的 `runs` | 覆盖每个场景的轮数 |
| `--concurrency <n>` | `4` | 同时跑几次尝试 |
| `--node-bin <path>` | `target/release/synap-node` | 节点二进制；不存在就报错，不自动构建 |
| `--out <dir>` | `runs/<UTC时间>-<短commit>` | 输出目录 |
| `--port-base <port>` | `18800` | 每次尝试占两个连续端口 |
| `--system-prompt-file <path>` | `evals/agent.md` | 写入阶段的系统提示 |
| `--model` / `--base-url` / `--api-key` / `--temperature` | 环境变量或 provider 缺省 | 模型参数，对应 `SYNAP_AI_MODEL` 等 |
| `--dry-agent` | 关 | 见下 |

## task.toml

除 `id` 外都可省略。

| 字段 | 缺省 | 含义 |
| --- | --- | --- |
| `id` | 必填 | 与目录名一致 |
| `tags` | `[]` | 标签，只用于筛选与报告 |
| `runs` | `3` | 每个场景跑几次；每次尝试 = 所有阶段按顺序各走一遍 |
| `timeout_s` | `600` | 单个 agent 会话的上限（秒）；每个阶段分别计时，超时记 `timeout` 并照常收尾 |
| `holdout` | `false` | `true` = 平时不跑，只在大版本验收时跑 |
| `max_turns` | 运行器默认 24 | 覆盖单次会话的模型轮数 |
| `max_tool_calls` | 运行器默认 64 | 覆盖单次会话的工具调用数 |
| `[[phases]]` | 至少一个评分阶段 | 有序阶段表，按数组顺序执行 |

每个 `[[phases]]`：

| 字段 | 缺省 | 含义 |
| --- | --- | --- |
| `name` | 必填 | 阶段名，`results.jsonl`、`traces.jsonl` 和报告用它标识 |
| `prompt` | 必填 | 提示词文件，相对任务目录 |
| `access` | 必填 | `write` = 完整工具面 + `agent.md`；`read` = 只读 main + `submit_answers` |
| `quiz` | 无 | 仅 `read`：用哪套题库判分，今天只有 `memory-recall` |
| `control` | `false` | 仅 `read`：`true` 时对空库重复同一阶段，单独判分，不计入通过 |

## 输出

```
<out>/
  batch.json       整批信息：commit、工作区是否干净、node 二进制与版本、模型、并发、场景、开始时间
  results.jsonl    每次尝试一行，带 `phases` 数组；评分阶段有 `score`，对照阶段带 `control`
  report.md        给人读的中文汇总：各阶段得分与耗时、空库对照、异常、摩擦
  traces.jsonl     所有轨迹合并成一条平面流，每行 `{run, phase, event}`
```

`report.md` 怎么看：头部是 commit、模型、运行数与耗时；"各场景"表每场景一行（无检查器的通过列写"—"）；"异常"列出崩溃、重开失败、导出失败、有 issue、起节点失败的运行（含 `node.log` 尾）；"摩擦"按场景分组列出标题、标签与正文；"重复报错"列出同一工具连续失败的段与第一条报错。
不保留每次尝试的目录：库和节点日志只存在于运行期间，跑完即删。

`report.md` 的摩擦来自每次尝试的主库：读 `mem/by_kind` 取 `friction` 与 `log`，再用 `get` 取正文，按场景分组列出标题、标签与正文。异常段列出起节点失败、超时、崩溃等不完整尝试。

退出码：整批跑完就是 0，任务答得对不对不影响；只有 harness 自身的问题才非零——参数错误、节点二进制不存在、输出目录不可写、场景没有评分阶段。Ctrl-C 以 130 退出。

## `--dry-agent` 的诚实说明

`--dry-agent` 不调模型，也不建库、不起节点、不交卷、不判分：每个阶段直接记 `skipped`，`checked` 与 `passed` 都是 false，`outcome` 是 `dry_agent`。它只验证参数解析、场景校验与输出文件，不验证通路；要验证通路就真跑一次。

## `memory-recall` 场景

```bash
cargo run -p synap-eval -- batch --task memory-recall --runs 1 \
  --node-bin target/release/synap-node
```

1. **`store`（write）**：只给一段虚构项目历史，不给问题。agent 自己决定用 `mem/note`、自建 schema 还是投影来记录，写入草稿后应用到主库。
2. **`recall`（read）**：新会话只看问题，拿不到前一个会话的消息或工具输出。它只读主库，用 `submit_answers` 提交强类型答案；工具只校验结构，不反馈对错。
3. **空库对照（control）**：同样的问题在空库上再跑一次。材料故意没回答其中一道题，填 `unknown` 才正确；空库对照在这道题上得分不代表泄漏。

评分用私有答案逐题比较，只看提交的答案，不查 agent 存成了什么样。`results.jsonl` 区分答错、明确不知道和未交卷；`report.md` 并排显示召回与空库对照。
