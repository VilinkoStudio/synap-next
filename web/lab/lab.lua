-- 实验插件：给 web 实验床用的最小数据模型。
-- 独立 vault（~/.local/share/synap/lab），不进记忆库。

plugin "lab" { api = 1 }

trait "lab/Item@1" {
  read = { priority = "i64", at_ms = "i64" },
  write = { set_priority = { args = { priority = "i64" } } },
  doc = "实验条目的稳定字段：优先级与创建时间。",
}

schema "lab/task" {
  compose = {
    title = "std/Title@1",
    body  = "std/Text@1",
    check = "std/Check@1?",
  },
  fields = { priority = "i64", at_ms = "i64" },
  args = { title = "text", text = "text?", priority = "i64?" },
  construct = function(args, ctx)
    return {
      title    = args.title,
      body     = args.text or "",
      priority = args.priority or 2,
      at_ms    = ctx.now.physical_ms,
      done     = false,
    }
  end,
  doc = "实验任务：标题 + 正文 + 优先级 + 勾选。",
}

impl "lab/Item@1" {
  schema = "lab/task@1",
  extract = function(r)
    return { priority = r.priority, at_ms = r.at_ms }
  end,
  set_priority = function(r, a)
    r.priority = a.priority
    return r
  end,
}

projection "lab/recent" {
  from = "lab/Item@1",
  map = function(t)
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
    return { -t.Item.at_ms }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
      excerpt = clip(t.HasText and t.HasText.body or "", 160),
      priority = t.Item.priority,
      at_ms = t.Item.at_ms,
      done = t.Checkable and t.Checkable.done,
    }
  end,
  index = true,
}

projection "lab/open" {
  from = "lab/Item@1",
  filter = function(t) return t.Checkable and not t.Checkable.done end,
  map = function(t)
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
    return { -t.Item.at_ms }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
      excerpt = clip(t.HasText and t.HasText.body or "", 160),
      priority = t.Item.priority,
      at_ms = t.Item.at_ms,
      done = t.Checkable and t.Checkable.done,
    }
  end,
  index = true,
}
