-- 沙箱标准库。`host` 是只在这里可见的宿主原语。
--
-- 插件看得到的结果与旧 VM 一致：数字文本、并列元素的排序、越界参数。
-- 原生函数不经过安全点，按处理的字节数另记工作量；失败的调用不记。
local host = ...
local charge, exhausted, plain_table = host.charge, host.exhausted, host.plain_table
local number_text, number_parse, number_format = host.number_text, host.number_parse, host.number_format

local native = table.clone(string)
local raw_next, raw_tostring, raw_setmetatable, raw_unpack = next, tostring, setmetatable, unpack
local raw_concat, raw_sort, raw_insert, raw_remove = table.concat, table.sort, table.insert, table.remove

-- 小操作的成本已经算在调用本身里。
local function work(bytes)
  if bytes >= 1024 then charge(bytes) end
end

-- 表的一个元素按 16 字节计。
local function moved(items)
  if items >= 64 then charge(items * 16) end
end

-- ---- 参数检查 ----
-- 错误定位到调用标准库的那一行：从这些函数往上数，第 3 层是插件。
local function kind_of(value)
  return if value == nil then "nil" else type(value)
end

local function text(value)
  if type(value) ~= "number" then return value end
  if value % 1 == 0 and value > -1e14 and value < 1e14 and (value ~= 0 or 1 / value > 0) then
    return raw_tostring(value)
  end
  return number_text(value)
end

local function text_argument(value, index, name)
  if type(value) == "string" then return value end
  if type(value) == "number" then return text(value) end
  error(`bad argument #{index} to '{name}' (string expected, got {kind_of(value)})`, 3)
end

local function number_argument(value, index, name)
  if type(value) == "number" then return value end
  local number = if type(value) == "string" then number_parse(value) else nil
  if number then return number end
  error(`bad argument #{index} to '{name}' (number expected, got {kind_of(value)})`, 3)
end

local function table_argument(value, index, name)
  if type(value) == "table" then return value end
  error(`bad argument #{index} to '{name}' (table expected, got {kind_of(value)})`, 3)
end

-- ---- 长度 ----
-- 带空洞的表有不止一个合法长度，取到哪个由 VM 的内部布局决定，所以报错而不是挑一个。
-- `__len` 对表不起作用，和旧 VM 一样。
local measure = host.measure

local function gap(hole, key)
  return `length of a list with a gap: [{hole}] is nil but [{key}] is set; `
    .. "leave nil items out, or count them yourself"
end

local function length(t)
  local size, hole, key = measure(t)
  if not size then error(gap(hole, key), 3) end
  return size
end

function __synap_len(value)
  if type(value) == "table" then
    local size, hole, key = measure(value)
    if not size then error(gap(hole, key), 2) end
    return size
  elseif type(value) == "string" then
    return #value
  end
  error(`attempt to get length of a {kind_of(value)} value`, 2)
end

-- ---- 基础函数 ----
function tostring(...)
  if select("#", ...) == 0 then error("bad argument #1 to 'tostring' (value expected)", 2) end
  local value = ...
  local kind = type(value)
  if kind == "string" or kind == "number" then return text(value) end
  if kind == "nil" or kind == "boolean" then return raw_tostring(value) end
  -- table / function 等的默认写法带内存地址，结果不确定。
  return kind
end

function tonumber(...)
  if select("#", ...) == 0 then error("bad argument #1 to 'tonumber' (value expected)", 2) end
  local value, base = ...
  if type(value) == "number" and base == nil then return value end
  local result, message = number_parse(value, base)
  if message then error(message, 2) end
  return result
end

-- 预算一旦耗尽，pcall / xpcall 不能把它吞掉：返回后立即重新抛出。
local raw_pcall, raw_xpcall = pcall, xpcall
local function guard(...)
  if exhausted() then error("instruction limit exceeded", 0) end
  return ...
end
function pcall(...) return guard(raw_pcall(...)) end
function xpcall(...) return guard(raw_xpcall(...)) end

