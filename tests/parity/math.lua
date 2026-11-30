-- The math library on fixed arguments. Every result is printed through tostring, raw, so the last
-- digit of a transcendental function is part of the comparison.

-- One call: whether it returned, and then every value it returned, or the message it failed with.
-- A Kahlua's pcall hands back the stack trace and the Java exception as well as the message; neither is
-- printed, since a trace is long and an exception object carries an identity.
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

local function call(label, f, ...)
	if type(f) ~= "function" then
		print(label, "absent", type(f))
		return
	end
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

print("constants", tostring(math.pi), tostring(math.huge), tostring(-math.huge))
print("constant types", type(math.pi), type(math.huge))

call("abs", math.abs, -3.5)
call("abs positive", math.abs, 3.5)
call("abs zero", math.abs, 0)
call("abs minus zero", math.abs, -0.0)
call("abs infinite", math.abs, -1 / 0)
call("abs nan", math.abs, 0 / 0)
call("abs string", math.abs, "-3.5")
call("abs no argument", math.abs)

call("ceil", math.ceil, 1.2)
call("ceil negative", math.ceil, -1.2)
call("ceil integral", math.ceil, 3)
call("ceil half", math.ceil, 0.5)
call("ceil infinite", math.ceil, 1 / 0)
call("ceil nan", math.ceil, 0 / 0)
call("ceil big", math.ceil, 1e18)
call("floor", math.floor, 1.8)
call("floor negative", math.floor, -1.8)
call("floor half", math.floor, -0.5)
call("floor integral", math.floor, -3)
call("floor infinite", math.floor, -1 / 0)
call("floor nan", math.floor, 0 / 0)
call("floor big", math.floor, 1e18)

call("sqrt two", math.sqrt, 2)
call("sqrt four", math.sqrt, 4)
call("sqrt zero", math.sqrt, 0)
call("sqrt negative", math.sqrt, -1)
call("sqrt tenth", math.sqrt, 0.1)
call("sqrt infinite", math.sqrt, 1 / 0)

call("sin zero", math.sin, 0)
call("sin one", math.sin, 1)
call("sin pi", math.sin, math.pi)
call("sin big", math.sin, 1e6)
call("cos zero", math.cos, 0)
call("cos one", math.cos, 1)
call("cos pi", math.cos, math.pi)
call("tan one", math.tan, 1)
call("tan half pi", math.tan, math.pi / 2)
call("asin half", math.asin, 0.5)
call("asin one", math.asin, 1)
call("asin out of range", math.asin, 2)
call("acos half", math.acos, 0.5)
call("acos zero", math.acos, 0)
call("atan one", math.atan, 1)
call("atan infinite", math.atan, 1 / 0)
call("atan2", math.atan2, 1, 2)
call("atan2 zero", math.atan2, 0, 0)
call("atan2 negative", math.atan2, -1, -1)
call("sinh one", math.sinh, 1)
call("cosh one", math.cosh, 1)
call("tanh one", math.tanh, 1)

call("exp one", math.exp, 1)
call("exp zero", math.exp, 0)
call("exp two", math.exp, 2)
call("exp overflow", math.exp, 710)
call("exp underflow", math.exp, -745)
call("log e", math.log, 2.718281828459045)
call("log ten", math.log, 10)
call("log one", math.log, 1)
call("log zero", math.log, 0)
call("log negative", math.log, -1)
call("log10 thousand", math.log10, 1000)
call("log10 two", math.log10, 2)
call("log10 zero", math.log10, 0)

call("pow", math.pow, 2, 10)
call("pow root", math.pow, 2, 0.5)
call("pow negative base", math.pow, -8, 1 / 3)
call("pow zero", math.pow, 0, 0)
call("fmod", math.fmod, 7, 3)
call("fmod negative", math.fmod, -7, 3)
call("fmod negative divisor", math.fmod, 7, -3)
call("fmod zero", math.fmod, 7, 0)
call("fmod fraction", math.fmod, 5.5, 2)
call("mod", math.mod, 7, 3)
call("modf", math.modf, 3.7)
call("modf negative", math.modf, -3.7)
call("modf integral", math.modf, 5)
call("modf infinite", math.modf, 1 / 0)
call("frexp", math.frexp, 8)
call("frexp fraction", math.frexp, 0.5)
call("frexp zero", math.frexp, 0)
call("ldexp", math.ldexp, 1, 10)
call("ldexp fraction", math.ldexp, 0.75, 3)
call("deg", math.deg, math.pi)
call("deg one", math.deg, 1)
call("rad", math.rad, 180)
call("rad one", math.rad, 1)

call("max", math.max, 1, 2, 3)
call("max one", math.max, 7)
call("max negative", math.max, -1, -2)
call("max mixed", math.max, 1, 2.5)
call("max no arguments", math.max)
call("max nan", math.max, 1, 0 / 0)
call("min", math.min, 1, 2, 3)
call("min one", math.min, 7)
call("min negative", math.min, -1, -2)
call("min no arguments", math.min)
call("max strings", math.max, 1, "2")

print("names", type(math.abs), type(math.ceil), type(math.floor), type(math.sqrt), type(math.pow))
print("more names", type(math.round), type(math.clamp), type(math.trunc), type(math.sign), type(math.tointeger))
