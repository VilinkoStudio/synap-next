-- 换 VM 前后必须得到同一结果的语言与标准库行为。每组返回一个可编码的表。
plugin "legacy.behavior" { api = 1 }

schema "legacy.behavior/numbers" {
  fields = { out = "map" },
  args = { x = "float" },
  construct = function(args)
    local out, x = {}, args.x
    local samples = {
      0, -0, 1, -1, 0.1, 0.1 + 0.2, 1 / 3, -2 / 3, 1e14, 1e15, 1e16, 123456789012345,
      99999999999999, 100000000000000, 2 ^ 53, -2 ^ 53, 1e100, 1e-5, 0.0001, 1.5e300,
      1797611400000, 1 / 0, -1 / 0, x, x * 1.1, x / 7,
    }
    for i, n in ipairs(samples) do
      out["t" .. i] = tostring(n)
      out["c" .. i] = n .. "|" .. -n
      out["f" .. i] = string.format("%s %.2f %5.1f %g %e %.14g", n, n, n, n, n, n)
      out["j" .. i] = table.concat({ n, "x", n }, ",")
      out["l" .. i] = string.len(n)
    end
    for i, n in ipairs({ 0, 7, -7, 255, -1, 4294967296, 1797611400000, 3.7, -3.7 }) do
      out["d" .. i] = string.format("%d %5d %-5d| %05d %+d", n, n, n, n, n)
    end
    for i, n in ipairs({ 0, 7, 255, 65535, 4294967295 }) do
      out["x" .. i] = string.format("%x %X %#x %o %c", n, n, n, n, 65 + i)
    end
    out.q = string.format("%q", "a\n\"b\\\0c\r\t")
    out.s = string.format("[%10s][%-10s][%.3s]", "abc", "abc", "abcdef")
    out.p = string.format("%%")
    return { out = out }
  end,
}

schema "legacy.behavior/math" {
  fields = { out = "map" },
  args = { x = "float" },
  construct = function(args)
    local out, x = {}, args.x
    for i = 1, 20 do
      local a, b = (i * 7.3 - 60) * x, i * 1.7 - 15
      out["m" .. i] = a % b
      out["p" .. i] = (i * 0.37) ^ (i - 10)
      out["e" .. i] = 0.9 ^ i
      out["q" .. i] = (i * 0.37) ^ 0.5
      out["w" .. i] = math.pow(1.1, i)
      out["l" .. i] = math.log(i * 0.7)
      out["r" .. i] = math.log10(i * 0.7)
      out["k" .. i] = math.exp(-i / 3)
      out["f" .. i] = math.fmod(a, b)
      out["h" .. i] = math.floor(a) * 2 + math.ceil(b)
    end
    out.max = math.max(1, 5.5, -3)
    out.min = math.min(1, 5.5, -3)
    out.huge = tostring(math.huge) .. tostring(-math.huge)
    out.pi = math.pi
    out.modf = { math.modf(-3.7) }
    out.sqrt = math.sqrt(2)
    out.band = bit.band(0xFFFFFFFF, 0x0F0F0F0F)
    out.bor = bit.bor(1, 2 ^ 31)
    out.deg = { math.deg(0.1), math.deg(3.7), math.rad(90) }
    out.bxor = bit.bxor(-1, 5)
    out.bnot = bit.bnot(0)
    out.shift = { bit.lshift(1, 31), bit.rshift(-1, 28), bit.arshift(-256, 4), bit.lshift(1, 33) }
    out.rot = { bit.rol(0x12345678, 12), bit.ror(0x12345678, 12), bit.bswap(0x12345678) }
    out.hex = bit.tohex(255) .. bit.tohex(-1, 4) .. bit.tohex(255, -8)
    out.tobit = bit.tobit(2 ^ 32 + 5)
    return { out = out }
  end,
}

