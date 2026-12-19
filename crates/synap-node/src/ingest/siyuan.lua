plugin "siyuan" { api = 1 }

schema "siyuan/document" {
  compose = { original = "archive/Original@1" },
  args = {
    source = "text", external_id = "text", fingerprint = "text", edition = "i64",
    parent_id = "text?", parent = "ref?", previous = "ref?",
    path = "text", raw = "text", sha256 = "text", tree = "map",
  },
  construct = function(a) return a end,
  doc = "一版思源文档。parent 指向这次归档时的父文档版本，块 ID、引用及元数据留在 tree 中。",
}
