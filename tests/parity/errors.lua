-- Every kind of runtime error, with its message and its position, and error values that are not strings.
-- The chunk name in a message is this file's own name, so the runner must load it as `errors.lua`.

local function caught(label, f, ...)
	local ok, value = pcall(f, ...)
	local kind = type(value)
	if kind == "string" or kind == "number" or kind == "boolean" or kind == "nil" then
		print(label, ok, kind, tostring(value))
	else
		print(label, ok, kind, "<" .. kind .. ">")
	end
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

local marker = {}
local ok, value = pcall(error, marker)
print("error keeps the value", ok, value == marker, type(value))
print("error with no position", pcall(error, "plain", 0))
print("pcall returns everything", pcall(function()
	return 1, 2, 3
end))
print("pcall of a non function", pcall(5))
print("pcall of nil", pcall(nil))
print("pcall of a table", pcall({}))
print("pcall with arguments", pcall(function(a, b)
	return a + b
end, 3, 4))
print("pcall nested", pcall(pcall, error, "twice"))
print("pcall no arguments", pcall(pcall))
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
print("loadstring runtime error", (function()
	local chunk = loadstring("error('from a loaded chunk')")
	return pcall(chunk)
end)())
print("loadstring named", (function()
	local chunk = loadstring("error('named chunk')", "mychunk")
	return pcall(chunk)
end)())
