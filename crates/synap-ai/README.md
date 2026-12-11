# synap-ai

Synap 的 agent 运行时。它把"模型 + 工具"这一层收在一个包里，但**不属于内核**：
`synap-core/store/runtime/http/node` 都不依赖它，agent 只是一个普通调用方。

```
synap-tools   工具契约：ToolHost trait、八个工具的 DTO 与 JSON Schema
synap-ai      本轮循环：ChatModel trait、Rig 适配、prompt、事件、轨迹
synap-eval    评测二进制：`synap-eval batch` 按场景跑分阶段会话
```

## 边界

* **不碰内核。** 工具经 `synap_tools::ToolHost` 调用；`HttpToolHost` 走节点 HTTP，
  `LibraryToolHost` 直接走进程内 `synap_surface::Library`（给原生 FFI 与节点内后台 Worker 共用）。
  没有直接读 store 的第二条路。
* **模型在 trait 后面。** `ChatModel` 只有一次补全；Rig 只在 `rig_model.rs` 出现。
* **策略在 `PolicyToolHost` 装饰器里。** 内核与循环本身不知道什么是摄入模式、创造模式或审阅门禁；
  这些由 `PolicyToolHost`（工具白名单、草稿强制、粘性草稿、`ApplyGate` 自动/人工审批）与
  `HarnessProfile` 装配完成。

## 模块能力

* `Agent`：单次任务循环（供评测与一次性调用）。
* `AgentSession`：多轮对话状态、粘性草稿（`active_draft`）与协作式取消。
* `LibraryToolHost`：基于 `synap_surface::Library` 的进程内 `ToolHost`（经 `spawn_blocking` 执行，不阻塞异步调度器）。
* `PolicyToolHost`：按 `ToolPolicy` 过滤工具面、禁止直写 `main`、按低风险阈值决定自动 `apply` 或拦截进人工审阅，并产出确定性的 `PolicyObservation`。
* `HarnessProfile` / `SceneContext` / `summarize_describe`：面向场景终端（`docs/013`）的 `Ingest` / `Create` / `Migrate` 装配与轻量目录预热。
* `SceneQueueWorker` / `QueueStore`：按场景串行、跨场景受限并发的异步队列消费器，带断网/限流指数退避与恢复续跑。

## 模型

`RigModel` 是 OpenAI-compatible 实现，接自定义网关（`--base-url`）或官方端点。
版本钉在 `rig-core = "=0.44.0"`：工作区工具链是 `nightly-2026-02-28`（1.95），
更新的 Rig 要求 1.97+。合并前若工具链升级，可以再往上抬。

## 用法

```bash
# 只连节点、自省，不调模型
cargo run -p synap-eval -- agent --url http://127.0.0.1:8790 --model unused --check

# 跑一个任务
export SYNAP_AI_API_KEY=...
cargo run -p synap-eval -- agent \
  --url http://127.0.0.1:8790 \
  --model gpt-4.1 \
  --base-url https://your-gateway.example/v1 \
  --system-prompt-file evals/agent.md \
  --prompt-file evals/tasks/grades-basic/task.md \
  --trace runs/grades-basic.jsonl
```

`--prompt` 省掉时从 stdin 读。系统提示默认**不嵌入 `describe`**：只给规则，要求模型
先自己调 `describe`。这样提示词不随插件变旧，评测量的也是"describe 够不够用"。

超时：`--model-timeout-s`（默认 120）与 `--tool-timeout-s`（默认 300）。模型超时会以
失败的 `AgentRun` 结束；工具超时按一次普通工具失败回到模型。

## 一次运行的事件

`AgentEvent` 逐条写 JSONL（`--trace`）：

```
{"type":"turn","turn":1}
{"type":"tool_call","id":"call_1","name":"describe","arguments":{}}
{"type":"tool_result","id":"call_1","name":"describe","ok":true,"output":"…"}
{"type":"text","text":"…"}
{"type":"done","text":"…","turns":2,"tool_calls":1,"input_tokens":…,"output_tokens":…}
{"type":"error","message":"…","turns":…,"tool_calls":…,"input_tokens":…,"output_tokens":…}
```

失败也带 `turns / tool_calls / tokens`，所以评测能统计失败的运行。`run_with_events`
总是返回 `AgentRun { outcome, error }`，不再在失败时丢掉指标。

## 还没做

* 宿主的 FFI 接入与场景终端界面（`synap-bridge` 与 `client/` 接线）。
* `std/terminal_entry@1` 队列插件与基于 `ToolHost` 的持久化 `QueueStore` 适配器。
* `:ask` 与 `jobs.claim/submit/fail`。
* 节点侧 `--trace`（与用哪个 agent 无关的调用指标）。
* 模型流式增量；当前是一轮一次完整回复。
* 端上小模型：`ChatModel` 可以由宿主实现，但跨 FFI 的流式回调还没设计。
