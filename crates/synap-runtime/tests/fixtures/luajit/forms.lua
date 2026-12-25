-- 旧版（LuaJIT）可以安装的各种写法。只作修订兼容样本，不是推荐风格。
plugin "legacy.forms" { api = 1 }

trait "legacy.forms/Named@1" {
  read = { name = "text", size = "int?" },
  write = {
    rename = { args = { name = "text" }, doc = "改名" },
    clear = {},
  },
  doc = "含 ]] 的文档，带 \"引号\"。",
}

component "legacy.forms/Body@1" {
    fields = { name = "text", size = "int?" },
    merge = "lww",
    impl = {
        ["legacy.forms/Named@1"] = {
            extract = function(r) return { name = r.name, size = r.size } end,
            rename = function(r, a, ctx)
                r.name = a.name
                return r
            end,
            clear = function(r) r.name = ""; return r end
        },
    },
    construct = function(a)
        -- 四格缩进：保存整行原文，含首行缩进
        return { name = a.name or "?", size = a.size }
    end,
    upgrade = function(old) return old end,
    doc = "四格缩进的组件",
}

schema "legacy.forms/item" {
  compose = { body = "legacy.forms/Body@1" },
  fields = { note = "text?", raw = "[any]?" },
  args = { name = "text", size = "int?" },
  construct = function(args, ctx) return { name = args.name, size = args.size, note = "function() end -- 不是代码" } end, -- 行尾注释
  upgrade=function(old)
    if old.note == nil then old.note = [==[end ]] }]==] end
    return old
  end  ,
  actions = {
    touch = function(r) return r end,
    ["wrap"] = nil,
  },
  doc = "一行里带注释与逗号前空格",
}

projection "legacy.forms/oneline" { from = "legacy.forms/Named@1", filter = function(t) if t.Named.name == "" then return false end return true end, map = function(t) local s = [=[end, }]=]; return { t.Named.name }, { id = t.id, label = s } end, index = true }

projection "legacy.forms/nested" {
  from = { "legacy.forms/Named@1", "legacy.forms/Named@1" },
  map = function(t) local o = { map = function(x) return x end } return { o.map(t.Named.name) }, { id = t.id } end, index = true,
}

projection "legacy.forms/parens" {
  from = "legacy.forms/Named@1",
  map = (function(t) return { t.Named.name }, { id = t.id } end),
  index = true,
}

projection "legacy.forms/factory" {
  from = "legacy.forms/Named@1",
  flat_map = (function() return function(t) return { { key = { #t.Named.name }, value = { id = t.id } } } end end)(),
  index = false,
}

projection "legacy.forms/comment" {
  from = { projection = "legacy.forms/oneline" },
  map = --[[ 注释夹在中间 end ]] function(t)
    -- end 出现在注释里，"也出现在字符串 end" 里
    local text = 'end' .. "\"end\"" .. [[
end
]]
    return t.key, { id = t.value.id, text = text }
  end,
  index = true,
}

projection "legacy.forms/loops" {
  from = "legacy.forms/Named@1",
  flat_map = function(t)
    local out = {}
    for i = 1, #t.Named.name do
      if i % 2 == 0 then goto continue end
      repeat
        local byte = t.Named.name:byte(i)
        out[#out + 1] = { key = { byte, i }, value = { id = t.id } }
      until true
      ::continue::
    end
    while #out > 3 do out[#out] = nil end
    return out
  end,
  index = true,
}

view "legacy.forms/plain@1" {
  match = { traits = { "legacy.forms/Named@1" } },
  slot = "title",
  density = { "row", "card" },
  label = "名字 } 与 {",
  render = ui.text(ui.get("Named.name"), { role = "title" }), -- }
  doc = [[多行
文档]],
}

  view "legacy.forms/tail@1" { match = { projection = "legacy.forms/oneline" }, slot = "meta", density = { "row" }, render = ui.text(ui.get("row.label"), { role = "caption" }) } -- 行尾注释
