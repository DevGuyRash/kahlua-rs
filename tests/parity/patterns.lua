-- Lua patterns: every class, every quantifier, captures, anchors and the corners of gsub.

local function show(label, ...)
	local n = select("#", ...)
	if n == 0 then
		print(label, "<none>")
		return
	end
	local parts = {}
	for i = 1, n do
		local value = select(i, ...)
		parts[#parts + 1] = type(value) == "string" and ("[" .. value .. "]") or tostring(value)
	end
	print(label, table.concat(parts, "\t"))
end

-- One call: whether it returned, and then every value it returned, or the message it failed with.
-- A Kahlua's pcall hands back the stack trace and the Java exception as well as the message; neither is
-- printed, since a trace is long and an exception object carries an identity.
local function quoted(value)
	local kind = type(value)
	if kind == "string" then
		return "[" .. (string.gsub(value, "0x%x+", "0xID")) .. "]"
	end
	if kind == "number" or kind == "boolean" or kind == "nil" then
		return tostring(value)
	end
	return "<" .. kind .. ">"
end

local function try(label, f, ...)
	local function record(ok, ...)
		if not ok then
			print(label, false, quoted((...)))
			return
		end
		local parts = {}
		for i = 1, select("#", ...) do
			parts[#parts + 1] = quoted((select(i, ...)))
		end
		print(label, true, table.concat(parts, "\t"))
	end
	record(pcall(f, ...))
end

local subject = "Lua 5.1: 42 words, 7 lines; a_b-c!"

local classes = { "%a", "%A", "%d", "%D", "%s", "%S", "%w", "%W", "%l", "%u", "%p", "%c", "%x", "." }
for i = 1, #classes do
	local class = classes[i]
	show("class " .. class, subject:find(class))
	show("all " .. class, subject:gsub(class, "."))
end

local patterns = {
	"%a+", "%d+", "%d%d", "[abc]", "[^abc]", "[a-z]+", "[A-Z]", "[%a%d]+", "[%-]", "[]]",
	"^Lua", "^ua", "lines;$", "!$", "^$", "^.-$",
	"%a*", "%a-b", "%d?", "%s%d+", "(%d+)%s(%a+)", "()42()",
	"%bab", "%b()", "%f[%a]%a+", "%%", "a%_b", "a_b",
	"5%.1", "5.1", "%d+%.%d+",
}
for i = 1, #patterns do
	try("find " .. i .. " " .. patterns[i], string.find, subject, patterns[i])
	try("match " .. i .. " " .. patterns[i], string.match, subject, patterns[i])
end

show("greedy", ("<<a>><<b>>"):match("<<(.*)>>"))
show("lazy", ("<<a>><<b>>"):match("<<(.-)>>"))
show("optional", ("color"):match("colou?r"), ("colour"):match("colou?r"))
show("anchor in gsub", ("aaa"):gsub("^a", "b"))
show("nested captures", ("key=value"):match("((%w+)=(%w+))"))
show("empty capture", ("abc"):match("()"))
show("capture index", ("hello"):find("(l)(l)"))

show("gsub anchored", ("abcabc"):gsub("^abc", "X"))
show("gsub class", ("a1b2"):gsub("%d", function(d) return "<" .. d .. ">" end))
show("gsub backref", ("hello"):gsub("(l)(l)", "%2%1"))
show("gsub whole", ("hello"):gsub("l+", "%0%0"))
show("gsub limit 0", ("aaa"):gsub("a", "b", 0))
show("gsub limit many", ("aaa"):gsub("a", "b", 10))
show("gsub empty pattern", ("ab"):gsub("x*", "-"))
show("gsub dollar", ("ab"):gsub("$", "!"))
try("gsub bad ref", string.gsub, "abc", "(a)", "%2")
try("gsub bad class", string.gsub, "abc", "%", "x")
try("gsub unfinished set", string.find, "abc", "[a")
try("gsub unbalanced", string.find, "abc", "(a")
try("gsub bad quantifier", string.find, "abc", "*a")
try("malformed balance", string.find, "abc", "%b")
try("malformed frontier", string.find, "abc", "%f")
try("gsub replacement type", string.gsub, "abc", "a", true)
try("gsub replacement number", string.gsub, "abc", "a", 7)

local gathered = {}
for a, b in ("x=1;y=2;z=3"):gmatch("(%w+)=(%w+)") do
	gathered[#gathered + 1] = a .. b
end
print("gmatch pairs", table.concat(gathered, ","))

local empties = 0
for _ in ("abc"):gmatch("x*") do
	empties = empties + 1
	if empties > 10 then
		break
	end
end
print("gmatch empty matches", empties)

local repeats = {}
for word in ("  spaced  out  "):gmatch("%S+") do
	repeats[#repeats + 1] = word
end
print("gmatch words", table.concat(repeats, "|"), #repeats)
