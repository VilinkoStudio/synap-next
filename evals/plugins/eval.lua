-- 评测记录。一条 run = 某个任务在某个版本上的一次运行：检查器判的结果，加上从轨迹里数出来的指标。
-- 由 harness 写入汇总库，agent 不写它；agent 的感想写成 mem/note（见 evals/agent.md）。

plugin "eval" { api = 1 }

trait "eval/Run@1" {
  read = {
    task = "text", attempt = "i64", version = "text", agent = "text",
    passed = "bool", at_ms = "i64",
    tool_calls = "i64?", tool_errors = "i64?", tokens = "i64?", duration_ms = "i64?",
  },
  doc = "一次评测运行的结果与指标",
}

schema "eval/run" {
  compose = { title = "std/Title@1", body = "std/Text@1", tags = "std/Tags@1?" },
  fields = {
    task = "text", attempt = "i64", version = "text", agent = "text",
    passed = "bool", at_ms = "i64",
    tool_calls = "i64?", tool_errors = "i64?", tokens = "i64?", duration_ms = "i64?",
  },
  args = {
    task = "text", attempt = "i64", version = "text", agent = "text", passed = "bool",
    failed_checks = "text?",
    tool_calls = "i64?", tool_errors = "i64?", tokens = "i64?", duration_ms = "i64?",
    tags = "[text]?",
  },
  construct = function(args, ctx)
    local verdict = args.passed and "pass" or "fail"
    return {
      title = args.task .. " #" .. args.attempt .. " " .. verdict .. " @" .. args.version,
      body = args.failed_checks or "",
      tags = args.tags,
      task = args.task, attempt = args.attempt, version = args.version, agent = args.agent,
      passed = args.passed, at_ms = ctx.now.physical_ms,
      tool_calls = args.tool_calls, tool_errors = args.tool_errors,
      tokens = args.tokens, duration_ms = args.duration_ms,
    }
  end,
  doc = "一次评测运行：标题是摘要，正文是没通过的检查",
}

impl("eval/Run@1", "eval/run@1", {
  extract = function(r)
    return {
      task = r.task, attempt = r.attempt, version = r.version, agent = r.agent,
      passed = r.passed, at_ms = r.at_ms,
      tool_calls = r.tool_calls, tool_errors = r.tool_errors,
      tokens = r.tokens, duration_ms = r.duration_ms,
    }
  end,
})

-- 按版本看一轮：`rows --key '["<commit>"]'`，同一版本下按任务排。
projection "eval/by_version" {
  from("eval/Run@1")
    :map(function(t)
      local r = t.Run
      return { r.version, r.task, r.attempt }, {
        id = t.id, task = r.task, attempt = r.attempt, version = r.version, agent = r.agent,
        passed = r.passed, tool_calls = r.tool_calls, tool_errors = r.tool_errors,
        tokens = r.tokens, duration_ms = r.duration_ms,
        failed = t.HasText and t.HasText.body or "",
      }
    end)
    :index()
}

-- 按任务看历史：`rows --key '["grades-basic"]'`，新到旧，版本之间直接对比。
projection "eval/by_task" {
  from("eval/Run@1")
    :map(function(t)
      local r = t.Run
      return { r.task, -r.at_ms }, {
        id = t.id, task = r.task, attempt = r.attempt, version = r.version, agent = r.agent,
        passed = r.passed, tool_calls = r.tool_calls, tool_errors = r.tool_errors,
        tokens = r.tokens, duration_ms = r.duration_ms,
        failed = t.HasText and t.HasText.body or "",
      }
    end)
    :index()
}

-- 没通过的运行，新到旧。
projection "eval/failures" {
  from("eval/Run@1")
    :filter(function(t) return not t.Run.passed end)
    :map(function(t)
      local r = t.Run
      return { -r.at_ms }, {
        id = t.id, task = r.task, attempt = r.attempt, version = r.version, agent = r.agent,
        passed = r.passed, tool_calls = r.tool_calls, tool_errors = r.tool_errors,
        tokens = r.tokens, duration_ms = r.duration_ms,
        failed = t.HasText and t.HasText.body or "",
      }
    end)
    :index()
}
