-- 记忆条目。一条 note 就是一条值得跨会话保留的观察：
-- fact（事实）、decision（决定）、pref（偏好）、log（这次做了什么）、friction（不趁手的点）、todo（还开着的线）。
--
-- 构造是一个普通函数：调用方只给 `args` 里声明的内容，`at_ms` 由写入时钟注入，
-- 可选组件（check）由 kind 决定，调用方写不到。

plugin "mem" { api = 1 }

trait "mem/Recall@1" {
  read = { kind = "text", at_ms = "i64", subject = "text?" },
  write = { set_subject = { args = { subject = "text?" } } },
  doc = "可按类别与主题检索的记忆条目；类别是开放文本，未列出的类别不会报错，只是不会被 mem/open 收录。",
}

schema "mem/note" {
  compose = {
    title = "std/Title@1",
    body  = "std/Text@1",
    tags  = "std/Tags@1?",
    check = "std/Check@1?",
  },
  fields = { kind = "text", at_ms = "i64", subject = "text?", source = "text?" },
  args = {
    title   = "text",
    text    = "text",
    kind    = "text?",
    subject = "text?",
    tags    = "[text]?",
    source  = "text?",
  },
  construct = function(args, ctx)
    local kind = args.kind or "fact"
    local record = {
      title   = args.title,
      body    = args.text,
      kind    = kind,
      at_ms   = ctx.now.physical_ms,
      subject = args.subject,
      source  = args.source,
    }
    if args.tags ~= nil then
      record.tags = args.tags
    end
    -- 需要跟踪是否解决的类别由 kind 决定：勾选组件在这里挂上。
    -- 调用方写不到它，构造之后也不会凭空出现。
    if kind == "todo" or kind == "friction" then
      record.done = false
    end
    return record
  end,
  doc = "一条记忆：类别 + 主题 + 标题 + 正文 + 可选标签与勾选。kind 建议取 fact/decision/pref/log/friction/todo/idea；只有 todo 与 friction 会带勾选，因而只有它们出现在 mem/open，其它类别照样进 mem/recent、mem/by_kind、mem/by_subject。source 可选，记这条来自哪（对话、文件、链接）。",
}

impl("mem/Recall@1", "mem/note@1", {
  extract = function(r)
    return { kind = r.kind, at_ms = r.at_ms, subject = r.subject }
  end,
  set_subject = function(r, a)
    r.subject = a.subject
    return r
  end,
})

-- 定义不能捕获文件顶层的 local，所以索引行的形状写在每个投影函数里面。
-- 截断停在 UTF-8 边界，避免索引里出现半个字符。

-- 全库最新。key 取负时间，升序读出来就是新到旧。
projection "mem/recent" {
  from("mem/Recall@1")
    :map(function(t)
      local function clip(text, max)
        if not text then return "" end
        if #text <= max then return text end
        local cut = max
        while cut > 0 do
          local byte = string.byte(text, cut + 1)
          if byte == nil or byte < 0x80 or byte >= 0xC0 then break end
          cut = cut - 1
        end
        return string.sub(text, 1, cut)
      end
      local body = t.HasText and t.HasText.body or ""
      return { -t.Recall.at_ms }, {
        id = t.id,
        kind = t.Recall.kind,
        subject = t.Recall.subject,
        at_ms = t.Recall.at_ms,
        title = t.Titled and t.Titled.title or "",
        tags = t.Tagged and t.Tagged.tags,
        excerpt = clip(body, 160),
        done = t.Checkable and t.Checkable.done,
      }
    end)
    :index()
}

-- 按类别：`rows --key '["fact"]'` 就是所有事实，新到旧。
projection "mem/by_kind" {
  from("mem/Recall@1")
    :map(function(t)
      local function clip(text, max)
        if not text then return "" end
        if #text <= max then return text end
        local cut = max
        while cut > 0 do
          local byte = string.byte(text, cut + 1)
          if byte == nil or byte < 0x80 or byte >= 0xC0 then break end
          cut = cut - 1
        end
        return string.sub(text, 1, cut)
      end
      local body = t.HasText and t.HasText.body or ""
      return { t.Recall.kind, -t.Recall.at_ms }, {
        id = t.id,
        kind = t.Recall.kind,
        subject = t.Recall.subject,
        at_ms = t.Recall.at_ms,
        title = t.Titled and t.Titled.title or "",
        tags = t.Tagged and t.Tagged.tags,
        excerpt = clip(body, 160),
        done = t.Checkable and t.Checkable.done,
      }
    end)
    :index()
}

-- 按主题（项目、仓库、人）：`rows --key '["synap-next"]'`。
projection "mem/by_subject" {
  from("mem/Recall@1")
    :map(function(t)
      local function clip(text, max)
        if not text then return "" end
        if #text <= max then return text end
        local cut = max
        while cut > 0 do
          local byte = string.byte(text, cut + 1)
          if byte == nil or byte < 0x80 or byte >= 0xC0 then break end
          cut = cut - 1
        end
        return string.sub(text, 1, cut)
      end
      local body = t.HasText and t.HasText.body or ""
      return { t.Recall.subject or "", -t.Recall.at_ms }, {
        id = t.id,
        kind = t.Recall.kind,
        subject = t.Recall.subject,
        at_ms = t.Recall.at_ms,
        title = t.Titled and t.Titled.title or "",
        tags = t.Tagged and t.Tagged.tags,
        excerpt = clip(body, 160),
        done = t.Checkable and t.Checkable.done,
      }
    end)
    :index()
}

-- 还开着的线：带了勾选组件且没勾上的记忆。
projection "mem/open" {
  from("mem/Recall@1")
    :filter(function(t) return t.Checkable and not t.Checkable.done end)
    :map(function(t)
      local function clip(text, max)
        if not text then return "" end
        if #text <= max then return text end
        local cut = max
        while cut > 0 do
          local byte = string.byte(text, cut + 1)
          if byte == nil or byte < 0x80 or byte >= 0xC0 then break end
          cut = cut - 1
        end
        return string.sub(text, 1, cut)
      end
      local body = t.HasText and t.HasText.body or ""
      return { -t.Recall.at_ms }, {
        id = t.id,
        kind = t.Recall.kind,
        subject = t.Recall.subject,
        at_ms = t.Recall.at_ms,
        title = t.Titled and t.Titled.title or "",
        tags = t.Tagged and t.Tagged.tags,
        excerpt = clip(body, 160),
        done = t.Checkable and t.Checkable.done,
      }
    end)
    :index()
}
