-- 各处的 AI 对话存档：chat/session（一轮会话） + chat/message（一条消息）。
--
-- 对 harness 的取舍：
-- harness 的 SessionEvent 是 append-only 日志，Surface/deriveMessages 是投影；
-- 在 Synap 里“不变的流”已经由 Block DAG + heads 承担，所以这里不给每个
-- event 建实体。只有需要独立身份的才做实体：会话和消息。
-- turn/step/request 退化成消息上的字段，排序由投影的 key 承担；
-- compaction 摘要就是一条 reply_to 指回旧消息的新消息 + 旧消息标 hidden。
-- 会话之间的续接只认显式 continues_from，不从时间或来源推断。
-- previous 是来源顺序上的前一条消息，不是 reply_to 的血缘；
-- quoted_session 指向本条所引用的另一会话。
--
-- 用法：
-- 先建会话，再逐条追加消息；读用投影，不读实体链：
-- synap-node create --schema chat/session@1 --args '{"title":"...","source":"claude-code"}'
-- synap-node create --schema chat/message@1 --args '{"session":"<id>","role":"user","text":"..."}'
-- synap-node rows --projection chat/transcript --key '[{"$ref":"<session-id>"}]'
-- synap-node rows --projection chat/by_source --key '["claude-code","<external-id>"]'
-- synap-node rows --projection chat/continuations --key '[{"$ref":"<prior-session-id>"}]'
-- synap-node rows --projection chat/by_role --key '["user",{"$ref":"<session-id>"}]'

plugin "chat" { api = 1 }

trait "chat/Session@1" {
  read = {
    source = "text",
    status = "text",
    external_id = "text?",
    continues_from = "ref?",
  },
  write = {
    set_status = { args = { status = "text" } },
    set_continues_from = { args = { session = "ref?" } },
  },
  doc = "一次 AI 会话：来源、状态、原平台 external_id，以及可选的 continues_from（显式指向先前会话）。时间/标题走 std/Temporal 与 std/Titled。set_status 改状态；set_continues_from 的 session 是引用，给出则链接，缺席或空则解除。",
}

trait "chat/Message@1" {
  read = {
    session = "ref",
    role = "text",
    body = "text",
    turn = "i64?",
    step = "i64?",
    orig_at_ms = "i64?",
    previous = "ref?",
    quoted_session = "ref?",
  },
  doc = "会话里的一条消息：role 取 user/assistant/tool/system/developer。previous 是来源顺序上的前一条，不是 reply_to 的血缘；quoted_session 指向本条引用的另一会话；orig_at_ms 是原平台时间。hidden 为 true 时不进入任何投影（失败尝试、被摘要遮蔽的旧消息），但实体保留可审。",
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
    continues_from = "ref?",
  },
  args = {
    title = "text",
    source = "text?",
    model = "text?",
    status = "text?",
    external_id = "text?",
    continues_from = "text?",
    system = "text?",
    tags = "[text]?",
  },
  construct = function(args, ctx)
    local continues_from = nil
    if args.continues_from ~= nil then
      continues_from = synap.ref(args.continues_from)
    end
    return {
      title = args.title,
      body = args.system or "",
      members = {},
      tags = args.tags,
      source = args.source or "unknown",
      status = args.status or "open",
      model = args.model,
      external_id = args.external_id,
      continues_from = continues_from,
      at = ctx.now,
    }
  end,
  doc = "一次 AI 会话：标题 + 可选 system 提示（放 body，不进检索语料）+ 时间 + 标签 + 成员（消息由导入脚本反向登记）。source 如 claude-code/web-claude/dsh；external_id 存原平台的 session id，用于幂等去重。continues_from 可选，构造参数是先前会话的 UUID 文本（含批内绑定名解析后的字符串），不自动推断续接。",
}

