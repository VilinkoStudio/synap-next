# synap-ai

Synap 的 agent 运行时。它把"模型 + 工具"这一层收在一个包里，但**不属于内核**：
`synap-core/store/runtime/http/node` 都不依赖它，agent 只是一个普通调用方。

```
synap-tools   工具契约：ToolHost trait、七个工具的 DTO 与 JSON Schema
synap-ai      本轮循环：ChatModel trait、Rig 适配、prompt、事件、轨迹
synap-eval    评测目录里的二进制：`synap-eval agent` 对着节点跑一个 prompt
```

## 边界

* **不碰内核。** 工具经 `synap_tools::ToolHost` 调用；`HttpToolHost` 走节点 HTTP，
  宿主里的 AI 面板将来实现同一个 trait 走进程内调用。没有直接读 store 的第二条路。
* **模型在 trait 后面。** `ChatModel` 只有一次补全；Rig 只在 `rig_model.rs` 出现。
* **循环只管循环。** 审批、变更集、密钥、自动应用阈值都属于宿主，不在这个包里。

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

* 宿主的 FFI 接入与 AI 面板（`synap-bridge` 里加 `ai_*` 流式接口）。
* 变更集：`apply` / 撤销 / 审阅；现在 agent 直接调用 `call` / `construct`。
* `:ask` 与 `jobs.claim/submit/fail`。
* 节点侧 `--trace`（与用哪个 agent 无关的调用指标）。
* 模型流式增量；当前是一轮一次完整回复。
* 端上小模型：`ChatModel` 可以由宿主实现，但跨 FFI 的流式回调还没设计。
