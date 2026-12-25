-- 项目情景：同一条流里混排用户原文、待办和既有记忆。
-- 成员有两条来路：Context.members 手工加入，以及 mem 主题与 space.subject 相同。
-- 两条路按带类型的 (context, target) 去重；主题或挂载变化时旧路径撤回。

plugin "project" { api = 1 }

trait "project/Stream@1" {
  -- @1 允许已安装的必填字段转为可选；提取器不再返回界面描述。
  read = { subject = "text", tabs = "[map]?", actions = "[map]?" },
  doc = "项目情景：主题。页签与新建入口由 project/book@1 视图声明。",
}

schema "project/space" {
  compose = {
    title = "std/Title@1",
    body = "std/Text@1",
    members = "std/Members@1",
  },
  fields = { subject = "text" },
  args = { title = "text", subject = "text", members = "[ref]?" },
  construct = function(args)
    return {
      title = args.title,
      body = "",
      subject = args.subject,
      members = args.members or {},
    }
  end,
  doc = "项目情景：标题 + 主题 + 成员。主题用于自动收录同 subject 的记忆；成员表可再手工加入任意记录。",
}

impl "std/Context@1" {
  schema = "project/space@1",
  extract = function(r)
    return { members = r.members or {} }
  end,
  set_members = function(r, a)
    r.members = a.members
    return r
  end,
  add_member = function(r, a)
    local members = r.members or {}
    for i = 1, #members do
      if members[i].id == a.member.id then return r end
    end
    table.insert(members, a.member)
    r.members = members
    return r
  end,
  remove_member = function(r, a)
    local members = r.members or {}
    local kept = {}
    for i = 1, #members do
      if members[i].id ~= a.member.id then kept[#kept + 1] = members[i] end
    end
    r.members = kept
    return r
  end,
}

impl "project/Stream@1" {
  schema = "project/space@1",
  extract = function(r)
    local subject = r.subject
    if type(subject) ~= "string" then
      subject = ""
    end
    return { subject = subject }
  end,
}

-- 情景发出两类带类型的来源键：手工成员 {'id', member_ref}，主题 {'subject', subject_text}。
projection "project/spaces" {
  from = "project/Stream@1",
  flat_map = function(t)
    local function is_ref(value)
      return type(value) == "table" and value.__synap == "ref" and type(value.id) == "string"
    end
    local rows = {}
    local seen = {}
    local members = t.Context and t.Context.members or {}
    if type(members) == "table" then
      for i = 1, #members do
        local member = members[i]
        if is_ref(member) and not seen[member.id] then
          seen[member.id] = true
          rows[#rows + 1] = { key = { "id", member }, value = { context = t.id } }
        end
      end
    end
    local subject = t.Stream and t.Stream.subject
    if type(subject) == "string" and subject ~= "" then
      rows[#rows + 1] = { key = { "subject", subject }, value = { context = t.id } }
    end
    return rows
  end,
  index = false,
}

-- 普通记录、旧随手记、记忆与勾选都从能力并集进入。覆盖值只带轻量 Trait，长正文改摘要。
projection "project/items" {
  from = {
    "mem/Recall@1",
    "std/HasText@1",
    "std/Titled@1",
    "std/Checkable@1",
    "std/AttachedTo@1",
    "std/Attributes@1",
  },
  map = function(t)
    local function clip(text, max)
      if type(text) ~= "string" then return "" end
      if #text <= max then return text end
      local cut = max
      while cut > 0 do
        local byte = string.byte(text, cut + 1)
        if byte == nil or byte < 0x80 or byte >= 0xC0 then break end
        cut = cut - 1
      end
      return string.sub(text, 1, cut)
    end
    local function is_ref(value)
      return type(value) == "table" and value.__synap == "ref" and type(value.id) == "string"
    end
    local function created_ms(id)
      if not is_ref(id) then return 0 end
      local hex = string.gsub(id.id, "%-", "")
      if #hex < 12 then return 0 end
      local stamp = tonumber(string.sub(hex, 1, 12), 16)
      if type(stamp) ~= "number" then return 0 end
      return stamp
    end
    local traits = {}
    if t.Titled then traits["std/Titled@1"] = t.Titled end
    if t.Checkable then traits["std/Checkable@1"] = t.Checkable end
    if t.Tagged then traits["std/Tagged@1"] = t.Tagged end
    if t.AttachedTo then traits["std/AttachedTo@1"] = t.AttachedTo end
    if t.Recall then traits["mem/Recall@1"] = t.Recall end

    local excerpt = nil
    if t.HasText and type(t.HasText.body) == "string" then
      local body = t.HasText.body
      if #body <= 160 then
        traits["std/HasText@1"] = t.HasText
      else
        excerpt = clip(body, 160)
      end
    end

    local title = nil
    if t.Titled and type(t.Titled.title) == "string" and t.Titled.title ~= "" then
      title = t.Titled.title
    end

    local at_ms = created_ms(t.id)
    if t.Recall and type(t.Recall.at_ms) == "number" then
      at_ms = t.Recall.at_ms
    end

    local kind = nil
    local mem_subject = nil
    if t.Recall then
      if type(t.Recall.kind) == "string" then kind = t.Recall.kind end
      if type(t.Recall.subject) == "string" and t.Recall.subject ~= "" then
        mem_subject = t.Recall.subject
      end
    end

    local subject = nil
    if t.AttachedTo and is_ref(t.AttachedTo.subject) then
      subject = t.AttachedTo.subject
    end

    local attributes = t.Attributes and t.Attributes.attributes or {}
    local labels = {
      fact = "事实", decision = "决策", pref = "偏好", log = "日志",
      friction = "摩擦", todo = "待办", idea = "想法",
    }
    local attachment_only = subject ~= nil and t.Titled == nil and t.HasText == nil and t.Recall == nil

    return { t.id }, {
      id = t.id,
      at_ms = at_ms,
      kind_label = labels[kind],
      source = is_ref(attributes.source) and attributes.source or nil,
      kind = kind,
      schema = t.schema,
      title = title,
      excerpt = excerpt,
      traits = traits,
      subject = subject,
      previous = is_ref(attributes.previous) and attributes.previous or nil,
      mem_subject = mem_subject,
      attachment_only = attachment_only,
    }
  end,
  index = false,
}

-- 记录页：条目发出自身 id，记忆再发主题。不把挂载来源算进 feed。
projection "project/feed_paths" {
  from = { projection = "project/items" },
  flat_map = function(t)
    local item = t.value
    if type(item) ~= "table" or item.attachment_only then
      return {}
    end
    local rows = { { key = { "id", item.id }, value = { id = item.id } } }
    if type(item.mem_subject) == "string" and item.mem_subject ~= "" then
      rows[#rows + 1] = { key = { "subject", item.mem_subject }, value = { id = item.id } }
    end
    return rows
  end,
  index = false,
}

projection "project/feed_hits" {
  from = { projection = "project/spaces" },
  join = { projection = "project/feed_paths", on = 2 },
  map = function(t)
    local id = t.right.value.id
    local context = t.left.value.context
    return { id }, { id = id, context = context }
  end,
  distinct = true,
  index = false,
}

projection "project/feed" {
  from = { projection = "project/feed_hits" },
  join = { projection = "project/items", on = 1 },
  map = function(t)
    local item = t.right.value
    local context = t.left.value.context
    return { context, -item.at_ms, item.id }, {
      id = item.id, context = context, at_ms = item.at_ms,
      kind = item.kind, kind_label = item.kind_label, schema = item.schema,
      title = item.title, excerpt = item.excerpt, traits = item.traits,
      subject = item.subject, previous = item.previous, source = item.source,
    }
  end,
  index = true,
}

projection "project/open_checks" {
  from = { projection = "project/items" },
  filter = function(t)
    local traits = t.value and t.value.traits
    local check = type(traits) == "table" and traits["std/Checkable@1"] or nil
    return type(check) == "table" and check.done == false
  end,
  map = function(t)
    return { t.value.id }, t.value
  end,
  index = false,
}

-- 未完成勾选：自身 id，以及一跳挂载来源。
projection "project/open_paths" {
  from = { projection = "project/open_checks" },
  flat_map = function(t)
    local item = t.value
    local rows = { { key = { item.id }, value = { id = item.id } } }
    if item.subject and item.id and item.subject.id ~= item.id.id then
      rows[#rows + 1] = { key = { item.subject }, value = { id = item.id } }
    end
    return rows
  end,
  index = false,
}

projection "project/open_hits" {
  from = { projection = "project/feed_hits" },
  join = { projection = "project/open_paths", on = 1 },
  map = function(t)
    local id = t.right.value.id
    local context = t.left.value.context
    return { id }, { id = id, context = context }
  end,
  distinct = true,
  index = false,
}

projection "project/open" {
  from = { projection = "project/open_hits" },
  join = { projection = "project/open_checks", on = 1 },
  map = function(t)
    local item = t.right.value
    local context = t.left.value.context
    return { context, -item.at_ms, item.id }, {
      id = item.id, context = context, at_ms = item.at_ms,
      kind = item.kind, kind_label = item.kind_label, schema = item.schema,
      title = item.title, excerpt = item.excerpt, traits = item.traits,
      subject = item.subject, previous = item.previous, source = item.source,
    }
  end,
  index = true,
}

projection "project/decisions" {
  from = { projection = "project/feed" },
  filter = function(t)
    return t.value and t.value.kind == "decision"
  end,
  map = function(t)
    return t.key, t.value
  end,
  index = true,
}

view "project/book@1" {
  match = { schema = "project/space@1", traits = { "std/Titled@1", "std/Context@1", "project/Stream@1" } },
  slot = "root",
  density = { "page" },
  label = "项目",
  render = ui.col({ align = "stretch" }, {
    ui.section({ title = "记录" }, ui.container({
      projection = "project/feed", key_prefix = ui.param("entity_ref"),
      lens = "tab", item_density = "row",
    })),
    ui.section({ title = "未解决" }, ui.container({
      projection = "project/open", key_prefix = ui.param("entity_ref"),
      lens = "tab", item_density = "row",
    })),
    ui.section({ title = "决策" }, ui.container({
      projection = "project/decisions", key_prefix = ui.param("entity_ref"),
      lens = "tab", item_density = "row",
    })),
    ui.button({
      label = "决策",
      on_tap = ui.construct("mem/note@1", {
        text = ui.param("input"), kind = "decision", subject = ui.get("Stream.subject"),
      }),
    }),
    ui.button({
      label = "摩擦",
      on_tap = ui.construct("mem/note@1", {
        text = ui.param("input"), kind = "friction", subject = ui.get("Stream.subject"),
      }),
    }),
    ui.button({
      label = "待办",
      on_tap = ui.construct("mem/note@1", {
        text = ui.param("input"), kind = "todo", subject = ui.get("Stream.subject"),
      }),
    }),
  }),
  doc = "项目页：三个页签分别嵌入记录、未解决与决策流，并提供决策、摩擦、待办的预填新建。",
}
