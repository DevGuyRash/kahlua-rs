-- What a Kahlua writes into a message besides the message: the class of the Java exception that carried it,
-- and the name some sites add after "in".
--
-- Upstream adds neither, so this probe is about a Kahlua that does. The name is the question: for a native
-- it has been the native's own, and for an operator it has looked like the first argument of a frame rather
-- than anything the failing code is called. So every case here runs in a frame of a known shape, carrying a
-- sentinel whose text says where it sat: SELF-<n> is the failing function's own first argument, OUTER-<n> is
-- the first argument of the function that called it. Whichever appears in a message names the rule.

local function shape(value, identity)
	local kind = type(value)
	if kind == "string" then
		if identity and string.sub(value, 1, #identity) == identity then
			value = identity .. (string.gsub(string.sub(value, #identity + 1), "^%x+", "ID", 1))
		end
		value = string.gsub(value, "\\", "\\\\")
		return (string.gsub(value, "\n", "\\n"))
	end
	if kind == "number" or kind == "boolean" or kind == "nil" then
		return tostring(value)
	end
	return "<" .. kind .. ">"
end

local function operation_message(label, message)
	local identity
	if label == "concat a table" then
		identity = "__concat not defined for operands: table 0x"
	end
	return shape(message, identity)
end

-- The failing function takes the sentinel as its own first argument.
local function with_own_argument(outer_sentinel, label, failing, self_sentinel)
	local ok, message = pcall(failing, self_sentinel)
	print(label .. " own", ok, operation_message(label, message))
end

-- The failing function takes nothing, so its first slot is not its own.
local function with_no_argument(outer_sentinel, label, failing)
	local ok, message = pcall(failing)
	print(label .. " none", ok, operation_message(label, message))
end

-- The failing function is a vararg one, called with the sentinel.
local function with_varargs(outer_sentinel, label, failing, self_sentinel)
	local ok, message = pcall(failing, self_sentinel)
	print(label .. " vararg", ok, operation_message(label, message))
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

-- Java's closure spelling is visible when a __tostring handler returns a closure.
local function closure_text(f)
	return tostring(setmetatable({}, { __tostring = function() return f end }))
end

local chunks = {
	{ "name declared local", "local function inner() end; return inner" },
	{ "name dotted method", "local t = {}; function t:method() end; return t.method" },
	{ "name before assignment", "local callback = function() end; return callback" },
	{ "name before argument", "local function take(_, f) return f end; return take('tag', function() end)" },
	{ "name without token", "return function() end" },
	{ "name from empty string", "local function take(_, f) return f end; return take('', function() end)" },
	{ "name after lookahead", "local function take(_) end; return ({take 'looked', slot = function() end}).slot" },
	{ "name reset by lookahead", "return ({slot = function() end}).slot" },
}
for i = 1, #chunks do
	local label, source = chunks[i][1], chunks[i][2]
	local f = assert(loadstring(source, "named-source"))()
	local ok, text = pcall(closure_text, f)
	print(label, ok, shape(text))
end

local function trace_frame()
	local x
	return x.field
end
local ok, message, trace = pcall(trace_frame)
print("named frame trace", ok, shape(trace))

local function original()
	return {} + 1
end
fixtureFirstAlias = original
fixtureGlobalAlias = original
fixtureGlobalAlias = nil
local ok, message, trace = pcall(fixtureFirstAlias)
print("dynamic global alias", ok, shape(message), shape(trace))
fixtureFirstAlias = nil

local marker = {}
local function raise_in_lua()
	error(marker, "prefix\n")
end
local ok, value, trace = pcall(raise_in_lua)
print("opcode error value", ok, type(value), value == marker, shape(value), shape(trace))
local ok, value, trace = pcall(error, marker, "prefix\n")
print("direct error value", ok, type(value), value == marker,
	shape(value, "se.krka.kahlua.vm.KahluaException table 0x"), shape(trace))

local function tail_nil()
	local f
	return f()
end
local function tail_number()
	local f = 5
	return f()
end
local ok, message = pcall(tail_nil)
print("tail call nil", ok, shape(message))
local ok, message = pcall(tail_number)
print("tail call number", ok, shape(message))

local function pattern_opcode()
	return string.find("abc", "%b")
end
local ok, message = pcall(pattern_opcode)
print("opcode pattern failure", ok, shape(message))

local function native_failure(label, f, ...)
	local ok, message = pcall(f, ...)
	print(label, ok, shape(message))
end
native_failure("native table.remove nil", table.remove, nil)
native_failure("native table.isempty nil", table.isempty, nil)
native_failure("native table.wipe nil", table.wipe, nil)
native_failure("native rawget nil", rawget, nil, 1)
native_failure("native rawset nil", rawset, nil, 1, 2)
native_failure("native tonumber nil radix", tonumber, nil, 16)
local saved_package = package
package = nil
native_failure("native bytecodeloader no package", bytecodeloader, "example")
package = {}
native_failure("native bytecodeloader no classpath", bytecodeloader, "example")
package = saved_package

local function alias_nil()
	local missing
	missing()
end
fixtureNilAlias = alias_nil
rawset(_G, "fixtureRawAlias", alias_nil)
local ok, message, trace = pcall(alias_nil)
print("nil call global alias", ok, shape(message), shape(trace))
fixtureNilAlias = nil
fixtureRawAlias = nil

local surrogate = string.char(55296)
local _, wrapped = pcall(error, surrogate)
local prefix = "se.krka.kahlua.vm.KahluaException "
print("wrapped surrogate", string.byte(wrapped, type(wrapped) == "string" and #wrapped > #prefix and #prefix + 1 or 1))
local function surrogate_index()
	local absent
	return absent[surrogate]
end
local _, index_message = pcall(surrogate_index)
local at = #"attempted index: " + 1
print("index surrogate", string.byte(index_message, at))
local named = assert(loadstring("return {} + 1", surrogate))
local _, name_message, name_trace = pcall(named)
print("trace name surrogate", string.byte(name_trace, 4))
print("message name surrogate", string.byte(name_message, #"__add not defined for operands in " + 1))
local ok, displayed = pcall(closure_text, named)
print("closure name surrogate", ok, ok and string.byte(displayed, #"function " + 1) or shape(displayed))

local function native_text(label, value, class)
	local ok, text = pcall(closure_text, value)
	print(label, ok, shape(text, class .. "@"))
	return ok and text
end
native_text("LuaCompiler object", loadstring, "se.krka.kahlua.luaj.compiler.LuaCompiler")
local date = native_text("OsLib date object", os.date, "se.krka.kahlua.stdlib.OsLib")
local time = native_text("OsLib time object", os.time, "se.krka.kahlua.stdlib.OsLib")
print("distinct native identities", date ~= time)
native_text("table iterator object", (table.pairs({})), "se.krka.kahlua.j2se.KahluaTableImpl$1")
native_text("array iterator object", (table.pairs(table.newarray())), "se.krka.kahlua.vm.KahluaArray$1")

local function named_child_failure()
	local absent
	return absent.x
end
local function tail_resume()
	local c = coroutine.create(named_child_failure)
	return coroutine.resume(c)
end
local function record_resume(ok, message, trace)
	print("tail resume under pcall", ok, shape(message), shape(trace))
end
record_resume(pcall(tail_resume))

local function bad_file()
	return require("modules/bad")
end
local ok, message = pcall(bad_file)
print("require smart quote", ok, shape(message))
local function invalid_source(label, text)
	local chunk, message = loadstring(text, "invalid.lua")
	print(label, type(chunk), shape(message))
end
invalid_source("loadstring smart quote", "x = " .. string.char(8220) .. "hi" .. string.char(8221))
invalid_source("loadstring BOM", string.char(65279) .. "return 1")
invalid_source("loadstring nonbreaking space", "x =" .. string.char(160) .. "1")
native_failure("native table.concat last nil", table.concat, {}, "", 1, nil)
