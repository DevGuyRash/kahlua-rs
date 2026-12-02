-- The string library, less the patterns and `format`, which have probes of their own.
-- Only ASCII is printed: a string's own units are shown as numbers, so no encoding enters into it.

local function units(s)
	local parts = {}
	for i = 1, #s do
		parts[#parts + 1] = tostring(string.byte(s, i))
	end
	return "[" .. table.concat(parts, " ") .. "]"
end

local function describe(value)
	local kind = type(value)
	if kind == "string" then
		-- Every unit outside printable ASCII is written as its number, so the recorded line is ASCII
		-- whatever the string holds, and an address inside a message is written as 0xID.
		local parts = {}
		for i = 1, #value do
			local unit = string.byte(value, i)
			parts[#parts + 1] = (unit >= 32 and unit < 127) and string.sub(value, i, i) or ("\\" .. unit)
		end
		return (string.gsub(table.concat(parts), "0x%x+", "0xID"))
	end
	if kind == "table" then
		local parts = {}
		for i = 1, #value do
			parts[#parts + 1] = tostring(value[i])
		end
		return "table#" .. #value .. "{" .. table.concat(parts, "|") .. "}"
	end
	if kind == "function" or kind == "thread" or kind == "userdata" then
		return kind
	end
	return tostring(value)
end

-- One call: whether it returned, and then every value it returned, or the message it failed with.
-- A Kahlua's pcall hands back the stack trace and the Java exception as well as the message; neither is
-- printed, since a trace is long and an exception object carries an identity.
local function call(label, f, ...)
	if type(f) ~= "function" then
		print(label, "absent", type(f))
		return
	end
	local function record(ok, ...)
		if not ok then
			print(label, false, describe((...)))
			return
		end
		local parts = {}
		for i = 1, select("#", ...) do
			parts[#parts + 1] = describe((select(i, ...)))
		end
		print(label, true, table.concat(parts, "\t"))
	end
	record(pcall(f, ...))
end

local hello = "Hello, World"
print("len", #hello, #"", #"a", string.len(hello))
print("len escapes", #"\0abc", #"\65\066", #"\195\169", #"\t\n\\\"")
print("units escapes", units("\0abc"), units("\65\066"), units("\195\169"), units("\9\10\92\34"))
print("units high", units("\255"), units("\128\129"))

print("sub", hello:sub(1, 5), hello:sub(8), hello:sub(-5), hello:sub(0, 3), hello:sub(5, 3), hello:sub(-100, -8), hello:sub(-3, -1))
print("sub edges", "[" .. hello:sub(100) .. "]", "[" .. hello:sub(0, 0) .. "]", "[" .. hello:sub(1, 100) .. "]", "[" .. ("abc"):sub(2, -2) .. "]")
call("sub nil", string.sub, nil, 1)
call("sub no index", string.sub, "abc")
call("sub float index", string.sub, "abcdef", 1.9, 3.9)
call("sub string index", string.sub, "abcdef", "2", "4")

print("upper lower", hello:upper(), hello:lower(), ("aZ09_"):upper(), ("aZ09_"):lower())
print("rep", ("ab"):rep(3), "[" .. ("x"):rep(0) .. "]", "[" .. ("x"):rep(-1) .. "]", ("a"):rep(5))
call("rep no count", string.rep, "x")
call("rep float count", string.rep, "x", 3.7)
print("reverse", hello:reverse(), "[" .. (""):reverse() .. "]", ("ab"):reverse())

print("byte", ("A"):byte(), ("ABC"):byte(2), ("ABC"):byte(-1), ("ABC"):byte(1, 3))
print("byte edges", ("ABC"):byte(0), ("ABC"):byte(4), ("ABC"):byte(2, 100), ("ABC"):byte(-100, 1))
print("char", string.char(65, 66, 67), "[" .. string.char() .. "]", units(string.char(0)), units(string.char(255)))
call("char float", string.char, 65.7)
call("char negative", string.char, -1)
call("char big", string.char, 65536)
call("char string", string.char, "65")

print("find plain", hello:find("World"), hello:find("o", 5), hello:find("xyz"))
print("find init", hello:find("o", -3), hello:find("H", 100), hello:find("", 3), hello:find("", 100))
print("find plain flag", ("a.c"):find(".", 1, true), ("a.c"):find("."), ("a%c"):find("%", 1, true))
print("find captures", ("key=value"):find("(%w+)=(%w+)"))

print("gsub", ("hello world"):gsub("o", "0"))
print("gsub count", ("hello world"):gsub("o", "0", 1))
print("gsub empty", ("abc"):gsub("", "-"))
print("gsub refs", ("hello world"):gsub("(o)", "[%1]"))
print("gsub percent", ("a"):gsub("a", "100%%"))
print("gsub table", ("ab"):gsub("%a", { a = "A" }))
print("gsub function", ("ab"):gsub("%a", function(c) return c:upper() end))
print("gsub function nil", ("ab"):gsub("%a", function(c) return nil end))
print("gsub function false", ("ab"):gsub("%a", function(c) return false end))
-- What a replacement function is called with: the first capture (or the whole match), then two nils.
print("gsub function arguments", ("x"):gsub(".", function(...) return select("#", ...) end))
print("gsub function captures", ("ab"):gsub("(a)(b)", function(x, y) return tostring(x) .. "/" .. tostring(y) end))
print("gsub function position", ("ab"):gsub("()a", function(p) return type(p) .. p end))

print("match", ("key=value"):match("(%w+)=(%w+)"))
print("match none", tostring(("abc"):match("%d")))
print("match init", ("abcabc"):match("b", 4))
print("match position", ("abc"):match("()b()"))

local found = {}
for word in ("one two three"):gmatch("%a+") do
	found[#found + 1] = word
end
print("gmatch", table.concat(found, ","), #found)
local pairs_found = {}
for key, value in ("a=1,b=2"):gmatch("(%w+)=(%w+)") do
	pairs_found[#pairs_found + 1] = key .. ":" .. value
end
print("gmatch captures", table.concat(pairs_found, ","))

print("metatable", getmetatable("") ~= nil, getmetatable("").__index == string, ("x").upper == string.upper)
print("method calls", ("abc"):len(), ("%d"):rep(2), ("ABC"):lower():upper())
print("concat", "a" .. "b", "a" .. 1, 1 .. 2, "" .. "")

-- Comparison is Java's String.compareTo over UTF-16 units.
print("compare", "a" < "b", "A" < "a", "abc" < "abd", "ab" < "abc", "" < "a", "a" <= "a", "Z" < "a")
print("compare digits", "1" < "2", "10" < "9", "\0" < "a")

-- The extras Project Zomboid's Kahlua adds, and what upstream has instead.
call("trim", string.trim, "  padded  ")
call("trim tabs", string.trim, "\t x \n")
call("split", string.split, "a,b,c", ",")
call("split empty", string.split, "", ",")
call("split missing", string.split, "abc", ",")
call("split trailing", string.split, "a,b,", ",")
call("split leading", string.split, ",a", ",")
call("split repeated", string.split, "a,,b", ",")
call("split two chars", string.split, "a::b::c", "::")
call("split whole", string.split, "aaa", "a")
call("split empty separator", string.split, "abc", "")
call("split no separator", string.split, "abc")
call("split pattern chars", string.split, "a.b", ".")
call("contains", string.contains, "hello", "ell")
call("contains missing", string.contains, "hello", "xyz")
call("contains empty", string.contains, "hello", "")
call("contains itself", string.contains, "hello", "hello")
call("contains pattern", string.contains, "a.b", "%.")
call("contains one argument", string.contains, "hello")
call("trim nothing", string.trim, "already")
call("trim all", string.trim, "   ")
call("trim inner", string.trim, " a b ")
call("trim a number", string.trim, 5)
call("gfind", string.gfind, "a b", "%a")
call("gsplit", string.gsplit, "a,b", ",")
call("indexOf", string.indexOf, "hello", "l")
call("startsWith", string.startsWith, "hello", "he")
call("endsWith", string.endsWith, "hello", "lo")
call("lastIndexOf", string.lastIndexOf, "hello", "l")
call("replace", string.replace, "hello", "l", "L")
call("isEmpty", string.isEmpty, "")
call("concat extra", string.concat, "a", "b")
call("sort two", string.sort, { "b", "a" })
call("sort strings", string.sort, { "pear", "apple", "fig" })
call("sort a string", string.sort, "ab")
call("sort empty", string.sort, {})
call("sort pair", string.sort, "b", "a")
call("sort pair sorted", string.sort, "a", "b")
call("sort equal", string.sort, "a", "a")
call("sort numbers", string.sort, 2, 10)
