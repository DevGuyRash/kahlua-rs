-- Function environments, select, unpack, tostring and tonumber, and what pcall gives back.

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

print("getfenv 1 is _G", getfenv(1) == _G)
outcome("getfenv 0", function()
	return getfenv(0) == _G
end)
print("getfenv a function", (function()
	local function inner() end
	return getfenv(inner) == _G
end)())
outcome("getfenv a native", function()
	return getfenv(print) == _G
end)
outcome("getfenv no argument", function()
	return getfenv() == _G
end)
outcome("getfenv deep level", getfenv, 10)

local reads_global = function()
	return value_from_the_environment
end
print("before setfenv", tostring(reads_global()))
setfenv(reads_global, { value_from_the_environment = "from the new table" })
print("after setfenv", reads_global())
print("globals untouched", tostring(value_from_the_environment))
print("setfenv returns the function", (function()
	local f = function() end
	return setfenv(f, {}) == f
end)())
caught("setfenv a native", setfenv, print, {})
caught("setfenv not a table", setfenv, function() end, 5)
print("setfenv a level", (function()
	local function scope()
		setfenv(1, { tostring = tostring, name = "level environment" })
		return name
	end
	return scope()
end)())
outcome("setfenv level 2", function()
	local function changer()
		setfenv(2, { inherited = "two levels up" })
	end
	changer()
	return inherited
end)

local chunk = loadstring("return from_the_chunk")
print("loadstring default env", tostring(chunk()))
setfenv(chunk, { from_the_chunk = "a loaded chunk sees it" })
print("loadstring new env", chunk())
print("loadstring returns values", (function()
	local f = loadstring("return 1, 2, 3")
	return f()
end)())
outcome("loadstring with arguments", function()
	return (loadstring("local a, b = ...; return (a or 0) + (b or 0)"))(3, 4)
end)
-- A chunk name of the wrong type is Java's failed cast, caught into the second result: no chunk.
print("loadstring number name", loadstring("return 42", 12))
print("loadstring boolean name", loadstring("return 42", true))
print("loadstring nil name", type(loadstring("return 42", nil)))
print("loadstring empty", (function()
	local f = loadstring("")
	return type(f), select("#", f())
end)())
outcome("loadstring name in error", function()
	return (loadstring("error('positioned')", "thename"))()
end)

print("select count", select("#"), select("#", 1), select("#", 1, nil, 3), select("#", nil))
print("select one", select(1, "a", "b", "c"))
print("select two", select(2, "a", "b", "c"))
print("select last", select(3, "a", "b", "c"))
print("select past the end", select(4, "a", "b", "c"))
caught("select zero", select, 0, "a")
caught("select negative", select, -1, "a", "b")
caught("select no arguments", select)
caught("select a table", select, {}, "a")

print("unpack", unpack({ 1, 2, 3 }))
print("unpack empty", unpack({}))
print("unpack from", unpack({ 1, 2, 3 }, 2))
print("unpack range", unpack({ 1, 2, 3 }, 2, 3))
print("unpack reversed range", unpack({ 1, 2, 3 }, 3, 2))
print("unpack past the end", unpack({ 1, 2, 3 }, 2, 5))
print("unpack holes", unpack({ 1, nil, 3 }))
print("unpack count", select("#", unpack({ 1, 2, 3 })), select("#", unpack({ 1, nil, 3 }, 1, 3)))
caught("unpack nil", unpack, nil)

print("tostring", tostring(nil), tostring(true), tostring(false), tostring(12), tostring(1.5), tostring("already"))
print("tostring a table has a type", type(tostring({})), type(tostring(print)))
print("tonumber", tostring(tonumber("12")), tostring(tonumber(12)), tostring(tonumber("  12  ")))
print("tonumber of other types", tostring(tonumber(nil)), tostring(tonumber(true)), tostring(tonumber({})), tostring(tonumber(print)))
print("type", type(nil), type(true), type(1), type("s"), type({}), type(print), type(coroutine.create(function() end)))

print("rawequal", rawequal(1, 1), rawequal("a", "a"), rawequal({}, {}), rawequal(nil, nil), rawequal(1, "1"))
print("rawget and rawset", (function()
	local t = setmetatable({}, {
		__index = function()
			return "from the handler"
		end,
	})
	rawset(t, "direct", "raw value")
	return rawget(t, "direct"), tostring(rawget(t, "absent")), t.absent
end)())

outcome("collectgarbage", collectgarbage)
-- `collectgarbage("count")` answers with the JVM's own heap figures, which are the machine's; only the
-- shape of the answer is recorded.
print("collectgarbage count", (function()
	local ok, used, free, total = pcall(collectgarbage, "count")
	return ok, type(used), type(free), type(total)
end)())
outcome("pcall returns everything", function()
	return 1, nil, 3
end)
outcome("pcall count", select("#", function()
	return 1, nil, 3
end))
outcome("pcall of pcall", pcall, function()
	return "deep"
end)

print("varargs", (function(...)
	return select("#", ...), ...
end)(1, nil, 3))
print("varargs table", (function(...)
	local packed = { ... }
	return #packed, packed[1], tostring(packed[2])
end)("a", "b"))
print("named and varargs", (function(first, ...)
	return first, select("#", ...)
end)(1, 2, 3))

print("upvalues", (function()
	local counter = 0
	local function step()
		counter = counter + 1
		return counter
	end
	return step(), step(), counter
end)())
print("closures are separate", (function()
	local function make()
		local n = 0
		return function()
			n = n + 1
			return n
		end
	end
	local a, b = make(), make()
	return a(), a(), b()
end)())

print("_G writes", (function()
	_G.added_global = "written through _G"
	return added_global
end)())
print("_G reads", _G.print == print, _G._G == _G)
print("global removal", (function()
	added_global = nil
	return tostring(_G.added_global)
end)())
