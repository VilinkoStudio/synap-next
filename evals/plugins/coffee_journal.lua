-- 先装 coffee.lua。每条视图独立存储，不捕获文件顶层的 Lua 函数。
plugin "coffee.journal" { api = 1 }

-- 列表侧重横向比较，保留宿主的时间、卡框和整行打开动作。
view "coffee.journal/line@1" {
  match = { projection = "coffee/recent" },
  slot = "title", density = { "row" }, label = "配方速览",
  render = ui.col({ gap = "xs" }, {
    ui.text(ui.get("row.bean"), { role = "subtitle", max_lines = 1 }),
    ui.text(ui.fmt("1 : {0}   /   {1} °C   /   {2} 秒",
      ui.get("row.ratio"), ui.get("row.temp_c"), ui.get("row.seconds")),
      { role = "caption", max_lines = 1 }),
  }),
}

view "coffee.journal/rate@1" {
  match = { projection = "coffee/recent" },
  slot = "trail", density = { "row" }, label = "随手评分",
  render = ui.stars({
    value = ui.get("row.rating"),
    on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
  }),
}

-- 投影已有卡片所需的所有字段，不对整列逐条读取实体。
view "coffee.journal/card@1" {
  match = { projection = "coffee/recent" },
  slot = "root", density = { "card" }, label = "风味卡片",
  render = ui.col({ gap = "md", align = "stretch" }, {
    ui.row({ gap = "sm", wrap = true }, {
      ui.text(ui.get("row.bean"), { role = "title", max_lines = 2 }),
      ui.when(ui.eq(ui.get("row.rating"), 0),
        ui.badge(ui.fmt("{0}", "待品评"), { tone = "warn" }),
        ui.when(ui.eq(ui.get("row.rating"), 5),
          ui.badge(ui.fmt("{0}", "值得复刻"), { tone = "accent" })
        )
      ),
    }),
    ui.when(ui.get("row.curve"), ui.sparkline({ points = ui.get("row.curve") })),
    ui.row({ gap = "lg", wrap = true }, {
      ui.metric({ label = "粉水比", value = ui.fmt("1 : {0}", ui.get("row.ratio")) }),
      ui.metric({ label = "水温", value = ui.get("row.temp_c"), unit = "°C" }),
      ui.metric({ label = "用时", value = ui.get("row.seconds"), unit = "秒" }),
    }),
    ui.text(ui.get("row.body"), { role = "body", max_lines = 3 }),
    ui.row({ gap = "md", wrap = true }, {
      ui.stars({
        value = ui.get("row.rating"),
        on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
      }),
      ui.button({ label = "看手记", kind = "ghost", icon = "open", on_tap = ui.open(ui.get("id")) }),
    }),
  }),
}

-- 复刻只取冲煮前能决定的参数；风味、实测曲线和评分留在原杯。
view "coffee.journal/sheet@1" {
  match = { traits = { "coffee/Brew@1", "std/HasText@1" } },
  slot = "root", density = { "page" }, label = "冲煮手记",
  render = ui.col({ gap = "lg", align = "stretch" }, {
    ui.text(ui.get("Brew.bean"), { role = "title" }),
    ui.row({ gap = "lg", wrap = true }, {
      ui.metric({ label = "粉水比", value = ui.fmt("1 : {0}", ui.get("Brew.ratio")) }),
      ui.metric({ label = "水温", value = ui.get("Brew.temp_c"), unit = "°C" }),
      ui.metric({ label = "用时", value = ui.get("Brew.seconds"), unit = "秒" }),
    }),
    ui.when(ui.get("Brew.curve"),
      ui.section({ title = "萃取曲线", collapsible = true },
        ui.sparkline({ points = ui.get("Brew.curve") }))
    ),
    ui.when(ui.get("HasText.body"),
      ui.section({ title = "风味笔记" }, ui.markdown(ui.get("HasText.body")))
    ),
    ui.row({ gap = "lg", wrap = true }, {
      ui.stars({
        value = ui.get("Brew.rating"),
        on_change = ui.call("coffee/Brew@1", "set_rating", { rating = ui.arg("value") }),
      }),
      ui.button({
        label = "复刻配方", kind = "primary", icon = "add",
        on_tap = ui.construct("coffee/brew@1", {
          bean = ui.get("Brew.bean"), ratio = ui.get("Brew.ratio"),
          temp_c = ui.get("Brew.temp_c"), seconds = ui.get("Brew.seconds"),
        }),
      }),
    }),
  }),
}
