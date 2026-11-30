-- Tables, keys and the table library, without relying on iteration order: `tableorder.lua` has that.

local function dump(t)
	local parts = {}
	for i = 1, #t do
		parts[#parts + 1] = tostring(t[i])
	end
	return "#" .. #t .. "[" .. table.concat(parts, ",") .. "]"
end

-- One call: whether it returned, and then every value it returned, or the message it failed with.
-- A Kahlua's pcall hands back the stack trace and the Java exception as well as the message; neither is
-- printed, since a trace is long and an exception object carries an identity.
local function shape(value)
	local kind = type(value)
	if kind == "string" then
		-- Kahlua writes a table's own identity into some of its messages; an address is never recorded.
		return (string.gsub(value, "0x%x+", "0xID"))
	end
	if kind == "number" or kind == "boolean" or kind == "nil" then
		return tostring(value)
	end
	return "<" .. kind .. ">"
end

local function try(label, f, ...)
	local function record(ok, ...)
		if not ok then
			print(label, false, shape((...)))
			return
		end
		local parts = {}
		for i = 1, select("#", ...) do
			parts[#parts + 1] = shape((select(i, ...)))
		end
		print(label, true, table.concat(parts, "\t"))
	end
	record(pcall(f, ...))
end

print("len", #{}, #{ 1, 2, 3 }, #{ "a" }, #{ nil }, #{ 1, nil }, #{ 1, nil, 3 }, #{ nil, nil, 3 })
local holes = { [1] = 1, [2] = 2, [4] = 4 }
print("len holes", #holes)
local sparse = { [2] = 2 }
print("len sparse", #sparse)
local big = {}
for i = 1, 10 do
	big[i] = i
end
big[5] = nil
print("len after hole", #big)
big[5] = 5
print("len after fill", #big)
local appended = {}
appended[1] = "a"
appended[2] = "b"
appended[3] = "c"
appended[3] = nil
print("len after truncate", #appended)

local inserted = {}
table.insert(inserted, "a")
table.insert(inserted, "b")
table.insert(inserted, 1, "c")
table.insert(inserted, 2, "d")
print("insert", dump(inserted))
print("remove last", tostring(table.remove(inserted)), dump(inserted))
print("remove first", tostring(table.remove(inserted, 1)), dump(inserted))
print("remove middle", tostring(table.remove(inserted, 1)), dump(inserted))
try("remove empty", table.remove, {})
try("remove out of range", table.remove, { 1, 2 }, 9)
try("remove zero", table.remove, { 1, 2 }, 0)
try("insert out of range", table.insert, { 1, 2 }, 9, "z")
try("insert no value", table.insert, {})
try("insert nil table", table.insert, nil, 1)

print("concat", table.concat({ 1, 2, 3 }), table.concat({ 1, 2, 3 }, "-"), "[" .. table.concat({}, "-") .. "]")
print("concat range", table.concat({ 1, 2, 3 }, "-", 2, 3), "[" .. table.concat({ 1, 2, 3 }, "-", 3, 2) .. "]")
print("concat strings", table.concat({ "a", "b" }, ", "))
print("concat numbers", table.concat({ 1.5, 1e15, 1 / 3 }, " "))
try("concat tables", table.concat, { {} }, ",")
try("concat booleans", table.concat, { true }, ",")
try("concat nil hole", table.concat, { 1, nil, 3 }, ",", 1, 3)
try("concat nil", table.concat, nil)

print("rawget rawset", (function()
	local t = {}
	rawset(t, "k", "v")
	return rawget(t, "k"), rawget(t, "missing"), rawget(t, 1)
end)())
try("rawset nil key", rawset, {}, nil, 1)
try("rawget nil key", rawget, {}, nil)
try("rawset nan key", rawset, {}, 0 / 0, 1)

-- Keys follow Java's Double.equals: 0.0 and -0.0 are two keys, and NaN equals itself.
local keys = {}
local zero = 0
local minus = -zero
keys[zero] = "zero"
keys[minus] = "minus zero"
print("zero keys", tostring(keys[0]), tostring(keys[zero]), tostring(keys[minus]), tostring(keys[-0.0]))
local nan = 0 / 0
local stored = pcall(function()
	keys[nan] = "nan"
end)
print("nan key stored", stored, tostring(keys[nan]), tostring(keys[0 / 0]))
print("nil key read", tostring(keys[nil]))
try("nil key write", function()
	keys[nil] = 1
end)
print("integral key", (function()
	local t = {}
	t[1] = "one"
	return t[1.0], t["1"], tostring(t["1"])
end)())
print("string number keys", (function()
	local t = {}
	t["1"] = "text"
	t[1] = "number"
	return t["1"], t[1]
end)())
print("boolean keys", (function()
	local t = {}
	t[true] = "yes"
	t[false] = "no"
	return t[true], t[false]
end)())
print("table key", (function()
	local k = {}
	local t = {}
	t[k] = "held"
	return t[k], tostring(t[{}])
end)())

print("constructor mixed", (function()
	local t = { 1, 2, x = "ex", [10] = "ten", 3 }
	return #t, t[1], t[2], t[3], t.x, t[10]
end)())
print("constructor trailing", (function()
	local t = { 1, 2, 3, }
	return #t
end)())
print("constructor nested", (function()
	local t = { { 1 }, { 2 } }
	return #t, t[1][1], t[2][1]
end)())

print("isempty", type(table.isempty))
try("isempty empty", table.isempty, {})
try("isempty full", table.isempty, { 1 })
print("wipe", type(table.wipe))
try("wipe", function()
	local t = { 1, 2 }
	table.wipe(t)
	return #t
end)
print("maxn", type(table.maxn))
try("maxn", table.maxn, { 1, 2, [10] = 10 })
print("next", type(next), type(table.next))
print("newarray", type(table.newarray))
print("ipairs", type(ipairs), type(table.ipairs))
print("pairs", type(pairs), type(table.pairs))

local collected = {}
for i, v in ipairs({ "a", "b", "c" }) do
	collected[#collected + 1] = i .. v
end
print("ipairs walk", table.concat(collected, ","))
local stops = {}
for i, v in ipairs({ "a", nil, "c" }) do
	stops[#stops + 1] = i .. tostring(v)
end
print("ipairs hole", table.concat(stops, ","), #stops)
local none = {}
for i, v in ipairs({}) do
	none[#none + 1] = i
end
print("ipairs empty", #none)
try("ipairs nil", ipairs, nil)
try("pairs nil", pairs, nil)
try("pairs number", pairs, 5)

-- Whether the iterators and the length operator reach through __index, which tells a native ipairs from
-- the Lua one in stdlib.lua.
print("ipairs through __index", (function()
	local proxy = setmetatable({}, { __index = { "a", "b", "c" } })
	local seen = {}
	for i, v in ipairs(proxy) do
		seen[#seen + 1] = i .. v
	end
	return "[" .. table.concat(seen, ",") .. "]", #seen
end)())
print("pairs through __index", (function()
	local proxy = setmetatable({}, { __index = { a = 1, b = 2 } })
	local count = 0
	for _ in pairs(proxy) do
		count = count + 1
	end
	return count
end)())
print("len through __index", (function()
	local proxy = setmetatable({}, { __index = { 1, 2, 3 } })
	return #proxy
end)())
try("concat through __index", function()
	local proxy = setmetatable({}, { __index = { "a", "b" } })
	return table.concat(proxy, "-", 1, 2)
end)
try("insert through metatable", function()
	local kept = {}
	local proxy = setmetatable({}, {
		__index = kept,
		__newindex = kept,
	})
	table.insert(proxy, "pushed")
	return tostring(rawget(proxy, 1)), tostring(kept[1])
end)
