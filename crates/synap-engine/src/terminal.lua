plugin "synap.terminal" { api = 1 }

trait "synap.terminal/Entry@2" {
  read = { snapshot = "text" },
  write = { save = { args = { snapshot = "text", status = "text" } } },
}
schema "synap.terminal/entry@2" {
  -- Early entries carry only the snapshot; both generations preserve the complete input there.
  fields = { snapshot = "text", body = "text?", scene = "text?", status = "text?" },
  upgrade = function(r) return r end,
  args = { snapshot = "text", body = "text", scene = "text" },
  construct = function(a) return { snapshot = a.snapshot, body = a.body, scene = a.scene, status = "pending" } end,
}
impl "synap.terminal/Entry@2" {
  schema = "synap.terminal/entry@2",
  extract = function(r) return { snapshot = r.snapshot } end,
  save = function(r, a) r.snapshot = a.snapshot r.status = a.status return r end,
}
projection "synap.terminal/entries" {
  from = "synap.terminal/Entry@2",
  map = function(t) return { t.id }, { id = t.id, snapshot = t.Entry.snapshot } end,
  index = true,
}
