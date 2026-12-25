export type Ref = { __synap: "ref", id: string }
export type Blob = { __synap: "blob", hash: string }
export type Hlc = { physical_ms: number, logical: number, node_id: number }
-- What `construct` and write methods receive as `ctx`.
export type Context = { now: Hlc }
declare extern type Null with
end
export type KeyPart = boolean | number | string | Ref | Hlc | Null
export type Key = { KeyPart }
export type Rows = { { read key: Key, read value: any } }

declare synap: {
  api: number,
  null: Null,
  ref: (id: string) -> Ref,
  blob: (hash: string) -> Blob,
  patch: (base: { [string]: unknown }, changes: { [string]: unknown }) -> { [string]: unknown },
  segments: (text: string) -> { { start: number, text: string, length: number } },
  frequencies: (segment: string) -> { { string | number } },
  date: {
    iso: (year: number, month: number, day: number) -> string?,
    parts: (day: string) -> { year: number, month: number, day: number, weekday: number }?,
    from_ms: (ms: number, offset_minutes: number) -> string?,
    add_days: (day: string, days: number) -> string?,
  },
  text: {
    clip_bytes: (text: string, limit: number) -> string,
    excerpt: (text: string, limit: number) -> string,
  },
}

declare bit: {
  tobit: (x: number) -> number,
  bnot: (x: number) -> number,
  bswap: (x: number) -> number,
  band: (x: number, ...number) -> number,
  bor: (x: number, ...number) -> number,
  bxor: (x: number, ...number) -> number,
  lshift: (x: number, n: number) -> number,
  rshift: (x: number, n: number) -> number,
  arshift: (x: number, n: number) -> number,
  rol: (x: number, n: number) -> number,
  ror: (x: number, n: number) -> number,
  tohex: (x: number, n: number?) -> string,
}

-- The distinct words of a text, sorted, at most 256.
declare function tokenize(text: string): { string }

-- A node in the declarative UI tree. Plain text is not a node: read data with `ui.get`.
declare extern type UiNode with
end
export type UiValue = UiNode | string | number | boolean
export type UiGap = "xs" | "sm" | "md" | "lg"
export type UiAlign = "start" | "center" | "end" | "stretch"
export type UiRole = "title" | "subtitle" | "body" | "caption" | "code"
export type UiTone = "neutral" | "accent" | "ok" | "warn" | "danger"
export type UiKind = "primary" | "secondary" | "ghost" | "danger"

declare ui: {
  get: (path: string) -> UiNode,
  arg: (name: string) -> UiNode,
  density: () -> UiNode,
  param: (name: string) -> UiNode,
  coalesce: (first: UiValue, ...UiValue) -> UiNode,
  fmt: (template: string, ...UiValue) -> UiNode,
  eq: (left: UiValue, right: UiValue) -> UiNode,
  ne: (left: UiValue, right: UiValue) -> UiNode,
  gt: (left: UiValue, right: UiValue) -> UiNode,
  gte: (left: UiValue, right: UiValue) -> UiNode,
  lt: (left: UiValue, right: UiValue) -> UiNode,
  lte: (left: UiValue, right: UiValue) -> UiNode,
  and_: (left: UiValue, right: UiValue) -> UiNode,
  or_: (left: UiValue, right: UiValue) -> UiNode,
  not_: (value: UiValue) -> UiNode,
  when: (cond: UiNode, then_ui: UiNode, else_ui: UiNode?) -> UiNode,
  switch: (expr: UiNode, cases: { [string | number]: UiNode }, default: UiNode?) -> UiNode,
  each: (list: UiNode, variable: string, item: UiNode) -> UiNode,
  col: (opts: { gap: UiGap?, align: UiAlign? }?, children: { UiNode }) -> UiNode,
  row: (opts: { gap: UiGap?, align: UiAlign?, wrap: boolean? }?, children: { UiNode }) -> UiNode,
  section: (opts: { title: string, collapsible: boolean? }, child: UiNode) -> UiNode,
  text: (value: UiNode, opts: { role: UiRole, max_lines: number? }) -> UiNode,
  markdown: (value: UiNode) -> UiNode,
  badge: (value: UiNode, opts: { tone: UiTone? }?) -> UiNode,
  tag_list: (value: UiNode) -> UiNode,
  metric: (opts: { label: string, value: UiNode, unit: string? }) -> UiNode,
  progress: (opts: { value: UiNode, max: UiNode }) -> UiNode,
  bar_chart: (opts: { items: UiNode, label: string, value: string }) -> UiNode,
  sparkline: (opts: { points: UiNode }) -> UiNode,
  media: (opts: { blob: UiNode }) -> UiNode,
  button: (opts: { label: string, icon: string?, kind: UiKind?, on_tap: UiNode }) -> UiNode,
  toggle: (opts: { value: UiNode, label: string?, on_change: UiNode }) -> UiNode,
  stars: (opts: { value: UiNode, max: number?, on_change: UiNode }) -> UiNode,
  select: (opts: { value: UiNode, options: { UiValue }, on_change: UiNode }) -> UiNode,
  call: (trait: string, method: string, args: { [string]: unknown }?) -> UiNode,
  construct: (schema: string, prefill: { [string]: unknown }?) -> UiNode,
  open: (ref: UiNode, opts: {}?) -> UiNode,
  embed: (opts: { ref: UiNode, density: Density? }) -> UiNode,
  container: (opts: { projection: string, key_prefix: UiNode?, lens: string?, item_density: Density? }) -> UiNode,
}

-- Declarations whose id cannot be read statically keep this open signature.
declare function plugin(id: string): (spec: { api: number }) -> ()
declare function trait(id: any): (spec: any) -> ()
declare function component(id: any): (spec: any) -> ()
declare function schema(id: any): (spec: any) -> ()
declare function impl(id: any): (spec: any) -> ()
declare function projection(id: any): (spec: any) -> ()
declare function view(id: any): (spec: any) -> ()
