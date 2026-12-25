plugin "synap.workspace" { api = 1 }

schema "synap.workspace/note" {
  compose = { title = "std/Title@1", body = "std/Text@1" },
  args = { title = "text", text = "text" },
  construct = function(a) return { title = a.title, body = a.text } end,
  doc = "随手记",
}

projection "synap.workspace/contexts" {
  from = "std/Context@1",
  map = function(t)
    local title = t.Titled and t.Titled.title or ""
    local body = t.HasText and t.HasText.body or ""
    local tags = (t.Tagged and t.Tagged.tags and #t.Tagged.tags > 0) and t.Tagged.tags or nil
    local member_count = #(t.Context.members or {})
    return { title, t.id }, {
      id = t.id,
      title = title,
      body = body,
      tags = tags,
      member_count = member_count,
    }
  end,
  index = true,
}

-- 成员由情景维护；键带成员位置，改名不重写任何情景。
projection "synap.workspace/members" {
  from = "std/Context@1",
  flat_map = function(t)
    local rows = {}
    for position, member in ipairs(t.Context.members or {}) do
      rows[position] = { key = { t.id, position }, value = { id = member, context = t.id } }
    end
    return rows
  end,
  index = true,
}

-- 具名引用预览：展示层按可见 ID 成组订阅。只发布完整的 Trait 值；
-- 长正文只给 UTF-8 安全的摘要，不冒充 HasText，也不把整篇复制进索引。
projection "synap.workspace/previews" {
  from = { "std/Titled@1", "std/HasText@1", "std/Checkable@1", "std/Tagged@1", "std/AttachedTo@1" },
  map = function(t)
    local traits = {
      ["std/Titled@1"] = t.Titled,
      ["std/Checkable@1"] = t.Checkable,
      ["std/Tagged@1"] = t.Tagged,
      ["std/AttachedTo@1"] = t.AttachedTo,
    }
    local excerpt
    if t.HasText then
      local body = t.HasText.body
      if #body <= 160 then
        traits["std/HasText@1"] = t.HasText
      else
        local n = 161
        while string.byte(body, n) >= 0x80 and string.byte(body, n) < 0xc0 do n = n - 1 end
        excerpt = string.sub(body, 1, n - 1)
      end
    end
    return { t.id }, { id = t.id, schema = t.schema, traits = traits, excerpt = excerpt }
  end,
  index = true,
}

projection "synap.workspace/todos" {
  from = "std/Checkable@1",
  filter = function(t) return not t.Checkable.done end,
  map = function(t)
    local title = t.Titled and t.Titled.title or ""
    local tags = (t.Tagged and t.Tagged.tags and #t.Tagged.tags > 0) and t.Tagged.tags or nil
    local at_ms = (t.Temporal and t.Temporal.at and t.Temporal.at.physical_ms) or 0
    local sort_key = (at_ms ~= 0) and (-at_ms) or 0
    return { sort_key, t.id }, {
      id = t.id,
      title = title,
      done = false,
      subject = t.AttachedTo and t.AttachedTo.subject,
      tags = tags,
      at_ms = at_ms,
    }
  end,
  index = true,
}

-- 按成员查所属情景；清单连接与检索共用同一份反向索引。
projection "synap.workspace/contexts_by_member" {
  from = { projection = "synap.workspace/members" },
  map = function(row)
    return { row.value.id }, { context = row.value.context }
  end,
  index = true,
}

projection "synap.workspace/todo_paths" {
  from = { projection = "synap.workspace/todos" },
  flat_map = function(row)
    local b = row.value
    local paths = { { key = { b.id }, value = { id = b.id } } }
    if b.subject and b.subject.id ~= b.id.id then
      paths[2] = { key = { b.subject }, value = { id = b.id } }
    end
    return paths
  end,
  index = false,
}

-- 一项待办既可能是直接成员，也可能挂在成员下面。去重只看这两个身份。
projection "synap.workspace/todo_contexts" {
  from = { projection = "synap.workspace/contexts_by_member" },
  join = { projection = "synap.workspace/todo_paths", on = 1 },
  map = function(pair)
    return { pair.right.value.id }, { context = pair.left.value.context }
  end,
  distinct = true,
  index = false,
}

projection "synap.workspace/todo_display" {
  from = { projection = "synap.workspace/todos" },
  map = function(row) return { row.value.id }, row.value end,
  index = false,
}

projection "synap.workspace/context_todos" {
  from = { projection = "synap.workspace/todo_contexts" },
  join = { projection = "synap.workspace/todo_display", on = 1 },
  map = function(pair)
    local todo = pair.right.value
    todo.context = pair.left.value.context
    return { todo.context, todo.id }, todo
  end,
  index = true,
}

projection "synap.workspace/attention" {
  from = "std/Attention@1",
  filter = function(t) return t.Attention.reason ~= "" and not (t.Checkable and t.Checkable.done) end,
  map = function(t)
    return { t.Attention.since.physical_ms }, { id = t.id, title = t.Titled and t.Titled.title or "", reason = t.Attention.reason }
  end,
  index = true,
}

-- One entity per user-facing page. Its entity ID is also its navigation ID.
trait "synap.workspace/Page@2" {
  read = {
    title = "text",
    position = "i64",
    listed = "bool",
    view_id = "text?",
    window = "text?",
    icon = "text?",
    projection = "text?",
    entity = "ref?",
    prefix = "[any]?",
  },
  write = {
    set_listed = { args = { listed = "bool" } },
    set_position = { args = { position = "i64" } },
    set_icon = { args = { icon = "text" } },
  },
}

schema "synap.workspace/page@2" {
  compose = { title = "std/Title@1" },
  fields = {
    position = "i64",
    listed = "bool",
    view_id = "text?",
    window = "text?",
    icon = "text?",
    projection = "text?",
    entity = "ref?",
    prefix = "[any]?",
  },
  args = {
    title = "text",
    position = "i64?",
    listed = "bool?",
    view_id = "text?",
    window = "text?",
    icon = "text?",
    projection = "text?",
    entity = "ref?",
    prefix = "[any]?",
  },
  construct = function(a)
    if not a.title:match("%S") then error("page requires title") end
    if (a.projection == nil) == (a.entity == nil) then
      error("page needs exactly one of projection or entity")
    end
    if a.projection and not a.projection:match("%S") then error("page requires projection name") end
    if a.window and (a.window ~= "today" or a.projection ~= "sys/timeline" or a.prefix) then
      error("page window requires sys/timeline without a prefix")
    end
    if a.prefix then
      if not a.projection then error("page prefix requires projection") end
      for _, part in ipairs(a.prefix) do
        local kind = type(part)
        if not (kind == "string" or kind == "boolean" or
                (kind == "number" and part % 1 == 0) or
                (kind == "table" and part.__synap == "ref")) then
          error("page prefix parts must be integers, text, booleans, or refs")
        end
      end
      if #a.prefix == 0 then a.prefix = nil end
    end
    a.position = a.position or 0
    a.listed = a.listed ~= false
    return a
  end,
  -- 旧页只有投影来源。旧 tags 分区不再是页面字段；保留用户选定的目标和顺序。
  upgrade = function(r)
    if r.window == "" then r.window = nil end
    if (r.projection == nil) == (r.entity == nil) or
       (r.projection and not r.projection:match("%S")) or
       (r.prefix and not r.projection) or
       (r.window and (r.window ~= "today" or r.projection ~= "sys/timeline" or r.prefix)) then
      error("invalid page source")
    end
    return r
  end,
  doc = "工作区入口。projection 或 entity 二选一；prefix 只给投影页，window 只把 sys/timeline 限制为 today。页面不参与搜索。",
}

impl "synap.workspace/Page@2" {
  schema = "synap.workspace/page@2",
  extract = function(r)
    -- 旧头或导入记录可能没有经过当前构造器，单条坏来源不能破坏整个目录。
    if (r.projection == nil) == (r.entity == nil) or
       (r.projection and not r.projection:match("%S")) or
       (r.prefix and not r.projection) or
       (r.window and (r.window ~= "today" or r.projection ~= "sys/timeline" or r.prefix)) then
      return nil
    end
    if r.prefix then
      for _, part in ipairs(r.prefix) do
        local kind = type(part)
        if not (kind == "string" or kind == "boolean" or
                (kind == "number" and part % 1 == 0) or
                (kind == "table" and part.__synap == "ref")) then return nil end
      end
    end
    return r
  end,
  set_listed = function(r, a) r.listed = a.listed return r end,
  set_position = function(r, a) r.position = a.position return r end,
  -- 空字符串清掉入口图标，回到缺省。只改页面自己，不动目标实体。
  set_icon = function(r, a)
    if a.icon == "" then r.icon = nil else r.icon = a.icon end
    return r
  end,
}

-- 保护边界：页面是导航用的系统对象，不是检索语料。空 `Searchable` 就是作者显式
-- 声明的“不参与搜索”（见 `std/Searchable@1`），比按 Schema 名字前缀排除更牢靠：
-- 改名不会漏，业务 Schema 也不会因为叫了 `synap.*` 就被藏起来。它与页面的
-- `listed` 是两件事：`listed` 管侧栏里的业务可见性，这里管搜索语料。
impl "std/Searchable@1" {
  schema = "synap.workspace/page@2",
  extract = function(r)
    return {}
  end,
}

-- 旧库一次性登记既有情景页的完成标记。Schema 名以 page 开头，不进时间线和检索。
schema "synap.workspace/page_migration" {
  fields = { version = "i64" },
  args = { version = "i64" },
  construct = function(a) return { version = a.version } end,
  doc = "内部标记：旧库已完成既有情景的实体页登记。",
}

projection "synap.workspace/all_pages" {
  from = "synap.workspace/Page@2",
  map = function(t)
    local page = t.Page
    page.id = t.id
    return { page.position, t.id }, page
  end,
  index = true,
}

projection "synap.workspace/pages" {
  from = { projection = "synap.workspace/all_pages" },
  filter = function(row) return row.value.listed end,
  map = function(row) return { row.value.position, row.value.id }, row.value end,
  index = true,
}

-- 指向实体的页面，按目标引用建键。投影页没有 entity，不进这条流。
projection "synap.workspace/entity_pages" {
  from = { projection = "synap.workspace/all_pages" },
  filter = function(row) return row.value.entity ~= nil end,
  map = function(row)
    return { row.value.entity }, {
      id = row.value.id,
      entity = row.value.entity,
      title = row.value.title,
      position = row.value.position,
    }
  end,
  -- 删除目标时按引用反查所有页面，包含隐藏入口。
  index = true,
}

-- 按类型化引用连接，只带情景原名；入口可另取别名。
projection "synap.workspace/context_ids" {
  from = { projection = "synap.workspace/contexts" },
  map = function(row) return { row.value.id }, { id = row.value.id, title = row.value.title } end,
  index = false,
}

-- 指向具备 std/Context@1 的实体页，含隐藏。普通投影页和指向非情景的页不在此列。
projection "synap.workspace/context_pages" {
  from = { projection = "synap.workspace/entity_pages" },
  join = { projection = "synap.workspace/context_ids", on = 1 },
  map = function(pair)
    local page = pair.left.value
    return { page.position, page.id }, {
      id = page.id,
      entity = page.entity,
      title = page.title,
      context_title = pair.right.value.title,
    }
  end,
  index = true,
}

-- 有标题的独立待办。保留 v1 的 subject 字段和显式实现；仅给原文加勾选用 std/check。
schema "synap.workspace/todo" {
  compose = { title = "std/Title@1", check = "std/Check@1" },
  fields = { subject = "ref?" },
  args = { title = "text", subject = "ref?" },
  -- 从当前实体新建待办的入口元数据。宿主校验，不是命令。
  entry = { label = "基于此新建待办", subject = "subject", prefill = "title" },
  construct = function(a)
    return { title = a.title, done = false, subject = a.subject }
  end,
  doc = "待办。标题必填，缺省未完成，可选挂载到一个来源。",
}

-- 没有来源时，待办照常进入清单，但不出现在任何挂载列表里。
impl "std/AttachedTo@1" {
  schema = "synap.workspace/todo@1",
  extract = function(r)
    if r.subject == nil then
      return nil
    end
    return { subject = r.subject }
  end,
  set_subject = function(r, a)
    r.subject = a.subject
    return r
  end,
  detach = function(r, a)
    r.subject = nil
    return r
  end,
}
