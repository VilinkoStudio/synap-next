# evals

评测回路：每个版本起很多个容器，让 agent 在全新的 Synap 库里做任务，按检查器判结果，把指标和它记下的摩擦汇总到一个库里。设计见 [docs/009](../docs/009-evaluation.md)。

这个目录同时是一个 Rust crate（`synap-eval`）：agent 运行器和检查器都在这里，没有 Python 或别的解释器。编排多个任务的 harness 还没写，现在可以先手动跑单次。

```
evals/
  Cargo.toml
  src/
    main.rs             CLI：agent / check
    agent.rs            运行器：对着节点跑一个 prompt，写出轨迹
    check.rs            读 task.toml，按任务 id 调对应的 Rust 检查器
    tasks/
      mod.rs            任务注册表
      grades_basic.rs   grades-basic 的检查逻辑
  agent.md              给 agent 的协议：怎么做任务、怎么记摩擦
  plugins/
    mem.lua             摩擦与日志用的记忆插件，和自用的同一份
    eval.lua            运行记录 eval/run 与汇总投影，只装在汇总库里
  tasks/<id>/
    task.md             给 agent 的目标，只写要什么
    task.toml           harness 用的元数据：跑几次、超时、是否留作验收
    seed/               可选：初始库的明文导出
  runs/                 运行产物，不进仓
```

## 手动跑一次

```bash
# 1. 跑 agent（--check 只连节点做自省）
cargo run -p synap-eval -- agent --url http://127.0.0.1:8790 \
  --system-prompt-file evals/agent.md \
  --prompt-file evals/tasks/grades-basic/task.md \
  --trace runs/grades-basic.jsonl

# 2. 对还在跑的节点判结果，退出码 0 = 通过
cargo run -p synap-eval -- check grades-basic --url http://127.0.0.1:8790
```

检查器输出一行 JSON：`{"passed": bool, "failed": [没通过的检查…]}`。新增任务时，除 `tasks/<id>/` 外，还要在 `src/tasks/mod.rs` 注册同名检查函数。

## 一次运行（harness 要做的事）

1. 新建数据目录，装 `mem.lua`；有 `seed/` 就先导入。
2. 起 `synap-node serve`，把 agent 指到它的 HTTP 端点，提示词是 `agent.md` + `task.md`。
3. 等 agent 结束或超时，保存它的完整轨迹。
4. 对还在跑的节点执行 `synap-eval check <id>`。
5. 停节点，`synap-node export` 到 `runs/<run>/export/`。
6. 汇总：往汇总库写一条 `eval/run`（结果、没通过的检查、从轨迹数出的指标），把 export 里的 `mem/note` 按差异导入汇总库。

## 汇总库里怎么看

```bash
synap-node rows --projection eval/by_version --key '["<commit>"]'   # 一轮的全部结果
synap-node rows --projection eval/by_task --key '["grades-basic"]'  # 一个任务跨版本的历史
synap-node rows --projection eval/failures                          # 没通过的运行
synap-node rows --projection mem/by_kind --key '["friction"]'       # 所有摩擦
```
