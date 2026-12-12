-- 全文搜索：把可检索文本拆成词项，建一条覆盖倒排投影。
-- 查询侧是宿主里的薄转发层（`Engine::search_at`），这里只负责取材与分词。
--
-- 注册的 `filter` / `flat_map` 会被单独抽出来重新加载（见 manifest 的
-- `function_source`），所以它们不能捕获文件顶层的局部变量；辅助函数一律写在
-- 这两个函数体里面。

plugin "synap.search" { api = 1 }

projection "synap.search/terms" {
  from = { "std/Searchable@1", "std/Titled@1", "std/HasText@1", "std/Tagged@1" },
  filter = function(t)
    -- 运行时维护的实体（终端、设置、工作区页面）没有正文语义，不进搜索。
    local schema = t.schema or ""
    if string.sub(schema, 1, 15) == "synap.terminal/"
      or string.sub(schema, 1, 15) == "synap.settings/"
      or string.sub(schema, 1, 20) == "synap.workspace/page" then
      return false
    end
    -- 显式写了 Searchable 却三个字段全空：作者声明了“不参与搜索”。
    local searchable = t.Searchable
    if searchable ~= nil then
      local function text_of(value)
        if type(value) == "string" then
          return value
        end
        return ""
      end
      local function tags_text(value)
        if type(value) == "string" then
          return value
        end
        local parts = {}
        if type(value) == "table" then
          for _, tag in ipairs(value) do
            if type(tag) == "string" then
              parts[#parts + 1] = tag
            end
          end
        end
        return table.concat(parts, " ")
      end
      return not (text_of(searchable.title) == ""
        and text_of(searchable.corpus) == ""
        and tags_text(searchable.tags) == "")
    end
    return true
  end,
  flat_map = function(t)
    -- 单条实体最多贡献的词项数。标题优先，其余按标签、语料的顺序。
    local MAX_TERMS = 256

    local function text_of(value)
      if type(value) == "string" then
        return value
      end
      return ""
    end

    local function tags_text(value)
      if type(value) == "string" then
        return value
      end
      local parts = {}
      if type(value) == "table" then
        for _, tag in ipairs(value) do
          if type(tag) == "string" then
            parts[#parts + 1] = tag
          end
        end
      end
      return table.concat(parts, " ")
    end

    -- 前 `count` 个字符（按 UTF-8 序列走，不会切出半个字符）。
    local function head(text, count)
      if text == "" then
        return ""
      end
      local index, taken, size = 1, 0, #text
      while index <= size and taken < count do
        local byte = string.byte(text, index)
        if byte < 0xC0 then
          index = index + 1
        elseif byte < 0xE0 then
          index = index + 2
        elseif byte < 0xF0 then
          index = index + 3
        else
          index = index + 4
        end
        taken = taken + 1
      end
      if index > size + 1 then
        index = size + 1
      end
      if index > size then
        return text
      end
      return string.sub(text, 1, index - 1)
    end

    local title, corpus, tags
    local searchable = t.Searchable
    if searchable ~= nil then
      -- 显式契约优先：写了 Searchable 就只认它，不偷偷回落。
      title = searchable.title
      corpus = searchable.corpus
      tags = searchable.tags
    else
      title = t.Titled and t.Titled.title
      corpus = t.HasText and t.HasText.body
      tags = t.Tagged and t.Tagged.tags
    end

    local order, seen = {}, {}
    local function add(term, in_title)
      if #order >= MAX_TERMS then
        return
      end
      local existing = seen[term]
      if existing ~= nil then
        if in_title then
          existing.in_title = true
        end
        return
      end
      local item = { term = term, in_title = in_title }
      seen[term] = item
      order[#order + 1] = item
    end

    for _, term in ipairs(tokenize(text_of(title))) do
      add(term, true)
    end
    for _, term in ipairs(tokenize(tags_text(tags))) do
      add(term, false)
    end
    for _, term in ipairs(tokenize(text_of(corpus))) do
      add(term, false)
    end

    local excerpt = head(text_of(corpus), 120)
    local rows = {}
    for _, item in ipairs(order) do
      rows[#rows + 1] = {
        key = { item.term },
        value = {
          id = t.id,
          schema = t.schema,
          title = text_of(title),
          excerpt = excerpt,
          at_ms = 0,
          in_title = item.in_title,
        },
      }
    end
    return rows
  end,
  index = true,
}
