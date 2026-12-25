--!strict
-- Luau 写法的往返样本：类型、if 表达式、插值、泛型，以及同一行里的几条声明。
plugin "modern.forms" { api = 1 }

type FileOnly = { note: string }
local example: FileOnly = { note = "文件级的类型和局部变量不进任何定义" }

trait "modern.forms/Sized@1" { read = { size = "i64", label = "text?" }, write = { grow = { args = { by = "u32" } } } }

schema "modern.forms/box" {
  compose = { title = "std/Title@1" },
  fields = { size = "i64", label = "text?" },
  args = { title = "text", size = "i64?", label = "text?" },
  construct = function(args: Args_modern_forms_box_1, ctx: Context)
    type Pair<A, B> = { first: A, second: B }
    local function pair<A, B>(first: A, second: B): Pair<A, B>
      return { first = first, second = second }
    end
    local sizes: { number } = { args.size or 1, 2_000, 0b1010 }
    local total = 0
    for _, size in sizes do
      if size > 1_000 then continue end
      total += size
    end
    local both = pair(args.title, total)
    return {
      title = `{both.first} · {if both.second > 10 then "大" else "小"} \{原样\}`,
      size = both.second // 1,
      label = args.label,
    }
  end,
  actions = { reset = function(r) r.size = 0 return r end, twice = function(r) r.size *= 2 return r end },
}

impl "modern.forms/Sized@1" {
  schema = "modern.forms/box@1",
  extract = function(r) return { size = r.size, label = r.label } end, grow = function(r, a) r.size += a.by return r end,
}

--!nonstrict
projection "modern.forms/by_size" {
  from = "modern.forms/Sized@1",
  map = function(t)
    local label = t.Sized.label
    return { if label then "named" else "plain", -t.Sized.size, t.id }, { title = t.Titled and t.Titled.title }
  end,
  index = true,
}