schema "legacy.behavior/order" {
  fields = { out = "map" },
  args = { seed = "int" },
  construct = function(args)
    local out, rows = {}, {}
    local n = args.seed
    for i = 1, 60 do
      n = (n * 1103515245 + 12345) % 2147483648
      rows[i] = { rank = n % 5, tag = i }
    end
    -- 并列项的先后由排序算法决定；换 VM 不能让它变。
    table.sort(rows, function(a, b) return a.rank < b.rank end)
    local tags = {}
    for i, row in ipairs(rows) do tags[i] = row.tag end
    out.sorted = table.concat(tags, " ")
    local keys = {}
    for k, v in pairs({ z = 1, a = 2, [3] = "c", [1] = "a", m = 3, [true] = 4, [2.5] = 5 }) do
      keys[#keys + 1] = tostring(k) .. "=" .. tostring(v)
    end
    out.pairs = table.concat(keys, " ")
    local words = { "b", "a", "é", "Z", "z", "你", "", "a1", "a10", "a2" }
    table.sort(words)
    out.words = table.concat(words, "|")
    table.sort(words, function(a, b) return a > b end)
    out.reverse = table.concat(words, "|")
    out.count = select("#", nil, nil, 3)
    out.unpack = { unpack({ 1, 2, 3 }, 2) }
    out.maxn = table.maxn({ 1, 2, [10] = 1 })
    local t = { 1, 2, 3 }
    table.insert(t, 2, 9)
    out.removed = table.remove(t, 1)
    out.inserted = table.concat(t, ",")
    -- 只有一个合法长度的表：末尾的 nil、远处的整数键和 `__len` 都不影响它。
    t[#t] = nil
    out.lengths = {
      #t,
      #{ 1, 2, nil },
      #{ 1, 2, a = 1, [2.5] = 1, [0] = 1 },
      #{ [2024] = 1, [2025] = 2 },
      #setmetatable({ 1, 2 }, { __len = function() return 9 end }),
    }
    return { out = out }
  end,
}

schema "legacy.behavior/text" {
  fields = { out = "map" },
  args = { s = "text" },
  construct = function(args)
    local out, s = {}, args.s
    out.upper = s:upper()
    out.lower = s:lower()
    out.rev = ("abc"):reverse()
    out.rep = ("ab"):rep(3) .. ("x"):rep(3, "-") .. ("x"):rep(0)
    out.sub = s:sub(2, -2) .. s:sub(-3) .. s:sub(0, 1)
    out.find = { s:find("%d+") }
    out.plain = { s:find("+", 1, true) }
    out.match = { s:match("(%a+)%s*(%d*)") }
    out.gsub = (s:gsub("%d", function(d) return d * 1.1 end))
    out.gsub2 = (s:gsub("%w+", { hello = 0.1 + 0.2, x = false }))
    out.gsub3 = (s:gsub("(%w)(%w)", "%2%1", 2))
    out.gsub4 = { s:gsub("l", "L") }
    out.frontier = (s:gsub("%f[%w]%w+", "<%0>"))
    local words = {}
    for w in s:gmatch("%S+") do words[#words + 1] = w end
    out.words = words
    out.bytes = { s:byte(1, 5) }
    out.char = string.char(72, 105)
    out.numbers = {}
    for i, text in ipairs({ "10", " 0x1F ", "1e3", "-.5", "1_0", "", " ", "0x", "1e", "abc", "0b11", "1 2", "١" }) do
      out.numbers["n" .. i] = tostring(tonumber(text))
    end
    out.base = { tonumber("ff", 16), tonumber("zz", 36), tonumber("11", 2), tonumber("777", 8) }
    out.arith = "10" + 5 .. "" .. "3" * "4"
    out.compare = { "a" < "b", "Z" < "a", "a" < "a\0", "10" < "9" }
    out.eq = { "1" == 1, 0 == -0, "a" == "a" }
    out.len = #s
    out.kinds = { type(nil), type(1), type("x"), type({}), type(print), type(type) }
    out.tostring = tostring({}) .. tostring(type) .. tostring(nil) .. tostring(true)
    out.dates = synap.date.from_ms(1797611400000, 480)
    out.segments = synap.segments and #synap.segments(s, "") or 0
    return { out = out }
  end,
}

schema "legacy.behavior/errors" {
  fields = { out = "map" },
  args = {},
  construct = function()
    local out = {}
    local function try(name, f, ...)
      local ok, err = pcall(f, ...)
      out[name] = { ok = ok, err = type(err) == "string" and err or type(err) }
    end
    try("raise", function() error("plain", 0) end)
    try("lined", function() error("with line") end)
    try("level", function() error("caller", 2) end)
    try("table", function() error({ code = 1 }) end)
    try("assert", function() assert(false, "said so") end)
    try("assert_nil", function() assert(nil) end)
    try("fine", function() return "ok" end)
    local ok, trace = xpcall(function() error("inner", 0) end, function(e) return "handled " .. e end)
    out.xpcall = { ok, trace }
    out.select = pcall(select, 0)
    out.globals = pcall(function() undeclared = 1 end)
    out.frozen = pcall(function() string.x = 1 end)
    return { out = out }
  end,
}

-- 求值与写入的次序。同一条语句里，后面的表达式会改动前面用到的变量。
schema "legacy.behavior/language" {
  fields = { out = "map" },
  args = {},
  construct = function()
    local out = {}
    local function try(name, f)
      local got = {}
      for i, value in ipairs({ pcall(f) }) do got[i] = tostring(value) end
      out[name] = table.concat(got, " ")
    end
    try("assign_same", function() local a a, a = 1, 2 return a end)
    try("assign_same_field", function() local t = {} t.x, t["x"], t.x = 1, 2, 3 return t.x end)
    try("assign_same_index", function() local t, i, j = {}, 1, 1 t[i], t[j] = "i", "j" return t[1] end)
    try("assign_index", function() local i, t = 1, {} i, t[i] = i + 1, 20 return i, t[1] end)
    try("assign_index_after", function() local t, i = { 1, 2, 3 }, 1 t[i], i = i + 10, 3 return t[1], t[3], i end)
    try("assign_object", function() local t = { a = 1 } local u = t t, t.a = { a = 9 }, 5 return t.a, u.a end)
    try("assign_object_after", function() local t = { a = 1 } local u = t t.a, t = 5, { a = 9 } return t.a, u.a end)
    try("assign_swap", function() local t = { 1, 2 } t[1], t[2] = t[2], t[1] return t[1], t[2] end)
    try("assign_calls", function()
      local log = ""
      local function f(x) log = log .. x return x end
      local t = setmetatable({}, { __newindex = function(_, k, v) log = log .. k .. v end })
      t[f("a")], t[f("b")] = f("c"), f("d")
      return log
    end)
    try("assign_multi", function()
      local 名, t = {}, {}
      名.字, t[#t + 1], t.c = (function() return 7, 8 end)()
      return 名.字, t[1], tostring(t.c)
    end)
    try("assign_seen", function()
      local a, b = 1, 0
      local function f() a = 9 return a end
      a, b = 5, f()
      return a, b
    end)
    try("constructor", function()
      local k, x = 1, 5
      local t, u, v = { 1, [1] = 2 }, { [1] = 2, 1 }, { [k] = x, [2] = x, x }
      return t[1], u[1], v[1], v[2]
    end)
    try("constructor_key", function()
      local k = 1
      local function f() k = 2 return 5 end
      local t = { [k] = f(), "a" }
      return tostring(t[1]), t[2]
    end)
    try("operands", function()
      local a = 2
      local function f() a = 3 return 5 end
      return a + f(), a ^ f(), f() - a, a .. f(), a < f(), -a + f()
    end)
    try("exponent", function() local a = 2 local function f() a = 9 return 5 end return a ^ f() end)
    try("arguments", function()
      local a = 1
      local function f() a = 9 return 5 end
      return select(1, a, f(), a)
    end)
    try("receiver", function()
      local o = { n = 1, m = function(self, x) return self.n + x end }
      local old = o
      local function f() o = { n = 100, m = old.m } return 1 end
      return o:m(f())
    end)
    try("parentheses", function()
      local k, t, z = "a", {}
      local function f() k = "b" return 1 end
      t[(k)], z = f(), 2
      return tostring(t.a), t.b, (k) .. f()
    end)
    try("callee", function()
      local g = function() return "old" end
      local function f() g = function() return "new" end end
      return g(f())
    end)
    try("nested", function() local x = 3 return 2 ^ 63 .. "", -x ^ 2 .. "", #"ab" .. "", 2 ^ 3 ^ 2, 2 ^ -1 .. 1 end)
    try("steps", function()
      local n, last = 0, 0
      for i = 0, 1, 0.1 do n, last = n + 1, i end
      for i = 3, 1, -1 do n = n * 10 + i end
      return n, string.format("%.17g", last)
    end)
    try("zero_key", function() local t = { [-0] = "zero" } for k in pairs(t) do return tostring(k), t[0] end end)
    return { out = out }
  end,
}
