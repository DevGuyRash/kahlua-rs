-- The os library on fixed moments. Never the clock: every call names its own time.
--
-- `os.date` without `!` formats in the JVM's default zone, so the expected output is generated with
-- TZ=UTC and -Duser.timezone=UTC (tools/reference/regenerate-parity-expected.sh). Were it generated in
-- some other zone, the recorded lines would be that machine's rather than Kahlua's.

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

local function fields(t)
	if type(t) ~= "table" then
		return type(t) .. ":" .. tostring(t)
	end
	local names = {}
	for key in pairs(t) do
		names[#names + 1] = tostring(key)
	end
	table.sort(names)
	local parts = {}
	for i = 1, #names do
		parts[#parts + 1] = names[i] .. "=" .. tostring(t[names[i]])
	end
	return table.concat(parts, " ")
end

local function try(label, f, ...)
	local ok, value = pcall(f, ...)
	print(label, ok, type(value) == "table" and fields(value) or tostring(value))
end

-- 2023-11-14T22:13:20Z, a Tuesday.
local moment = 1700000000
-- 2024-02-29T12:34:56Z, a leap day.
local leap = 1709210096

local function date(label, ...)
	local ok, value = pcall(os.date, ...)
	print(label, ok, type(value) == "string" and ("[" .. value .. "]") or tostring(value))
end

date("date iso", "!%Y-%m-%d %H:%M:%S", moment)
date("date iso leap", "!%Y-%m-%d %H:%M:%S", leap)
date("date local", "%Y-%m-%d %H:%M:%S", moment)
date("date epoch", "!%Y-%m-%d %H:%M:%S", 0)
date("date before epoch", "!%Y-%m-%d %H:%M:%S", -86400)
date("date fraction", "!%Y-%m-%d %H:%M:%S", moment + 0.75)

date("date flags", "!%a|%A|%b|%B|%d|%H|%I|%j|%m|%M|%p|%S|%w|%y|%Y|%%", moment)
date("date more flags", "!%C|%D|%e|%h|%r|%R|%U|%V|%W|%x|%X", moment)
date("date n", "!%Y%nend", moment)
date("date literal", "!year %Y and nothing else", moment)
date("date empty", "!", moment)
date("date empty format", "", moment)
date("date unknown flag", "!%Q", moment)
date("date trailing percent", "!%", moment)
date("date bang only in the middle", "%Y!%m", moment)

print("table form", fields(os.date("!*t", moment)))
print("table form local", fields(os.date("*t", moment)))
print("table form leap", fields(os.date("!*t", leap)))
print("table form epoch", fields(os.date("!*t", 0)))

date("date default format", nil, moment)
date("date c", "!%c", moment)

local made = os.time({ year = 2023, month = 11, day = 14, hour = 22, min = 13, sec = 20 })
print("time from a table", tostring(made))
print("time round trip", os.date("!%Y-%m-%d %H:%M:%S", made))
print("time leap table", tostring(os.time({ year = 2024, month = 2, day = 29, hour = 12, min = 34, sec = 56 })))
print("time partial table", tostring(os.time({ year = 2000, month = 1, day = 1 })))
print("time overflow table", tostring(os.time({ year = 2000, month = 13, day = 32, hour = 25, min = 61, sec = 61 })))
try("time no argument type", function()
	return type(os.time())
end)
try("time not a table", os.time, 5)
try("time empty table", os.time, {})

print("difftime", os.difftime(100, 40), os.difftime(40, 100), os.difftime(0, 0))
outcome("difftime one argument", os.difftime, 100)
print("difftime fractions", os.difftime(1.5, 0.25))

print("clock", type(os.clock))
try("clock type", function()
	return type(os.clock())
end)
print("getenv", type(os.getenv))
print("other names", type(os.exit), type(os.remove), type(os.rename), type(os.tmpname), type(os.execute))
print("getTimestampMs", type(getTimestampMs))
try("getTimestampMs type", function()
	return type(getTimestampMs())
end)
