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
    return { title }, { id = t.id, title = title }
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
trait "synap.workspace/Page@1" {
  read = { projection = "text", position = "i64", view_id = "text?", listed = "bool" },
  write = {
    configure = { args = { projection = "text", position = "i64", view_id = "text?" } },
    set_listed = { args = { listed = "bool" } },
  },
}

schema "synap.workspace/page" {
  compose = { title = "std/Title@1" },
  fields = { projection = "text", position = "i64", view_id = "text?", listed = "bool" },
  args = { title = "text", projection = "text", position = "i64?", view_id = "text?" },
  construct = function(a)
    if a.title == "" or a.projection == "" then error("page requires title and projection") end
    return { title = a.title, projection = a.projection, position = a.position or 0,
             view_id = a.view_id, listed = true }
  end,
  doc = "用户可打开的工作区页面。projection 是数据源，view_id 是可选的行视图。按实体 ID 修改已有入口。",
}

impl "synap.workspace/Page@1" {
  schema = "synap.workspace/page@1",
  extract = function(r)
    return { projection = r.projection, position = r.position, view_id = r.view_id, listed = r.listed }
  end,
  configure = function(r, a)
    if a.projection == "" then error("page requires projection") end
    r.projection, r.position, r.view_id = a.projection, a.position, a.view_id
    return r
  end,
  set_listed = function(r, a) r.listed = a.listed return r end,
}

projection "synap.workspace/pages" {
  from = "synap.workspace/Page@1",
  filter = function(t) return t.Page.listed end,
  map = function(t)
    return { t.Page.position, t.id }, { id = t.id, title = t.Titled.title,
      projection = t.Page.projection, view_id = t.Page.view_id }
  end,
  index = true,
}
