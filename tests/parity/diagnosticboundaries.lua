-- Cold paths that preserve Java UTF-16 text and native exception class names.
local function units(value)
	if type(value) ~= "string" then return type(value) end
	local out = {}
	for i = 1, #value do
		local c = string.byte(value, i)
		if c < 32 or c == 60 or c > 126 then
			out[#out + 1] = "<" .. c .. ">"
		else
			out[#out + 1] = string.char(c)
		end
	end
	return table.concat(out)
end

local s = string.char(55296)
local ok, message = pcall(collectgarbage, s)
print("collectgarbage surrogate", ok, units(message))
local leaf = loadstring("local function leaf() local t; return t.x end; return leaf", s)()
local ok, message, trace = pcall(leaf)
print("nested source name surrogate", ok, units(message), units(trace))
local _, _, _, exception = pcall(function() error(s) end)
local ok, message, trace, thrown = pcall(string.gsub, "abc", "b", exception)
print("gsub exception replacement surrogate", ok, units(message), units(trace), units(tostring(thrown)))
local ok, message, trace = pcall(function() return {} .. s end)
local concat_prefix = "__concat not defined for operands: table 0x"
if type(message) == "string" and string.sub(message, 1, #concat_prefix) == concat_prefix then
	message = concat_prefix .. string.gsub(string.sub(message, #concat_prefix + 1), "^%x+", "ID", 1)
end
print("concat surrogate", ok, units(message), units(trace))

local function cast(label, value, identity)
	local ok, message = pcall(tostring, setmetatable({}, {
		__tostring = function() return value end,
	}))
	if identity and type(message) == "string" and string.sub(message, 1, #identity) == identity then
		local suffix = string.sub(message, #identity + 1)
		if string.find(suffix, "^%x+$") then message = identity .. "ID" end
	end
	print("native cast " .. label, ok, units(message))
end
cast("BaseLib", print)
cast("StringLib", string.sub)
cast("TableLib", table.insert)
cast("MathLib", math.abs)
cast("OsLib", os.date, "se.krka.kahlua.stdlib.OsLib@")
cast("RandomLib", newrandom, "se.krka.kahlua.stdlib.RandomLib@")
cast("LuaCompiler", loadstring, "se.krka.kahlua.luaj.compiler.LuaCompiler@")

local iterator = (ipairs({}))
local function lambda_identity(text)
	if type(text) ~= "string" then return text end
	local prefix = "se%.krka%.kahlua%.stdlib%.TableLib%$%$Lambda/0x"
	return (string.gsub(text, "(" .. prefix .. ")%x+@%x+", "%1ID@ID", 1))
end
local function failing_iterator(label, ...)
	local ok, message, trace = pcall(iterator, ...)
	-- Keep the bytecode source marker and line number while eliding the upstream build directory.
	if type(trace) == "string" then
		trace = string.gsub(trace, "^at @/[^\n]*/(stdlib%.lua:%d+\n)$", "at @<build path>/%1", 1)
	end
	print(label, ok, units(lambda_identity(message)), units(lambda_identity(trace)))
end
failing_iterator("ipairs iterator missing arguments")
failing_iterator("ipairs iterator missing table", nil, 0)
failing_iterator("ipairs iterator wrong index type", {}, "x")

local body = loadstring("local token = '<9>'; return function() return {} + 1 end", "ch")()
local ok, message, trace = pcall(body)
print("literal code unit marker", ok, units(message), units(trace))

local function child() local t; return t.x end
local function resumer() return coroutine.resume(coroutine.create(child)) end
local ok, message, trace, thrown = pcall(resumer)
print("tail resume exception object", ok, units(message), units(trace), units(tostring(thrown)))
