-- synap 标准库 v1。它本身是一个普通数据插件：随包发行，走同一套接口。
-- 词汇表要小、稳、慢；领域能力先在插件自己的命名空间里长。

plugin "std" { api = 1 }

trait "std/Titled@1" {
  read = { title = "text" },
  write = { set_title = { args = { title = "text" } } },
  doc = "有标题",
}

trait "std/HasText@1" {
  read = { body = "text" },
  write = { set_body = { args = { body = "text" } } },
  doc = "有正文",
}

trait "std/Checkable@1" {
  read = { done = "bool" },
  write = { set_done = { args = { done = "bool" } } },
  doc = "可完成的事项",
}

trait "std/Temporal@1" {
  read = { at = "time?", due = "time?" },
  write = { set_time = { args = { at = "time?", due = "time?" } } },
  doc = "有时间点或期限",
}

trait "std/Tagged@1" {
  read = { tags = "[string]" },
  write = { set_tags = { args = { tags = "[string]" } } },
  doc = "带标签",
}

-- 可检索文本的显式契约。三个字段都可选：写了 `Searchable` 就只认它
-- （不回落），没写就按 `Titled` / `HasText` / `Tagged` 回落。
trait "std/Searchable@1" {
  read = { title = "text?", corpus = "text?", tags = "[text]?" },
  doc = "可检索的文本：标题、整段语料与标签。三者全空表示不参与搜索；"
    .. "没有这个 Trait 时回落到 std/Titled 的 title、std/HasText 的 body、std/Tagged 的 tags。",
}

trait "std/Tree@1" {
  read = { children = "[ref]" },
  write = { set_children = { args = { children = "[ref]" } } },
  doc = "有子节点",
}

trait "std/Context@1" {
  read = { members = "[ref]" },
  write = {
    set_members = { args = { members = "[ref]" } },
    add_member = { args = { member = "ref" } },
    remove_member = { args = { member = "ref" } },
  },
  doc = "情景：一组实体的成员关系",
}

trait "std/Attention@1" {
  read = { reason = "text", since = "hlc", due = "time?" },
  write = {
    set_reason = { args = { reason = "text" } },
    set_due = { args = { due = "time?" } },
  },
  doc = "在等用户处理的东西",
}

component "std/Title@1" {
  fields = { title = "text" },
  merge = "lww",
  impl = { "std/Titled@1" },
  construct = function(args)
    return { title = args.title or "" }
  end,
}

component "std/Text@1" {
  fields = { body = "text" },
  merge = "text-3way",
  impl = { "std/HasText@1" },
  construct = function(args)
    return { body = args.text or args.body or "" }
  end,
}

component "std/Check@1" {
  fields = { done = "bool", done_at = "hlc?" },
  merge = "lww",
  impl = { "std/Checkable@1" },
  construct = function(args)
    return { done = args.done == true and true or false, done_at = args.done_at }
  end,
}

component "std/Time@1" {
  fields = { at = "time?", due = "time?" },
  merge = "lww",
  impl = { "std/Temporal@1" },
  construct = function(args)
    return { at = args.at, due = args.due }
  end,
}

component "std/Tags@1" {
  fields = { tags = "[string]" },
  merge = "set",
  impl = { "std/Tagged@1" },
  construct = function(args)
    return { tags = args.tags or {} }
  end,
}

component "std/Children@1" {
  fields = { children = "[ref]" },
  merge = "seq",
  impl = { "std/Tree@1" },
  construct = function(args)
    return { children = args.children or {} }
  end,
}

component "std/Members@1" {
  fields = { members = "[ref]" },
  merge = "set",
  impl = { "std/Context@1" },
  construct = function(args)
    return { members = args.members or {} }
  end,
}

component "std/Attention@1" {
  fields = { reason = "text", since = "hlc", due = "time?" },
  merge = "lww",
  impl = { "std/Attention@1" },
  construct = function(args)
    return { reason = args.reason or "", since = args.since, due = args.due }
  end,
}

schema "std/context" {
  compose = {
    title = "std/Title@1",
    body = "std/Text@1",
    time = "std/Time@1?",
    tags = "std/Tags@1?",
    members = "std/Members@1",
  },
  doc = "情景：标题 + 正文 + 可选时间 + 可选分组标签 + 成员",
}

