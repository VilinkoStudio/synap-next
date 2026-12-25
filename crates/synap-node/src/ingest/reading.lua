-- 阅读稿与检索语料只解释 tree，不改原件，也不解析附件。
plugin "siyuan.reading" { api = 1 }

trait "siyuan/Reading@1" {
  read = { body = "text" },
  doc = "由思源 tree 生成的 Markdown 阅读稿。",
}

impl "siyuan/Reading@1" {
  schema = "siyuan/document@1",
  extract = function(r)
    local function str(v) return type(v) == "string" and v or "" end
    local walk
    walk = function(n)
      local typ, kids = str(n.Type), type(n.Children) == "table" and n.Children or {}
      local function join(sep)
        local out = {}
        for _, c in ipairs(kids) do local s = walk(c); if s ~= "" then out[#out + 1] = s end end
        return table.concat(out, sep or "")
      end
      if typ:find("Marker", 1, true) or typ:find("IAL", 1, true) or typ == "NodeBang" or typ == "NodeLinkDest"
          or typ == "NodeOpenBracket" or typ == "NodeCloseBracket" or typ == "NodeOpenParen" or typ == "NodeCloseParen" then
        return ""
      end
      if typ == "NodeText" or typ == "NodeLinkText" then return str(n.Data) end
      if typ == "NodeSoftBreak" then return " " end
      if typ == "NodeHardBreak" or typ == "NodeBr" then return "  \n" end
      if typ == "NodeBackslash" or typ == "NodeParagraph" or typ == "NodeTableCell" then return join() end
      if typ == "NodeTextMark" then
        local kind, text = " " .. str(n.TextMarkType) .. " ", str(n.TextMarkTextContent)
        if kind:find(" inline-math ", 1, true) and str(n.TextMarkInlineMathContent) ~= "" then text = str(n.TextMarkInlineMathContent) end
        if text == "" then text = join() end
        if kind:find(" code ", 1, true) then text = "`" .. text .. "`" elseif kind:find(" inline-math ", 1, true) then text = "$" .. text .. "$" end
        if kind:find(" em ", 1, true) then text = "*" .. text .. "*" end
        if kind:find(" strong ", 1, true) then text = "**" .. text .. "**" end
        if kind:find(" s ", 1, true) then text = "~~" .. text .. "~~" end
        if kind:find(" mark ", 1, true) then text = "==" .. text .. "==" end
        if kind:find(" u ", 1, true) then text = "<u>" .. text .. "</u>" end
        if kind:find(" tag ", 1, true) then text = "#" .. text end
        if kind:find(" block-ref ", 1, true) then
          local id = str(n.TextMarkBlockRefID); if id ~= "" then text = "[" .. text .. "](siyuan://blocks/" .. id .. ")" end
        elseif kind:find(" a ", 1, true) then
          local href = str(n.TextMarkAHref); if href ~= "" then text = "[" .. text .. "](" .. href .. ")" end
        end
        return text
      end
      if typ == "NodeImage" then
        local alt, dest = "", ""
        for _, c in ipairs(kids) do
          if c.Type == "NodeLinkText" then alt = str(c.Data) elseif c.Type == "NodeLinkDest" then dest = str(c.Data) end
        end
        return "![" .. alt .. "](" .. dest .. ")"
      end
      if typ == "NodeHeading" then
        local level = tonumber(n.HeadingLevel) or 1
        if level < 1 then level = 1 elseif level > 6 then level = 6 end
        return string.rep("#", level) .. " " .. join()
      end
      if typ == "NodeThematicBreak" then return "---" end
      if typ == "NodeBlockquote" then local inner = join("\n\n"); return inner == "" and "" or ("> " .. inner:gsub("\n", "\n> ")) end
      if typ == "NodeCodeBlock" then
        local info, code = "", ""
        for _, c in ipairs(kids) do
          if c.Type == "NodeCodeBlockFenceInfoMarker" then info = str(c.CodeBlockInfo)
          elseif c.Type == "NodeCodeBlockCode" then code = str(c.Data):gsub("\n$", "") end
        end
        return "```" .. info .. "\n" .. code .. "\n```"
      end
      if typ == "NodeMathBlock" then
        local code = str(n.Data)
        for _, c in ipairs(kids) do if c.Type == "NodeMathBlockContent" then code = str(c.Data) end end
        return "$$\n" .. code .. "\n$$"
      end
      if typ == "NodeHTMLBlock" then return str(n.Data) end
      if typ == "NodeTableRow" then
        local cells = {}; for _, c in ipairs(kids) do cells[#cells + 1] = walk(c):gsub("|", "\\|") end
        return "| " .. table.concat(cells, " | ") .. " |"
      end
      if typ == "NodeTableHead" then return join("\n") end
      if typ == "NodeTable" then
        local rows, heads = {}, 0
        for _, c in ipairs(kids) do
          if c.Type == "NodeTableHead" then
            for _, row in ipairs(type(c.Children) == "table" and c.Children or {}) do rows[#rows + 1] = walk(row); heads = heads + 1 end
          else rows[#rows + 1] = walk(c) end
        end
        if heads > 0 then
          local cols = 1; for _ in rows[heads]:gmatch("|") do cols = cols + 1 end
          table.insert(rows, heads + 1, "| " .. string.rep("--- | ", math.max(cols - 2, 1)):sub(1, -2))
        end
        return table.concat(rows, "\n")
      end
      if typ == "NodeListItem" then
        local text, prefix = join("\n"), "- "
        for _, c in ipairs(kids) do
          if c.Type == "NodeTaskListItemMarker" then prefix = c.TaskListItemChecked == true and "- [x] " or "- [ ] " end
        end
        return prefix .. text:gsub("\n", "\n  ")
      end
      if typ == "NodeList" then
        local data, out, i = type(n.ListData) == "table" and n.ListData or {}, {}, 0
        for _, c in ipairs(kids) do
          local s = walk(c)
          if data.Typ == 1 and c.Type == "NodeListItem" then
            i = i + 1
            s = tostring(type(c.ListData) == "table" and tonumber(c.ListData.Num) or i) .. ". " .. s:gsub("^%- ", "")
          elseif data.Typ == 3 and s:find("^%- ") and not s:find("^%- %[[ x]%] ") then s = "- [ ] " .. s:sub(3) end
          if s ~= "" then out[#out + 1] = s end
        end
        return table.concat(out, "\n")
      end
      if typ == "NodeDocument" or typ == "NodeSuperBlock" then return join("\n\n") end
      local sep = ""
      for _, c in ipairs(kids) do
        local t = str(c.Type)
        if t ~= "NodeText" and t ~= "NodeTextMark" and t ~= "NodeImage" and t ~= "NodeBackslash" and t ~= "NodeSoftBreak"
            and t ~= "NodeHardBreak" and t ~= "NodeBr" and t ~= "NodeLinkText" and t ~= "NodeLinkDest" and t ~= "NodeBang"
            and not t:find("Marker", 1, true) then sep = "\n\n"; break end
      end
      local text = join(sep); return text ~= "" and text or str(n.Data)
    end
    if type(r.tree) ~= "table" then return { body = "" } end
    return { body = walk(r.tree) }
  end,
}

impl "std/Searchable@1" {
  schema = "siyuan/document@1",
  extract = function(r)
    local function str(v) return type(v) == "string" and v or "" end
    local walk
    walk = function(n)
      local typ, kids = str(n.Type), type(n.Children) == "table" and n.Children or {}
      local function join(sep)
        local out = {}
        for _, c in ipairs(kids) do local s = walk(c); if s ~= "" then out[#out + 1] = s end end
        return table.concat(out, sep or "")
      end
      if typ:find("Marker", 1, true) or typ:find("IAL", 1, true) or typ == "NodeBang" or typ == "NodeLinkDest"
          or typ == "NodeOpenBracket" or typ == "NodeCloseBracket" or typ == "NodeOpenParen" or typ == "NodeCloseParen"
          or typ == "NodeThematicBreak" then return "" end
      if typ == "NodeText" or typ == "NodeLinkText" then return str(n.Data) end
      if typ == "NodeSoftBreak" then return " " end
      if typ == "NodeHardBreak" or typ == "NodeBr" then return "\n" end
      if typ == "NodeTextMark" then
        local text = str(n.TextMarkTextContent)
        if str(n.TextMarkType):find("inline-math", 1, true) and str(n.TextMarkInlineMathContent) ~= "" then text = str(n.TextMarkInlineMathContent) end
        return text ~= "" and text or join()
      end
      if typ == "NodeImage" then for _, c in ipairs(kids) do if c.Type == "NodeLinkText" then return str(c.Data) end end; return "" end
      if typ == "NodeCodeBlock" then
        for _, c in ipairs(kids) do if c.Type == "NodeCodeBlockCode" then return str(c.Data):gsub("\n$", "") end end
        return str(n.Data)
      end
      if typ == "NodeMathBlock" then
        for _, c in ipairs(kids) do if c.Type == "NodeMathBlockContent" then return str(c.Data) end end
        return str(n.Data)
      end
      if typ == "NodeHTMLBlock" then return str(n.Data) end
      if typ == "NodeParagraph" or typ == "NodeHeading" or typ == "NodeTableCell" or typ == "NodeBackslash" then return join() end
      if typ == "NodeTableRow" then return join(" ") end
      local sep = "\n"
      if typ ~= "NodeTable" and typ ~= "NodeTableHead" and typ ~= "NodeList" and typ ~= "NodeListItem"
          and typ ~= "NodeBlockquote" and typ ~= "NodeDocument" and typ ~= "NodeSuperBlock" then
        sep = ""
        for _, c in ipairs(kids) do
          local t = str(c.Type)
          if t ~= "NodeText" and t ~= "NodeTextMark" and t ~= "NodeImage" and t ~= "NodeBackslash" and t ~= "NodeSoftBreak"
              and t ~= "NodeHardBreak" and t ~= "NodeBr" and t ~= "NodeLinkText" and t ~= "NodeLinkDest" and t ~= "NodeBang"
              and not t:find("Marker", 1, true) then sep = "\n"; break end
        end
      end
      local text = join(sep); return text ~= "" and text or str(n.Data)
    end
    local tree = r.tree
    if type(tree) ~= "table" then return { corpus = "" } end
    local title = (tree.Properties or {}).title
    if type(title) ~= "string" then title = nil end
    return { title = title, corpus = walk(tree) }
  end,
}
