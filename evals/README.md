# evals

评测回路的骨架：每个版本起很多个容器，让 agent 在全新的 Synap 库里做任务，按检查器判结果，把指标和它记下的摩擦汇总到一个库里。设计见 [docs/009](../docs/009-evaluation.md)。

现在只有布局，harness 还没写。

```
evals/
  agent.md              给 agent 的协议：怎么做任务、怎么记摩擦
  plugins/
    mem.lua             摩擦与日志用的记忆插件，和自用的同一份
    eval.lua            运行记录 eval/run 与汇总投影，只装在汇总库里
  tasks/<id>/
    task.md             给 agent 的目标，只写要什么
    task.toml           harness 用的元数据：跑几次、超时、是否留作验收
    check.py            检查器：查库的状态，输出 {"passed", "failed"}
    seed/               可选：初始库的明文导出
  runs/                 运行产物，不进仓
```

## 一次运行（harness 要做的事）

1. 新建数据目录，装 `mem.lua`；有 `seed/` 就先导入。
2. 起 `synap-node serve`，把 agent 的 MCP 指到它，提示词是 `agent.md` + `task.md`。
3. 等 agent 结束或超时，保存它的完整轨迹。
4. 对还在跑的节点执行 `check.py`。
5. 停节点，`synap-node export` 到 `runs/<run>/export/`。
6. 汇总：往汇总库写一条 `eval/run`（结果、没通过的检查、从轨迹数出的指标），把 export 里的 `mem/note` 按差异导入汇总库。

## 汇总库里怎么看

```bash
synap-node rows --projection eval/by_version --key '["<commit>"]'   # 一轮的全部结果
synap-node rows --projection eval/by_task --key '["grades-basic"]'  # 一个任务跨版本的历史
synap-node rows --projection eval/failures                          # 没通过的运行
synap-node rows --projection mem/by_kind --key '["friction"]'       # 所有摩擦
```
