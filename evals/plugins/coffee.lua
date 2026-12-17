-- 咖啡冲煮记录：一条 brew 是一次萃取（粉水比、水温、耗时、萃取曲线、评分）。
-- 这份插件同时是 012 声明式 UI 的端到端示范：
--   * coffee/Brew@1       —— 数据结构与唯一的写方法 set_rating；
--   * coffee/recent       —— 全库最新，key 取负时间，升序读出来就是新到旧；
--   * coffee/brew_rating@1 —— trail 槽的松耦合星级评分，任何具备 Brew 的实体都能用；
--   * coffee/brew_card@1  —— 紧耦合 coffee/brew@1 的 body 槽，只在 card/page 密度接管。
-- 两条 view 都是纯数据树：ui.* 在加载期求值，安装期即完成四重静态校验。

plugin "coffee" { api = 1 }

trait "coffee/Brew@1" {
  read = {
    bean = "text",
    ratio = "float",
    temp_c = "int",
    seconds = "int",
    curve = "[float]?",
    rating = "u8",
    at_ms = "i64",
  },
  write = {
    set_rating = { args = { rating = "u8" }, doc = "给这次冲煮打 0-5 星" },
  },
  doc = "一次手冲萃取：豆子、粉水比、水温、耗时、可选萃取曲线与 0-5 星评分。",
}

schema "coffee/brew" {
  compose = {
    title = "std/Title@1",
    body = "std/Text@1",
  },
  fields = {
    bean = "text",
    ratio = "float",
    temp_c = "int",
    seconds = "int",
    curve = "[float]?",
    rating = "u8",
    at_ms = "i64",
  },
  merge = {
    bean = "lww",
    ratio = "lww",
    temp_c = "lww",
    seconds = "lww",
    curve = "lww",
    rating = "lww",
    at_ms = "lww",
  },
  args = {
    bean = "text",
    ratio = "float?",
    temp_c = "int?",
    seconds = "int?",
    curve = "[float]?",
    text = "text?",
  },
  construct = function(args, ctx)
    return {
      title = args.bean .. " · 冲煮",
      body = args.text or "",
      bean = args.bean,
      ratio = args.ratio or 15.0,
      temp_c = args.temp_c or 92,
      seconds = args.seconds or 180,
      curve = args.curve,
      rating = 0,
      at_ms = ctx.now.physical_ms,
    }
  end,
  doc = "一条冲煮记录：标题由豆子生成，正文可写风味笔记；评分从 0 开始。",
}

impl "coffee/Brew@1" {
  schema = "coffee/brew@1",
  extract = function(r)
    return {
      bean = r.bean,
      ratio = r.ratio,
      temp_c = r.temp_c,
      seconds = r.seconds,
      curve = r.curve,
      rating = r.rating,
      at_ms = r.at_ms,
    }
  end,
  set_rating = function(r, a)
    r.rating = a.rating
    return r
  end,
}

-- 全库最新：key 取负时间，升序读出来就是新到旧。
-- 覆盖索引直接带出客户端卡片需要的全部字段，滚动时不必再逐条 get 实体。
projection "coffee/recent" {
  from = "coffee/Brew@1",
  map = function(t)
    local body = t.HasText and t.HasText.body or ""
    return { -t.Brew.at_ms }, {
      id = t.id,
      title = t.Titled and t.Titled.title or t.Brew.bean,
      bean = t.Brew.bean,
      ratio = t.Brew.ratio,
      temp_c = t.Brew.temp_c,
      seconds = t.Brew.seconds,
      curve = t.Brew.curve,
      rating = t.Brew.rating,
      at_ms = t.Brew.at_ms,
      body = body,
    }
  end,
  index = true,
}

-- 松耦合槽位部件：所有实现 coffee/Brew@1 的实体在 trail 槽显示可交互评分。
view "coffee/brew_rating@1" {
  match = { traits = { "coffee/Brew@1" } },
  slot = "trail",
  density = { "row", "card", "page" },
  label = "冲煮评分",
  render = ui.stars({
    value = ui.get("Brew.rating"),
    max = 5,
    on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
  }),
  doc = "0-5 星点按打分。",
}

-- 紧耦合卡片正文：只为 coffee/brew@1 定制 card/page 下的 body 槽，其余槽沿用默认卡框。
view "coffee/brew_card@1" {
  match = { schema = "coffee/brew@1", traits = { "coffee/Brew@1" } },
  slot = "body",
  density = { "card", "page" },
  label = "萃取参数",
  render = ui.col({ gap = "sm" }, {
    ui.row({ gap = "sm", wrap = true }, {
      ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
      ui.metric({ label = "水温", value = ui.fmt("{0} °C", ui.get("Brew.temp_c")) }),
      ui.metric({ label = "耗时", value = ui.fmt("{0} s", ui.get("Brew.seconds")) }),
    }),
    ui.when(ui.get("Brew.curve"),
      ui.sparkline({ points = ui.get("Brew.curve") })
    ),
    ui.when(ui.eq(ui.density(), "page"),
      ui.button({
        label = "按此参数再冲一杯",
        kind = "ghost",
        on_tap = ui.construct("coffee/brew@1", {
          bean = ui.get("Brew.bean"),
          ratio = ui.get("Brew.ratio"),
        }),
      })
    ),
  }),
  doc = "粉水比 / 水温 / 耗时指标、萃取曲线与「按此参数再冲一杯」。",
}
