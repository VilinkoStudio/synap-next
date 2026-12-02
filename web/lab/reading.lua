-- 阅读清单：一个普通数据插件，演示统一语法下的全部声明。
--
-- 声明形状统一为 `keyword "id" { 字段表 }`：
--   trait  = 能力契约（read 形状 + write 方法）
--   schema = 实体类型（compose 组件 + 自有字段 + construct）
--   impl   = 某 schema 怎样满足某 trait（extract + 每个写方法）
--   projection = 从某个 trait 出发的只读索引（from/filter/map/index）

plugin "reading" { api = 1 }

trait "reading/Rated@1" {
  read = { status = "text", rating = "i64?", author = "text?", at_ms = "i64?" },
  write = {
    set_status = { args = { status = "text" } },
    set_rating = { args = { rating = "i64?" } },
  },
  doc = "在书架上：状态（want/reading/done）与可选评分（0-5）。",
}

schema "reading/book" {
  compose = {
    title = "std/Title@1",
    text  = "std/Text@1?",
    tags  = "std/Tags@1?",
  },
  fields = { author = "text", status = "text", rating = "i64?", at_ms = "i64" },
  args = {
    title  = "text",
    author = "text",
    text   = "text?",
    tags   = "[text]?",
    status = "text?",
    rating = "i64?",
  },
  construct = function(args, ctx)
    return {
      title  = args.title,
      body   = args.text or "",
      author = args.author,
      status = args.status or "want",
      rating = args.rating,
      tags   = args.tags,
      at_ms  = ctx.now.physical_ms,
    }
  end,
  doc = "一本书：标题 + 作者 + 状态 + 评分 + 可选标签。",
}

impl "reading/Rated@1" {
  schema = "reading/book@1",
  extract = function(r)
    return { status = r.status, rating = r.rating, author = r.author, at_ms = r.at_ms }
  end,
  set_status = function(r, a)
    r.status = a.status
    return r
  end,
  set_rating = function(r, a)
    r.rating = a.rating
    return r
  end,
}

-- 书架：按状态分组，新书在前。rows --key '["reading"]' 就是正在读的。
projection "reading/shelf" {
  from = "reading/Rated@1",
  map = function(t)
    return { t.Rated.status, -(t.Rated.at_ms or 0) }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
      author = t.Rated.author or "",
      status = t.Rated.status,
      rating = t.Rated.rating,
      tags = t.Tagged and t.Tagged.tags,
    }
  end,
  index = true,
}

-- 高分榜：有评分的按分数从高到低。
projection "reading/top" {
  from = "reading/Rated@1",
  filter = function(t) return t.Rated.rating ~= nil end,
  map = function(t)
    return { -t.Rated.rating, -(t.Rated.at_ms or 0) }, {
      id = t.id,
      title = t.Titled and t.Titled.title or "",
      author = t.Rated.author or "",
      status = t.Rated.status,
      rating = t.Rated.rating,
    }
  end,
  index = true,
}
