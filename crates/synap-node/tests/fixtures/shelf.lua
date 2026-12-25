--!strict
plugin "me.shelf" { api = 1 }

projection "me.shelf/unfinished" {
  from = "me.reading/Progress@1",
  filter = function(t)
    return t.Progress.finished_at == nil
  end,
  map = function(t: Input_me_shelf_unfinished): (Key?, { title: string, left: number }?)
    local titled = t.Titled
    if not titled then
      return nil, nil
    end
    local left = t.Progress.total - t.Progress.page
    local group = if left <= 20 then "soon" else "later"
    return { group, left, t.id }, { title = titled.title, left = left }
  end,
  index = true,
}

view "me.shelf/book-card@1" {
  match = { traits = { "me.reading/Progress@1", "std/Titled@1" } },
  slot = "body",
  density = { "row", "card" },
  render = ui.col({ gap = "sm" }, {
    ui.text(ui.get("Titled.title"), { role = "title" }),
    ui.button({
      label = "+10",
      kind = "primary",
      on_tap = ui.call("me.reading/Progress@1", "advance", { pages = 10 }),
    }),
  }),
}
