-- 归档只描述来源和版本。原件没有改写方法；展示和检索由扩展实现。
plugin "archive" { api = 1 }

trait "archive/Entry@1" {
  read = {
    source = "text", external_id = "text", fingerprint = "text", edition = "i64",
    parent_id = "text?", parent = "ref?", previous = "ref?",
  },
  doc = "同一来源下用外部 ID 认一条记录。edition 是归档次序，不代表原编辑时间。",
}

component "archive/Original@1" {
  fields = {
    source = "text", external_id = "text", fingerprint = "text", edition = "i64",
    parent_id = "text?", parent = "ref?", previous = "ref?",
    path = "text", raw = "text", sha256 = "text", tree = "map",
  },
  impl = { "archive/Entry@1" },
  construct = function(a) return a end,
  doc = "raw 为 UTF-8 原件，sha256 校验原件。tree 保留结构给后装的插件，fingerprint 只用于判重。",
}

schema "archive/json" {
  compose = { original = "archive/Original@1" },
  args = {
    source = "text", external_id = "text", fingerprint = "text", edition = "i64",
    parent_id = "text?", parent = "ref?", previous = "ref?",
    path = "text", raw = "text", sha256 = "text", tree = "map",
  },
  construct = function(a) return a end,
}

projection "archive/by_source" {
  from = "archive/Entry@1",
  map = function(t)
    local e = t.Entry
    return { e.source, e.external_id, e.edition }, {
      id = t.id, schema = t.schema, source = e.source, external_id = e.external_id,
      edition = e.edition, fingerprint = e.fingerprint, previous = e.previous,
      parent_id = e.parent_id, parent = e.parent,
    }
  end,
  index = true,
}
