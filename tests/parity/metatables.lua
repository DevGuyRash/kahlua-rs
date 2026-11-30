-- Every metamethod, and what getmetatable, setmetatable and the raw accessors do around them.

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

local function caught(label, f, ...)
	local ok, value = pcall(f, ...)
	print(label, ok, type(value), shape(value))
end

local handlers = {}
handlers.__add = function(a, b)
	return "add(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__sub = function(a, b)
	return "sub(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__mul = function(a, b)
	return "mul(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__div = function(a, b)
	return "div(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__mod = function(a, b)
	return "mod(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__pow = function(a, b)
	return "pow(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__unm = function(a)
	return "unm(" .. type(a) .. ")"
end
handlers.__concat = function(a, b)
	return "concat(" .. type(a) .. "," .. type(b) .. ")"
end
handlers.__len = function()
	return 99
end
handlers.__eq = function()
	return true
end
handlers.__lt = function()
	return true
end
handlers.__le = function()
	return false
end
handlers.__index = function(_, key)
	return "index:" .. tostring(key)
end
handlers.__newindex = function(t, key, value)
	rawset(t, "stored:" .. tostring(key), value)
end
handlers.__call = function(_, ...)
	return "call", select("#", ...), ...
end
handlers.__tostring = function()
	return "a described table"
end

local t = setmetatable({}, handlers)
local other = setmetatable({}, handlers)

print("add", t + 1, 1 + t, t + t)
print("sub", t - 1, 1 - t)
print("mul", t * 2, 2 * t)
print("div", t / 2, 2 / t)
print("mod", t % 2, 2 % t)
print("pow", t ^ 2, 2 ^ t)
print("unm", -t)
print("concat", t .. "x", "x" .. t, t .. 1, t .. t)
print("len", #t)
print("eq same handler", t == other, t ~= other)
print("eq different", t == {}, {} == t)
print("eq self", t == t)
print("lt", t < other, other < t)
print("le", t <= other)
print("index missing", t.missing, t[1])
print("index present", (function()
	rawset(t, "own", "mine")
	return t.own
end)())
print("newindex", (function()
	t.fresh = "value"
	return rawget(t, "fresh"), rawget(t, "stored:fresh")
end)())
print("newindex existing", (function()
	t.own = "replaced"
	return rawget(t, "own"), rawget(t, "stored:own")
end)())
print("call", t(1, 2))
print("tostring", tostring(t))
print("getmetatable", getmetatable(t) == handlers)
print("type", type(t))

local protected = setmetatable({}, { __metatable = "locked" })
print("protected getmetatable", getmetatable(protected))
caught("protected setmetatable", setmetatable, protected, {})

local table_index = setmetatable({}, { __index = { inherited = "from the base" } })
print("index table", table_index.inherited, tostring(table_index.absent), rawget(table_index, "inherited"))
local store = {}
local proxy = setmetatable({}, { __index = store, __newindex = store })
proxy.key = "through the proxy"
print("proxy", store.key, tostring(rawget(proxy, "key")), proxy.key)

local base = { shallow = "one deep" }
local middle = setmetatable({}, { __index = base })
local top = setmetatable({}, { __index = middle })
print("chain", top.shallow, tostring(top.missing))

print("no metatable", tostring(getmetatable({})), tostring(getmetatable(5)), tostring(getmetatable(nil)), tostring(getmetatable(true)))
print("string metatable", getmetatable("") ~= nil, type(getmetatable("").__index))
print("set to nil", (function()
	local cleared = setmetatable({}, { __index = base })
	setmetatable(cleared, nil)
	return tostring(getmetatable(cleared)), tostring(cleared.shallow)
end)())
print("setmetatable returns", (function()
	local fresh = {}
	return setmetatable(fresh, {}) == fresh
end)())

print("rawequal", rawequal(t, other), rawequal(t, t), rawequal(1, 1), rawequal("a", "a"), rawequal({}, {}))
print("rawlen style", #setmetatable({ 1, 2, 3 }, handlers))

local arithmetic_only = setmetatable({}, {
	__add = function()
		return "only add"
	end,
})
print("one handler", arithmetic_only + 1)
caught("missing handler", function()
	return arithmetic_only - 1
end)

local number_like = setmetatable({}, {
	__tostring = function()
		return "NUMBER"
	end,
})
print("tostring handler", tostring(number_like))
print("tostring twice", tostring(number_like) .. "/" .. tostring(number_like))

local comparison_mixed = setmetatable({}, {
	__lt = function()
		return true
	end,
})
caught("lt one side", function()
	return comparison_mixed < 5
end)
caught("lt other side", function()
	return 5 < comparison_mixed
end)

local eq_number = setmetatable({}, {
	__eq = function()
		return true
	end,
})
print("eq with a number", eq_number == 5, 5 == eq_number)

local index_self
index_self = setmetatable({}, {
	__index = function(_, key)
		return key == "stop" and "stopped" or index_self[key == "a" and "stop" or "a"]
	end,
})
print("index recursion", index_self.a)

local counting = { calls = 0 }
local counted = setmetatable({}, {
	__index = function(_, key)
		counting.calls = counting.calls + 1
		return nil
	end,
})
local _ = counted.one
local _ = counted.two
print("index called", counting.calls)

print("metamethods on strings", ("a") .. ("b"), #("abc"))
print("__index on a userdata class", type(getmetatable("")))