function setmetatable(target, metatable)
  if type(metatable) == "table" and rawget(metatable, "__mode") ~= nil then
    error("weak tables are not available: their contents depend on garbage collection", 2)
  end
  return raw_setmetatable(target, metatable)
end

function unpack(t, first, last)
  table_argument(t, 1, "unpack")
  first = if first == nil then 1 else number_argument(first, 2, "unpack")
  last = if last == nil then length(t) else number_argument(last, 3, "unpack")
  if last - first >= 8000 then error("too many results to unpack", 2) end
  moved(last - first)
  return raw_unpack(t, first, last)
end

-- ---- 遍历 ----
-- 任何一种遍历都按键排序：数字、字符串、布尔。哈希顺序随 VM 和插入历史变化。
local function sorted_pairs(t, level)
  local keys, strings, no, yes = {}, {}, false, false
  for key in raw_next, t do
    local kind = type(key)
    if kind == "number" then
      -- 键 -0 和 0 是同一个，旧 VM 总是给出 0。
      raw_insert(keys, key + 0)
    elseif kind == "string" then
      raw_insert(strings, key)
    elseif key == true then
      yes = true
    elseif key == false then
      no = true
    else
      error("pairs: unsupported key type " .. kind, level + 1)
    end
  end
  moved(#keys + #strings)
  raw_sort(keys)
  raw_sort(strings)
  table.move(strings, 1, #strings, #keys + 1, keys)
  if no then raw_insert(keys, false) end
  if yes then raw_insert(keys, true) end
  local index = 0
  return function()
    index += 1
    local key = keys[index]
    if key == nil then return nil end
    return key, t[key]
  end
end

function pairs(t) return sorted_pairs(table_argument(t, 1, "pairs"), 2) end

-- `for k, v in t do` 与 `pairs(t)` 同序；`__iter`、`__call` 仍按 Luau 的规则走。
function __synap_iter(...)
  local source = ...
  if type(source) == "table" and plain_table(source) then return sorted_pairs(source, 2) end
  return ...
end

-- ---- 运算 ----
function __synap_text(value)
  if type(value) == "string" then
    work(#value)
    return value
  end
  return text(value)
end

-- 旧 VM 先写常量字段。计算出的键撞上写在后面的常量字段时，两台 VM 留下的值不同。
local function distinct(key, later)
  if key ~= nil and later[key] then
    error(`table sets key {text(key)} twice; put computed keys last, or remove one of them`, 3)
  end
end

function __synap_key(key, later)
  distinct(key, later)
  return key
end

function __synap_field(value, key, later)
  distinct(key, later)
  return value
end

-- 旧 VM 会一直循环，Luau 一次也不执行。
function __synap_step(step)
  if step == 0 then error("'for' step is zero", 2) end
  return step
end

-- 常数经过一次调用就不再是常数，也就用不上 VM 的捷径。
function __synap_exponent(value) return value end

function __synap_receiver(value) return value end

__synap_charge = charge

-- ---- string ----
for _, name in { "lower", "reverse", "upper" } do
  local call = native[name]
  string[name] = function(s)
    s = text_argument(s, 1, name)
    work(#s)
    return call(s)
  end
end

function string.len(s) return #text_argument(s, 1, "len") end

function string.sub(s, first, last)
  s = text_argument(s, 1, "sub")
  first = number_argument(first, 2, "sub")
  last = if last == nil then -1 else number_argument(last, 3, "sub")
  local result = native.sub(s, first, last)
  work(#result)
  return result
end

function string.byte(s, first, last)
  s = text_argument(s, 1, "byte")
  first = if first == nil then 1 else number_argument(first, 2, "byte")
  last = if last == nil then first else number_argument(last, 3, "byte")
  if #s >= 8000 and #native.sub(s, first, last) >= 8000 then
    error("string slice too long", 2)
  end
  return native.byte(s, first, last)
end

function string.rep(s, count, separator)
  s = text_argument(s, 1, "rep")
  count = number_argument(count, 2, "rep")
  local result
  if separator ~= nil and count >= 2 then
    result = s .. native.rep(text_argument(separator, 3, "rep") .. s, count - 1)
  else
    result = native.rep(s, count)
  end
  work(#result)
  return result
end

function string.format(template, ...)
  local result, message = number_format(text_argument(template, 1, "format"), ...)
  if message then error(message, 2) end
  work(#result)
  return result
end

-- 旧 VM 把越过结尾的起点当作结尾。
local function start(s, init)
  return if init > #s + 1 then #s + 1 else init
end

function string.find(s, pattern, init, plain)
  s = text_argument(s, 1, "find")
  pattern = text_argument(pattern, 2, "find")
  init = if init == nil then 1 else start(s, number_argument(init, 3, "find"))
  if plain or (#s >= 1024 and not native.find(pattern, "[%^%$%*%+%?%.%(%[%%%-]")) then
    return host.find(s, pattern, init)
  end
  return native.find(s, pattern, init)
end

function string.match(s, pattern, init)
  s = text_argument(s, 1, "match")
  pattern = text_argument(pattern, 2, "match")
  init = if init == nil then 1 else start(s, number_argument(init, 3, "match"))
  return native.match(s, pattern, init)
end

function string.gmatch(s, pattern)
  s = text_argument(s, 1, "gmatch")
  return native.gmatch(s, text_argument(pattern, 2, "gmatch"))
end

function string.gsub(s, pattern, replacement, limit)
  s = text_argument(s, 1, "gsub")
  pattern = text_argument(pattern, 2, "gsub")
  if limit ~= nil then limit = number_argument(limit, 4, "gsub") end
  local kind = type(replacement)
  if kind == "function" then
    local call = replacement
    replacement = function(...) return (text(call(...))) end
  elseif kind == "table" then
    local map = replacement
    replacement = function(key) return (text(map[key])) end
  elseif kind == "string" or kind == "number" then
    replacement = text(replacement)
    if native.find(replacement, "%%[^%d%%]") then
      -- `%` 后面不是数字时取字面字符。
      replacement = native.gsub(replacement, "%%([^%d])", function(c)
        return if c == "%" then "%%" else c
      end)
    end
  else
    error(`bad argument #3 to 'gsub' (string/function/table expected, got {kind_of(replacement)})`, 2)
  end
  local result, count = native.gsub(s, pattern, replacement, limit)
  work(#result)
  return result, count
end

function string.split(s, separator)
  s = text_argument(s, 1, "split")
  separator = if separator == nil then "," else text_argument(separator, 2, "split")
  work(#s * (#separator + 1))
  return native.split(s, separator)
end

-- 字符串参与算术时按 `tonumber` 的规则读数字。
local strings = getmetatable("")
for name, apply in {
  __add = function(a, b) return a + b end,
  __sub = function(a, b) return a - b end,
  __mul = function(a, b) return a * b end,
  __div = function(a, b) return a / b end,
  __idiv = function(a, b) return a // b end,
  __mod = function(a, b) return a % b end,
  __pow = function(a, b) return a ^ b end,
  __unm = function(a) return -a end,
} do
  strings[name] = function(left, right)
    if name == "__unm" then right = left end
    local a = if type(left) == "string" then number_parse(left) else left
    local b = if type(right) == "string" then number_parse(right) else right
    if type(a) ~= "number" or type(b) ~= "number" then
      error(`attempt to perform arithmetic on {kind_of(left)} and {kind_of(right)}`, 2)
    end
    return apply(a, b)
  end
end
strings.__metatable = false
table.freeze(strings)

-- ---- table ----
function table.concat(t, separator, first, last)
  table_argument(t, 1, "concat")
  separator = if separator == nil then "" else text_argument(separator, 2, "concat")
  first = if first == nil then 1 else number_argument(first, 3, "concat")
  last = if last == nil then length(t) else number_argument(last, 4, "concat")
  local out = {}
  for index = first, last do
    local value = rawget(t, index)
    if type(value) == "number" then
      value = text(value)
    elseif type(value) ~= "string" then
      error(`invalid value ({kind_of(value)}) at index {index} in table for 'concat'`, 2)
    end
    raw_insert(out, value)
  end
  local result = raw_concat(out, separator)
  work(#result)
  return result
end

function table.insert(t, ...)
  table_argument(t, 1, "insert")
  local size = length(t)
  if select("#", ...) ~= 2 then return raw_insert(t, ...) end
  local position, value = ...
  position = number_argument(position, 2, "insert")
  if position < 1 then
    -- 旧 VM 在 0 或负位置也会逐个后移。
    for index = size + 1, position + 1, -1 do t[index] = rawget(t, index - 1) end
  end
  moved(size)
  return raw_insert(t, position, value)
end

function table.remove(t, position)
  table_argument(t, 1, "remove")
  local size = length(t)
  if position == nil then return raw_remove(t) end
  moved(size)
  return raw_remove(t, number_argument(position, 2, "remove"))
end

-- 比较函数视为相等的元素，次序由算法决定，所以算法是结果的一部分。
-- 比较函数自相矛盾时返回 false。
local function sort_range(a, low, high, less)
  while low < high do
    if less(a[high], a[low]) then a[low], a[high] = a[high], a[low] end
    if high - low == 1 then break end
    local i = (low + high) // 2
    if less(a[i], a[low]) then
      a[i], a[low] = a[low], a[i]
    elseif less(a[high], a[i]) then
      a[i], a[high] = a[high], a[i]
    end
    if high - low == 2 then break end
    local pivot = a[i]
    a[i], a[high - 1] = a[high - 1], pivot
    i = low
    local j = high - 1
    while true do
      i += 1
      while less(a[i], pivot) do
        if i >= high then return false end
        i += 1
      end
      j -= 1
      while less(pivot, a[j]) do
        if j <= low then return false end
        j -= 1
      end
      if j < i then break end
      a[i], a[j] = a[j], a[i]
    end
    a[high - 1], a[i] = a[i], a[high - 1]
    local ordered
    if i - low < high - i then
      ordered = sort_range(a, low, i - 1, less)
      low = i + 1
    else
      ordered = sort_range(a, i + 1, high, less)
      high = i - 1
    end
    if not ordered then return false end
  end
  return true
end

function table.sort(t, less)
  table_argument(t, 1, "sort")
  if less ~= nil and type(less) ~= "function" then
    error(`bad argument #2 to 'sort' (function expected, got {kind_of(less)})`, 2)
  end
  local size, copy, total = length(t), {}, less == nil
  for index = 1, size do
    local value = rawget(t, index)
    copy[index] = value
    -- 全序的数字与字符串没有可辨认的并列，用原生排序。-0、NaN 和带元表的值不算。
    if total and type(value) ~= "string" then
      total = type(value) == "number" and value == value and (value ~= 0 or 1 / value > 0)
    end
  end
  if total then
    raw_sort(copy)
    moved(size)
  elseif not sort_range(copy, 1, size, less or function(a, b) return a < b end) then
    error("invalid order function for sorting", 2)
  end
  for index = 1, size do t[index] = copy[index] end
end

function table.getn(t) return length(table_argument(t, 1, "getn")) end

for _, name in { "clear", "clone", "find", "maxn", "move", "pack", "create" } do
  local call = table[name]
  table[name] = function(t, ...)
    if type(t) == "table" then moved(#t) end
    local result = call(t, ...)
    if name == "create" then moved(t) end
    return result
  end
end
table.unpack = unpack

-- ---- math ----
-- 相等或遇到 NaN 时取后一个参数，-0 与 0 也因此分得清。
for name, pick in {
  max = function(a, b) return if a > b then a else b end,
  min = function(a, b) return if a < b then a else b end,
} do
  math[name] = function(first, ...)
    local best = number_argument(first, 1, name)
    for index = 1, select("#", ...) do
      best = pick(best, number_argument((select(index, ...)), index + 1, name))
    end
    return best
  end
end

-- Luau 用除法，末位不同。
function math.deg(x) return number_argument(x, 1, "deg") * (180 / math.pi) end

local log = math.log
function math.log(x, ...)
  if select("#", ...) == 0 then return log(x) end
  local base = ...
  return log(x, 2) * (1 / log(base, 2))
end
