-- What a Kahlua writes into a message besides the message: the class of the Java exception that carried it,
-- and the name some sites add after "in".
--
-- Upstream adds neither, so this probe is about a Kahlua that does. The name is the question: for a native
-- it has been the native's own, and for an operator it has looked like the first argument of a frame rather
-- than anything the failing code is called. So every case here runs in a frame of a known shape, carrying a
-- sentinel whose text says where it sat: SELF-<n> is the failing function's own first argument, OUTER-<n> is
-- the first argument of the function that called it. Whichever appears in a message names the rule.

local function shape(value)
	local kind = type(value)
	if kind == "string" then
		local stop = string.find(value, "\n", 1, true)
		local first = stop and string.sub(value, 1, stop - 1) or value
		return (string.gsub(first, "0x%x+", "0xID"))
	end
	if kind == "number" or kind == "boolean" or kind == "nil" then
		return tostring(value)
	end
	return "<" .. kind .. ">"
end

-- The failing function takes the sentinel as its own first argument.
local function with_own_argument(outer_sentinel, label, failing, self_sentinel)
	local ok, message = pcall(failing, self_sentinel)
	print(label .. " own", ok, shape(message))
end

-- The failing function takes nothing, so its first slot is not its own.
local function with_no_argument(outer_sentinel, label, failing)
	local ok, message = pcall(failing)
	print(label .. " none", ok, shape(message))
end

-- The failing function is a vararg one, called with the sentinel.
local function with_varargs(outer_sentinel, label, failing, self_sentinel)
	local ok, message = pcall(failing, self_sentinel)
	print(label .. " vararg", ok, shape(message))
end

-- Each failing operation three times over: as a function with a parameter, as one with none, and as a
-- vararg one. The sentinels differ per case so a recorded name says which frame it came from.
local cases = {
	{
		"add a table",
		function(s)
			return {} + 1
		end,
		function()
			return {} + 1
		end,
		function(...)
			return {} + 1
		end,
	},
	{
		"subtract a table",
		function(s)
			return 1 - {}
		end,
		function()
			return 1 - {}
		end,
		function(...)
			return 1 - {}
		end,
	},
	{
		"concat a table",
		function(s)
			return {} .. ""
		end,
		function()
			return {} .. ""
		end,
		function(...)
			return {} .. ""
		end,
	},
	{
		"length of a number",
		function(s)
			return #5
		end,
		function()
			return #5
		end,
		function(...)
			return #5
		end,
	},
	{
		"compare mixed",
		function(s)
			return 1 < "2"
		end,
		function()
			return 1 < "2"
		end,
		function(...)
			return 1 < "2"
		end,
	},
	{
		"call a nil",
		function(s)
			local f
			f()
		end,
		function()
			local f
			f()
		end,
		function(...)
			local f
			f()
		end,
	},
	{
		"index a nil",
		function(s)
			local t
			return t.field
		end,
		function()
			local t
			return t.field
		end,
		function(...)
			local t
			return t.field
		end,
	},
	{
		"write to a nil",
		function(s)
			local t
			t.field = 1
		end,
		function()
			local t
			t.field = 1
		end,
		function(...)
			local t
			t.field = 1
		end,
	},
	{
		"negate a table",
		function(s)
			return -{}
		end,
		function()
			return -{}
		end,
		function(...)
			return -{}
		end,
	},
	{
		"method on a table",
		function(s)
			local t = {}
			t:missing()
		end,
		function()
			local t = {}
			t:missing()
		end,
		function(...)
			local t = {}
			t:missing()
		end,
	},
}

for i = 1, #cases do
	local case = cases[i]
	local label = case[1]
	with_own_argument("OUTER-" .. i, label, case[2], "SELF-" .. i)
	with_no_argument("OUTER-" .. i, label, case[3])
	with_varargs("OUTER-" .. i, label, case[4], "SELF-" .. i)
end

-- A native that refuses, from a frame carrying a sentinel of its own: does the name stay the native's?
local natives = {
	{ "string.sub", string.sub, nil, 1 },
	{ "string.rep", string.rep, "x" },
	{ "string.upper", string.upper, 5 },
	{ "table.insert", table.insert, nil, 1 },
	{ "table.concat", table.concat, nil },
	{ "math.floor", math.floor, "x" },
	{ "math.max", math.max },
	{ "tonumber", tonumber, "10", 1 },
	{ "setmetatable", setmetatable, 1, {} },
	{ "unpack", unpack, nil },
	{ "select", select, 0, "a" },
	{ "coroutine.resume", coroutine.resume, 5 },
	{ "coroutine.status", coroutine.status, "x" },
	{ "rawset", rawset, {}, nil, 1 },
	{ "loadstring", loadstring, 5 },
}
for i = 1, #natives do
	local entry = natives[i]
	local name, f = entry[1], entry[2]
	local function call(sentinel)
		return f(entry[3], entry[4], entry[5])
	end
	with_own_argument("OUTER-N" .. i, "native " .. name, call, "SELF-N" .. i)
	with_no_argument("OUTER-N" .. i, "native " .. name, function()
		return f(entry[3], entry[4], entry[5])
	end)
end

-- `error` itself, with each kind of value, from a frame carrying a sentinel.
local raised = { "a message", 42, true, nil }
for i = 1, 4 do
	local value = raised[i]
	with_own_argument("OUTER-E" .. i, "error " .. i, function(sentinel)
		error(value)
	end, "SELF-E" .. i)
	with_own_argument("OUTER-L" .. i, "error level 0 " .. i, function(sentinel)
		error(value, 0)
	end, "SELF-L" .. i)
end
print("error a table", (function()
	local marker = {}
	local ok, caught = pcall(error, marker)
	return ok, type(caught), caught == marker
end)())

-- A failure inside a function a native called back into: the comparator of a sort, and a metamethod.
print("comparator", (function()
	local ok, message = pcall(table.sort, { 2, 1 }, function(a, b)
		return {} + 1
	end)
	return ok, shape(message)
end)())
print("metamethod", (function()
	local proxy = setmetatable({}, {
		__index = function(t, key)
			return {} + 1
		end,
	})
	local ok, message = pcall(function()
		return proxy.anything
	end)
	return ok, shape(message)
end)())
print("coroutine body", (function()
	local co = coroutine.create(function(sentinel)
		return {} + 1
	end)
	local alive, message = coroutine.resume(co, "SELF-CO")
	return alive, shape(message)
end)())

-- The same failure at the top of a chunk loaded by name, where no Lua frame is below it.
print("loaded chunk", (function()
	local chunk = loadstring("return {} + 1", "aname")
	local ok, message = pcall(chunk)
	return ok, shape(message)
end)())