-- 成员增删需要去重，显式实现覆盖组件委托。
impl "std/Context@1" {
  schema = "std/context@1",
  extract = function(r)
    return { members = r.members }
  end,
  set_members = function(r, a)
    r.members = a.members
    return r
  end,
  add_member = function(r, a)
    local members = r.members or {}
    for i = 1, #members do
      if members[i].id == a.member.id then
        return r
      end
    end
    table.insert(members, a.member)
    r.members = members
    return r
  end,
  remove_member = function(r, a)
    local members = r.members or {}
    local kept = {}
    for i = 1, #members do
      if members[i].id ~= a.member.id then
        table.insert(kept, members[i])
      end
    end
    r.members = kept
    return r
  end,
}

-- 允许对未携带初始标签的旧情景随时打标签（例如归入侧栏分组）。
impl "std/Tagged@1" {
  schema = "std/context@1",
  extract = function(r)
    return { tags = r.tags or {} }
  end,
  set_tags = function(r, a)
    r.tags = a.tags
    return r
  end,
}

-- 顶层属性。显式空值是 synap.null，和缺键（nil）不是一回事。
trait "std/Attributes@1" {
  read = { attributes = "map" },
  write = {
    patch = { args = { values = "map" } },
    remove = { args = { key = "text" } },
  },
  doc = "顶层属性。patch 按键并入并保留显式空值；remove 只删除一个键。",
}

-- 挂载关系只存在于被挂载的实体上。没有目标时 extract 返回 nil。
trait "std/AttachedTo@1" {
  read = { subject = "ref" },
  write = {
    set_subject = { args = { subject = "ref" } },
    detach = { args = {} },
  },
  doc = "挂载到一个来源。改挂、解除只改当前实体。",
}

-- 关系由 B 自己维护。只在有来源时对外提供 AttachedTo；解除不影响同一实体的其他组件。
component "std/Attachment@1" {
  fields = { subject = "ref?" },
  merge = "lww",
  impl = {
    ["std/AttachedTo@1"] = {
      extract = function(r)
        if r.subject then return { subject = r.subject } end
      end,
      set_subject = function(r, a)
        r.subject = a.subject
        return r
      end,
      detach = function(r)
        r.subject = nil
        return r
      end,
    },
  },
  construct = function(a) return { subject = a.subject } end,
  doc = "可改挂、可解除的单一来源。与任意业务组件组合。",
}

-- 最小的勾选载体。来源保留原文；这条实体只拥有勾选状态和关系。
schema "std/check" {
  compose = { check = "std/Check@1", attachment = "std/Attachment@1" },
  args = { subject = "ref" },
  entry = { label = "添加勾选", subject = "subject", provides = "std/Checkable@1" },
  construct = function(a) return { done = false, subject = a.subject } end,
  doc = "为已有记录添加勾选，不复制标题或正文。",
}

-- 开放记录可以只有正文或只有属性。正文沿用 Text 的编辑和搜索契约。
schema "std/record" {
  compose = { body = "std/Text@1" },
  fields = { attributes = "map" },
  args = { body = "text?", attributes = "map?" },
  construct = function(a)
    local body = a.body or ""
    local attributes = a.attributes or {}
    local nonempty = body ~= ""
    if not nonempty then
      for _ in pairs(attributes) do
        nonempty = true
        break
      end
    end
    if not nonempty then
      error("record requires body or attributes")
    end
    return { body = body, attributes = attributes }
  end,
  doc = "随手保存正文或原有的结构化属性。创建时两者至少提供一个非空值。",
}

-- 属性没有独立组件，直接改记录上的这张 map。
impl "std/Attributes@1" {
  schema = "std/record@1",
  extract = function(r)
    return { attributes = r.attributes }
  end,
  patch = function(r, a)
    r.attributes = synap.patch(r.attributes, a.values)
    return r
  end,
  remove = function(r, a)
    r.attributes[a.key] = nil
    return r
  end,
}

-- 按来源引用查直接挂载项。运行时在键后补上挂载项自己的 ID。
projection "std/attachments" {
  from = "std/AttachedTo@1",
  map = function(t)
    local row = {
      id = t.id,
      subject = t.AttachedTo.subject,
      schema = t.schema,
    }
    if t.Titled then
      row.title = t.Titled.title
    end
    if t.Checkable then
      -- false 也是有效的完成状态，必须留在行里。
      row.done = t.Checkable.done
    end
    return { t.AttachedTo.subject }, row
  end,
  index = true,
}
