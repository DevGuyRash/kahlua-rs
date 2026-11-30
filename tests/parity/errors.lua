-- Every kind of runtime error, with its message and its position, and error values that are not strings.
-- The chunk name in a message is this file's own name, so the runner must load it as `errors.lua`.

-- A value as text that never carries an identity: anything but a string, a number, a boolean or nil shows
-- only its type. A Kahlua's pcall also hands back the stack trace and the Java exception; a call is reported
-- through a helper that keeps only whether it returned and what it returned or failed with.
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

local function outcome(label, f, ...)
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

local function caught(label, f, ...)
	local ok, value = pcall(f, ...)
	print(label, ok, type(value), shape(value))
end

caught("index nil local", function()
	local x
	return x.y
end)
caught("index nil global", function()
	return undefined_global.field
end)
caught("index number", function()
	local n = 5
	return n.x
end)
caught("index boolean", function()
	local b = true
	return b.x
end)
caught("index string key", function()
	local x
	return x["key"]
end)
caught("write to nil", function()
	local x
	x.y = 1
end)
caught("write to number", function()
	local n = 5
	n.y = 1
end)
caught("call nil", function()
	local f
	f()
end)
caught("call nil global", function()
	no_such_function()
end)
caught("call number", function()
	local n = 5
	n()
end)
caught("call string", function()
	local s = "text"
	s()
end)
caught("call table", function()
	local t = {}
	t()
end)
caught("method on nil", function()
	local t
	t:method()
end)
caught("method missing", function()
	local t = {}
	t:method()
end)

caught("add table", function()
	return {} + 1
end)
caught("add nil", function()
	return nil + 1
end)
caught("add boolean", function()
	return true + 1
end)
caught("add bad string", function()
	return "x" + 1
end)
caught("subtract table", function()
	return 1 - {}
end)
caught("multiply nil", function()
	local n
	return n * 2
end)
caught("divide table", function()
	return {} / 2
end)
caught("modulo table", function()
	return {} % 2
end)
caught("power table", function()
	return {} ^ 2
end)
caught("negate table", function()
	return -{}
end)
caught("negate string", function()
	return -"abc"
end)

caught("concat table", function()
	return {} .. ""
end)
caught("concat nil", function()
	return nil .. ""
end)
caught("concat boolean", function()
	return true .. ""
end)
caught("length number", function()
	return #5
end)
caught("length nil", function()
	return #nil
end)
caught("length boolean", function()
	return #true
end)

caught("compare number string", function()
	return 1 < "2"
end)
caught("compare string number", function()
	return "2" < 1
end)
caught("compare tables", function()
	return {} < {}
end)
caught("compare booleans", function()
	return true < false
end)
caught("compare nil", function()
	return nil < nil
end)
caught("compare le mixed", function()
	return 1 <= "2"
end)
caught("for limit string", function()
	for _ = 1, "x" do
	end
end)
caught("for step zero", function()
	for _ = 1, 10, 0 do
		break
	end
end)
caught("for initial nil", function()
	local start
	for _ = start, 10 do
	end
end)

caught("error string", error, "boom")
caught("error level 0", error, "boom", 0)
caught("error level 2", function()
	error("from the caller", 2)
end)
caught("error level 3", function()
	error("from higher up", 3)
end)
caught("error nested level", function()
	local function inner()
		error("inner", 2)
	end
	inner()
end)
caught("error no arguments", error)
caught("error nil", error, nil)
caught("error number", error, 42)
caught("error boolean", error, true)
caught("error table", error, { code = 1 })
caught("error function", error, print)
caught("error in metamethod", function()
	local t = setmetatable({}, {
		__index = function()
			error("from __index")
		end,
	})
	return t.anything
end)
caught("error in comparator", function()
	table.sort({ 2, 1 }, function()
		error("from the comparator")
	end)
end)

-- What pcall itself hands back when the call failed: Lua 5.1 gives two values, and a Kahlua adds the stack
-- trace and the Java exception. Only the count and the types are recorded: a trace is long and an exception
-- carries an identity.
print("pcall result count", select("#", pcall(error, "counted")))
print("pcall result types", (function()
	local ok, message, trace, exception = pcall(error, "counted")
	return ok, type(message), type(trace), type(exception)
end)())
print("pcall result count on success", select("#", pcall(function()
	return 1, 2
end)))

local marker = {}
local ok, value = pcall(error, marker)
print("error keeps the value", ok, value == marker, type(value))
outcome("error with no position", error, "plain", 0)
outcome("pcall returns everything", function()
	return 1, 2, 3
end)
outcome("pcall of a non function", 5)
outcome("pcall of nil", nil)
outcome("pcall of a table", {})
outcome("pcall with arguments", function(a, b)
	return a + b
end, 3, 4)
outcome("pcall nested", pcall, error, "twice")
outcome("pcall no arguments", pcall)
caught("assert false", assert, false)
caught("assert nil", assert, nil)
caught("assert message", assert, false, "a message of my own")
caught("assert table message", assert, nil, { code = 2 })
print("assert passes", assert(1, 2, 3))
print("assert returns", assert("value"))

caught("string.sub nil", string.sub, nil, 1)
caught("string.sub no arguments", string.sub)
caught("string.upper number", string.upper, 5)
caught("string.format bad", string.format, "%d", {})
caught("string.find nil pattern", string.find, "abc")
caught("string.rep no count", string.rep, "x")
caught("table.concat nil", table.concat, nil)
caught("table.insert nil", table.insert, nil, 1)
caught("math.floor string", math.floor, "x")
caught("math.floor nil", math.floor)
caught("math.max no arguments", math.max)
caught("tonumber bad base", tonumber, "10", 1)
caught("tonumber no arguments", tonumber)
caught("tostring no arguments", tostring)
caught("type no arguments", type)
caught("setmetatable number", setmetatable, 1, {})
caught("setmetatable bad metatable", setmetatable, {}, 5)
caught("getmetatable no arguments", getmetatable)
caught("unpack nil", unpack, nil)
caught("unpack number", unpack, 5)
caught("select zero", select, 0, "a")
caught("select negative", select, -1, "a")
caught("select string", select, "x", "a")
caught("rawequal no arguments", rawequal)
caught("setfenv number", setfenv, 1, 5)
caught("coroutine.resume number", coroutine.resume, 5)
caught("coroutine.status number", coroutine.status, 5)
caught("loadstring number", loadstring, 5)
print("loadstring syntax error", (function()
	local chunk, message = loadstring("return +")
	return tostring(chunk), tostring(message)
end)())
print("loadstring unfinished", (function()
	local chunk, message = loadstring("if true then")
	return tostring(chunk), tostring(message)
end)())
outcome("loadstring runtime error", function()
	return (loadstring("error('from a loaded chunk')"))()
end)
outcome("loadstring named", function()
	return (loadstring("error('named chunk')", "mychunk"))()
end)
