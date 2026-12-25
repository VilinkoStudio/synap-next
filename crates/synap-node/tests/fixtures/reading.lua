--!strict
plugin "me.reading" { api = 1 }

trait "me.reading/Progress@1" {
  read = { page = "i64", total = "i64", finished_at = "hlc?" },
  write = {
    advance = { args = { pages = "u32" }, doc = "往后读若干页" },
  },
  doc = "读到哪一页",
}

schema "me.reading/book" {
  compose = { title = "std/Title@1", tags = "std/Tags@1?" },
  fields = { page = "i64", total = "i64", finished_at = "hlc?", started = "hlc" },
  args = { title = "text", total = "i64", tags = "[text]?" },
  construct = function(args, ctx)
    return {
      title = args.title,
      tags = args.tags,
      page = 0,
      total = args.total,
      started = ctx.now,
    }
  end,
}

impl "me.reading/Progress@1" {
  schema = "me.reading/book@1",
  extract = function(r)
    return { page = r.page, total = r.total, finished_at = r.finished_at }
  end,
  advance = function(r, a, ctx)
    r.page = math.min(r.page + a.pages, r.total)
    r.finished_at = if r.page == r.total then ctx.now else nil
    return r
  end,
}
