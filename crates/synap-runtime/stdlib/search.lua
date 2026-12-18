-- 语料由能力给出，不按 Schema、字段名或命名空间猜。片段是行，不是用户实体。
plugin "synap.search" { api = 1 }

projection "synap.search/segments" {
  from = { "std/Searchable@1", "std/Titled@1", "std/HasText@1", "std/Tagged@1" },
  flat_map = function(t)
    local s = t["std/Searchable@1"]
    if s == false then return {} end
    if s == nil then
      local title, body, tags = t["std/Titled@1"], t["std/HasText@1"], t["std/Tagged@1"]
      s = { title = title and title.title, corpus = body and body.body, tags = tags and tags.tags }
    end
    local rows = {}
    local function add(field, text)
      if not text or text == "" then return end
      for _, part in ipairs(synap.segments(text)) do
        part.field = field
        if #rows == 0 then
          part.schema = t.schema
          -- 长标题的后续文字也分段；展示只需要首段。无词项的短标题也保存。
          if field ~= "title" and s.title and #s.title <= 1024 then part.title = s.title end
        end
        rows[#rows + 1] = { key = { t.id, #rows }, value = part }
      end
    end
    add("title", s.title)
    add("corpus", s.corpus)
    if s.tags then add("tags", table.concat(s.tags, " ")) end
    return rows
  end,
  index = true,
}

projection "synap.search/terms" {
  from = { projection = "synap.search/segments" },
  flat_map = function(row)
    local rows = {}
    local weight = row.value.field == "title" and 2 or 1
    for i, pair in ipairs(synap.frequencies(row.value.text)) do
      rows[i] = {
        key = { pair[1], row.key[1], row.key[2] },
        value = { pair[2], row.value.length, weight },
      }
    end
    return rows
  end,
  index = true,
}

projection "synap.search/df" {
  from = { projection = "synap.search/terms" },
  map = function(row) return { row.key[1] }, 1 end,
  aggregate = "sum",
  index = true,
}

projection "synap.search/statistics" {
  from = { projection = "synap.search/segments" },
  map = function(row) return { 0 }, row.value.length end,
  aggregate = "sum",
  index = true,
}
