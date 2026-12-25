-- 只有读能力。日期、目录和块关系的解释可独立重建，不改写归档版本。
plugin "siyuan.index" { api = 1 }

trait "siyuan/Index@1" {
  read = { title = "text", day = "text?", mark_conflict = "bool", blocks = "[text]", links = "[map]" },
}

impl "siyuan/Index@1" {
  schema = "siyuan/document@1",
  extract = function(r)
    local function date(y, m, d)
      if not y then return nil end
      return synap.date.iso(tonumber(y), tonumber(m), tonumber(d))
    end
    local props = r.tree.Properties or {}
    local title = type(props.title) == "string" and props.title or ""
    local day = date(title:match("^(%d%d%d%d)%-(%d%d?)%-(%d%d?)$"))
    local marker, conflict = nil, false
    for key in pairs(props) do
      local candidate = date(key:match("^custom%-dailynote%-(%d%d%d%d)(%d%d)(%d%d)$"))
      if candidate then
        if (marker and marker ~= candidate) or (day and day ~= candidate) then conflict = true end
        marker = candidate
      end
    end
    if not day and not conflict then day = marker end
    local blocks, links = {}, {}
    local function walk(node, block)
      if node.ID then block = node.ID; blocks[#blocks + 1] = block end
      local anchor = type(node.TextMarkBlockRefID) == "string" and node.TextMarkBlockRefID or nil
      if not anchor and type(node.TextMarkAHref) == "string" then
        anchor = node.TextMarkAHref:match("^siyuan://blocks/([^/?#]+)")
      end
      if anchor then links[#links + 1] = { block = block, anchor = anchor } end
      if type(node.Children) == "table" then
        for _, child in ipairs(node.Children) do walk(child, block) end
      end
    end
    walk(r.tree, r.external_id)
    return { title = title, day = day, mark_conflict = conflict, blocks = blocks, links = links }
  end,
}

projection "siyuan/children" {
  from = "siyuan/Index@1",
  map = function(t)
    local e, i = t.Entry, t.Index
    return { e.source, e.parent_id or "", e.external_id, e.edition }, {
      id = t.id, title = i.title, external_id = e.external_id, edition = e.edition, parent = e.parent,
    }
  end,
  index = true,
}

projection "siyuan/diaries" {
  from = "siyuan/Index@1",
  map = function(t)
    local e, i = t.Entry, t.Index
    if not i.day then return nil end
    return { e.source, i.day, e.external_id, e.edition }, {
      id = t.id, source = e.source, title = i.title, day = i.day, external_id = e.external_id,
      edition = e.edition, parent = e.parent, date_conflict = i.mark_conflict,
    }
  end,
  index = true,
}

-- 只在两级父文档确实是年、月时提示矛盾，不拿创建时间猜日期。
projection "siyuan/titles" {
  from = "siyuan/Index@1",
  map = function(t) return { t.id }, { title = t.Index.title, parent = t.Entry.parent } end,
  index = false,
}

projection "siyuan/dated_children" {
  from = { projection = "siyuan/diaries" },
  map = function(t)
    if t.value.parent then return { t.value.parent }, { id = t.value.id, day = t.value.day, source = t.key[1] } end
  end,
  index = false,
}

projection "siyuan/months" {
  from = { projection = "siyuan/dated_children" }, join = { projection = "siyuan/titles", on = 1 },
  map = function(t)
    local m, d = t.right.value, t.left.value
    if m.parent and m.title:match("^%d%d?$") then
      return { m.parent }, { id = d.id, day = d.day, source = d.source, month = tonumber(m.title) }
    end
  end,
  index = false,
}

projection "siyuan/date_conflicts" {
  from = { projection = "siyuan/months" }, join = { projection = "siyuan/titles", on = 1 },
  map = function(t)
    local d, year = t.left.value, t.right.value.title
    if not year:match("^%d%d%d%d$") or d.month < 1 or d.month > 12 then return nil end
    local folder = string.format("%s-%02d", year, d.month)
    if folder ~= d.day:sub(1, 7) then
      return { d.source, d.day, d.id }, { id = d.id, day = d.day, folder = folder }
    end
  end,
  index = true,
}

-- 块身份留在来源内。按 anchor 查 blocks 能拿到所有含该锚点的版本，不猜最新目标。
projection "siyuan/blocks" {
  from = "siyuan/Index@1",
  flat_map = function(t)
    local rows, e = {}, t.Entry
    for _, block in ipairs(t.Index.blocks) do
      rows[#rows + 1] = { key = { e.source, block, e.edition }, value = {
        id = t.id, block = block, external_id = e.external_id, edition = e.edition,
      } }
    end
    return rows
  end,
  index = true,
}

projection "siyuan/links" {
  from = "siyuan/Index@1",
  flat_map = function(t)
    local rows = {}
    for _, link in ipairs(t.Index.links) do
      rows[#rows + 1] = { key = { t.Entry.source, t.id, link.block, link.anchor },
                          value = { id = t.id, block = link.block, anchor = link.anchor } }
    end
    return rows
  end,
  index = true,
}
