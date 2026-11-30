-- Numbers: text in, text out, and the corners of arithmetic.
-- Every line is ASCII, so the file's encoding and the output stream's never enter into it.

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

local function show(label, value)
	print(label, tostring(value))
end

local literals = {
	0, 1, -1, 7, 10, 100, 1000, 65535,
	0.5, 0.1, 0.001, 1 / 3, 2 / 3, 1.5, -1.5, 3.14159265358979,
	1e13, 1e14, 1e15, 1e16, 1e100, 1e-5, 1.5e-5, 1e-300,
	123456789012345, 1234567890123456, 1234567,
	2 ^ 31, 2 ^ 31 - 1, -(2 ^ 31), 2 ^ 52, 2 ^ 53, 2 ^ 53 + 1, 2 ^ 62, 2 ^ 63,
	1 / 0, -1 / 0, 0 / 0, 1.7976931348623157e308, 5e-324,
	0x10, 0xff, 0xFFFFFFFF,
}
for i = 1, #literals do
	show("tostring " .. i, literals[i])
end

local zero = 0
show("minus zero", -zero)
show("minus zero divided", 1 / -zero)
show("integral float", 3.0)
show("huge integral", 1e14 + 1)

-- tostring then back again.
for i = 1, #literals do
	local value = literals[i]
	local back = tonumber(tostring(value))
	print("roundtrip " .. i, back == value, tostring(back))
end

local texts = {
	"0", "10", " 10 ", "10 ", "\t10\n", "\n", "", " ",
	"0x10", "0X1A", "-0x10", "0x", "1e2", "1E2", "1e", ".5", "5.", "+5", "-5", "- 5",
	"inf", "-inf", "INF", "Infinity", "-Infinity", "NaN", "nan", "-nan",
	"10d", "10f", "10D", "10F", "0x1p4", "0x1.8p1", "abc", "1,5", "5e-1",
	"1e400", "-1e400", "999999999999999999999", "  -3.5  ", "3.5.5", "--5",
}
for i = 1, #texts do
	print("tonumber " .. i, tostring(tonumber(texts[i])))
end

local bases = {
	{ "ff", 16 }, { "FF", 16 }, { "z", 36 }, { "Z", 36 }, { "10", 2 }, { "12", 8 }, { "19", 8 },
	{ "-ff", 16 }, { "0x10", 16 }, { "", 10 }, { " 7 ", 10 }, { "7", 10 }, { "7", 1 }, { "7", 37 },
	{ "7", 0 }, { "11", 16 }, { "7f", 16 }, { "100", 10 },
}
for i = 1, #bases do
	outcome("base " .. i, tonumber, bases[i][1], bases[i][2])
end
outcome("tonumber number base", tonumber, 10, 16)
outcome("tonumber no args", tonumber)

print("mod", 5 % 3, -5 % 3, 5 % -3, -5 % -3, 5.5 % 2, -5.5 % 2, 0 % 3)
print("mod edges", tostring(5 % 0), tostring(0 % 0), tostring(5 % (1 / 0)), tostring((1 / 0) % 5), tostring((0 / 0) % 2))
print("pow", 2 ^ 10, 2 ^ 0.5, (-2) ^ 2, (-2) ^ 3, 2 ^ -1, 0 ^ 0, 1 ^ (1 / 0))
print("pow edges", tostring((-8) ^ (1 / 3)), tostring(0 ^ -1), tostring((1 / 0) ^ 0), tostring(2 ^ 1024), tostring((-0) ^ 2))
print("unary minus", tostring(-(0 / 0)), tostring(-(1 / 0)), -(-5))
print("divide", tostring(1 / 0), tostring(-1 / 0), tostring(0 / 0), 7 / 2, -7 / 2, 6 / 3)
print("equality", 0 == -zero, 1 / 0 == 1 / 0, 0 / 0 == 0 / 0, 0 / 0 ~= 0 / 0, 1 == 1.0)
print("compare", 1 < 2, 2 <= 2, 2 < 2, -1 / 0 < 0, 0 < 1 / 0, 0 / 0 < 1, 0 / 0 <= 0 / 0)
print("concat", 1 .. "", 1.5 .. "", (1 / 3) .. "", (1 / 0) .. "", 1e15 .. "", -0.0 .. "")
-- Arithmetic on strings: whichever texts Kahlua's own coercion takes, and the error for the rest.
local coercions = {
	function()
		return "10" + 1
	end,
	function()
		return "0x10" + 0
	end,
	function()
		return " 10 " + 1
	end,
	function()
		return "1e2" * 2
	end,
	function()
		return "-3" - 1
	end,
	function()
		return "2" ^ "3"
	end,
	function()
		return "10" / "4"
	end,
	function()
		return "7" % "4"
	end,
	function()
		return -("3")
	end,
	function()
		return "inf" + 0
	end,
	function()
		return "abc" + 1
	end,
	function()
		return "10" + "10"
	end,
}
for i = 1, #coercions do
	outcome("coerce " .. i, coercions[i])
end
print("int truncation", 2 ^ 53 == 2 ^ 53 + 1, 2 ^ 53 + 2 == 2 ^ 53)
