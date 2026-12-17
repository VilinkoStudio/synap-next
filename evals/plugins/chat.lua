-- 各处的 AI 对话存档：chat/session（一轮会话） + chat/message（一条消息）。
--
-- 对 harness 的取舍：
-- harness 的 SessionEvent 是 append-only 日志，Surface/deriveMessages 是投影；
-- 在 Synap 里“不变的流”已经由 Block DAG + heads 承担，所以这里不给每个
-- event 建实体。只有需要独立身份的才做实体：会话和消息。
-- turn/step/request 退化成消息上的字段，排序由投影的 key 承担；
-- compaction 摘要就是一条 reply_to 指回旧消息的新消息 + 旧消息标 hidden。
--
-- 用法：
-- 先建会话，再逐条追加消息；读用投影，不读实体链：
-- synap-node create --schema chat/session@1 --args '{"title":"...","source":"claude-code"}'
-- synap-node create --schema chat/message@1 --args '{"session":"<id>","role":"user","text":"..."}'
-- synap-node rows --projection chat/transcript --key '[{"$ref":"<session-id>"}]'

plugin "chat" { api = 1 }

trait "chat/Session@1" {
  read = { source = "text", status = "text" },
  write = { set_status = { args = { status = "text" } } },
  doc = "一次 AI 会话：来源与状态。时间/标题走 std/Temporal 与 std/Titled。",
}

trait "chat/Message@1" {
  read = { session = "ref", role = "text", body = "text", turn = "i64?", step = "i64?" },
  doc = "会话里的一条消息：role 取 user/assistant/tool/system/developer；hidden 为 true 时不在任何投影里（失败尝试、被摘要遮蔽的旧消息），但实体保留可审。",
}

schema "chat/session" {
  compose = {
    title = "std/Title@1",
    body = "std/Text@1?",
    time = "std/Time@1?",
    tags = "std/Tags@1?",
    members = "std/Members@1",
  },
  fields = {
    source = "text",
    status = "text",
    model = "text?",
    external_id = "text?",
  },
  args = {
    title = "text",
    source = "text?",
    model = "text?",
    status = "text?",
    external_id = "text?",
    system = "text?",
    tags = "[text]?",
  },
  construct = function(args, ctx)
    return {
      title = args.title,
      body = args.system or "",
      members = {},
      tags = args.tags,
      source = args.source or "unknown",
      status = args.status or "open",
      model = args.model,
      external_id = args.external_id,
      at = ctx.now,
    }
  end,
  doc = "一次 AI 会话：标题 + 可选 system 提示（放 body）+ 时间 + 标签 + 成员（消息由导入脚本反向登记）。source 如 claude-code/web-claude/dsh；external_id 存原平台的 session id，用于幂等去重。",
}

impl "chat/Session@1" {
  schema = "chat/session@1",
  extract = function(r)
    return { source = r.source, status = r.status }
  end,
  set_status = function(r, a)
    r.status = a.status
    return r
  end,
}

schema "chat/message" {
  compose = {
    body = "std/Text@1",
    time = "std/Time@1?",
    tags = "std/Tags@1?",
  },
  fields = {
    session = "ref",
    role = "text",
    turn = "i64?",
    step = "i64?",
    orig_at_ms = "i64?",
    call_id = "text?",
    name = "text?",
    hidden = "bool?",
    reply_to = "[ref]?",
    usage = "any?",
    meta = "any?",
  },
  args = {
    session = "text",
    role = "text",
    text = "text",
    turn = "i64?",
    step = "i64?",
    orig_at_ms = "i64?",
    call_id = "text?",
    name = "text?",
    hidden = "bool?",
    reply_to = "[text]?",
    tags = "[text]?",
    usage = "any?",
    meta = "any?",
  },
  construct = function(args, ctx)
    local reply = nil
    if args.reply_to ~= nil then
      reply = {}
      for i, id in ipairs(args.reply_to) do
        reply[i] = synap.ref(id)
      end
    end
    return {
      body = args.text,
      session = synap.ref(args.session),
      role = args.role,
      turn = args.turn,
      step = args.step,
      orig_at_ms = args.orig_at_ms,
      call_id = args.call_id,
      name = args.name,
      hidden = args.hidden,
      reply_to = reply,
      usage = args.usage,
      meta = args.meta,
      tags = args.tags,
      at = ctx.now,
    }
  end,
  doc = "一条消息：session 指回所属会话（内核唯一的 ref 关系）；role 不校验，未来的新 role 自动兼容；orig_at_ms 存原平台时间戳（排序与去重用），at 存入库时间；reply_to 存血缘（tool 结果指回 call、摘要指回被遮蔽的消息），对应 harness 的 sourceEventSeqs。",
}

impl "chat/Message@1" {
  schema = "chat/message@1",
  extract = function(r)
    if r.hidden == true then
      return nil
    end
    return { session = r.session, role = r.role, body = r.body, turn = r.turn, step = r.step }
  end,
}

-- 会话列表：新到旧。key 取负的入库时间。
projection "chat/sessions" {
  from = "chat/Session@1",
  map = function(t)
    local at = t.Temporal and t.Temporal.at
    local ms = at and at.physical_ms or 0
    return { -ms }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
      source = t.Session.source,
      status = t.Session.status,
      at_ms = ms,
    }
  end,
  index = true,
}

-- 某会话的 transcript：key 首分量是 session，直接按此前缀 range。
-- 用法：rows --key '[{"$ref":"<session-id>"}]'；turn/step 缺席按 0。
projection "chat/transcript" {
  from = "chat/Message@1",
  map = function(t)
    local turn = t.Message.turn or 0
    local step = t.Message.step or 0
    return { t.Message.session, turn, step }, {
      id = t.id,
      role = t.Message.role,
      body = t.Message.body,
      turn = turn,
      step = step,
    }
  end,
  index = true,
}