impl "chat/Session@1" {
  schema = "chat/session@1",
  extract = function(r)
    return {
      source = r.source,
      status = r.status,
      external_id = r.external_id,
      continues_from = r.continues_from,
    }
  end,
  set_status = function(r, a)
    r.status = a.status
    return r
  end,
  set_continues_from = function(r, a)
    r.continues_from = a.session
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
    previous = "ref?",
    quoted_session = "ref?",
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
    previous = "text?",
    quoted_session = "text?",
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
    local previous = nil
    if args.previous ~= nil then
      previous = synap.ref(args.previous)
    end
    local quoted_session = nil
    if args.quoted_session ~= nil then
      quoted_session = synap.ref(args.quoted_session)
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
      previous = previous,
      quoted_session = quoted_session,
      usage = args.usage,
      meta = args.meta,
      tags = args.tags,
      at = ctx.now,
    }
  end,
  doc = "一条消息：session 指回所属会话；role 不校验，未来的新 role 自动兼容；orig_at_ms 存原平台时间戳（排序与去重用），at 存入库时间；reply_to 存血缘（tool 结果指回 call、摘要指回被遮蔽的消息），对应 harness 的 sourceEventSeqs。previous 与 quoted_session 可选，构造参数都是 UUID 文本（含批内绑定名解析后的字符串）：previous 是来源顺序上的前一条，不是 reply_to；quoted_session 指向本条引用的另一会话。",
}

impl "chat/Message@1" {
  schema = "chat/message@1",
  extract = function(r)
    if r.hidden == true then
      return nil
    end
    return {
      session = r.session,
      role = r.role,
      body = r.body,
      turn = r.turn,
      step = r.step,
      orig_at_ms = r.orig_at_ms,
      previous = r.previous,
      quoted_session = r.quoted_session,
    }
  end,
}

-- 显式检索语料：写了 Searchable 就不再回落到正文。
-- 会话只收标题和标签，system 提示留在 body，不进语料。
-- 隐藏消息返回空语料，避免正文仍被收进搜索；可见消息的语料是 body，标签沿用已有 tags。
impl "std/Searchable@1" {
  schema = "chat/session@1",
  extract = function(r)
    return { title = r.title, tags = r.tags }
  end,
}

impl "std/Searchable@1" {
  schema = "chat/message@1",
  extract = function(r)
    if r.hidden == true then
      return {}
    end
    return { corpus = r.body, tags = r.tags }
  end,
}

-- 会话列表：新到旧。key 取负的入库时间。
-- 覆盖值带上 external_id 与 continues_from，没有则缺席。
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
      external_id = t.Session.external_id,
      continues_from = t.Session.continues_from,
    }
  end,
  index = true,
}

-- 某会话的 transcript：key 首分量是 session，直接按此前缀 range。
-- 用法：rows --key '[{"$ref":"<session-id>"}]'；turn/step 缺席按 0。
-- 覆盖值带上 orig_at_ms、previous、quoted_session。隐藏消息没有 Message，不会出现。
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
      orig_at_ms = t.Message.orig_at_ms,
      previous = t.Message.previous,
      quoted_session = t.Message.quoted_session,
    }
  end,
  index = true,
}

-- 显式续接：前缀是 continues_from，行是后续会话的 id 与 title。未链接的会话不进入。
projection "chat/continuations" {
  from = "chat/Session@1",
  map = function(t)
    local prior = t.Session.continues_from
    if prior == nil then
      return nil
    end
    return { prior }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
    }
  end,
  index = true,
}

-- 导入器按来源与原平台 id 找会话。没有 external_id 的不收录。
projection "chat/by_source" {
  from = "chat/Session@1",
  filter = function(t)
    return t.Session.external_id ~= nil
  end,
  map = function(t)
    return { t.Session.source, t.Session.external_id }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
    }
  end,
  index = true,
}

-- 按角色回忆：前缀是 role、session、turn、step。id 是顶层实体引用，供按此范围召回。
-- 隐藏消息不进入。turn/step 缺席按 0，与 transcript 对齐。
projection "chat/by_role" {
  from = "chat/Message@1",
  map = function(t)
    local turn = t.Message.turn or 0
    local step = t.Message.step or 0
    return { t.Message.role, t.Message.session, turn, step }, {
      id = t.id,
      session = t.Message.session,
      role = t.Message.role,
      turn = turn,
      step = step,
    }
  end,
  index = true,
}
