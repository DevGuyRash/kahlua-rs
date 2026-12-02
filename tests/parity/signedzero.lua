-- Signed zero.
--
-- The game's Kahlua boxes every number its VM computes through BoxedStaticValues, whose cache answers -0.0
-- with its 0.0: arithmetic, unary minus, the math library and tonumber never answer -0 there. A constant the
-- compiler folded keeps its sign, and so does a value a function only passes along. Upstream keeps -0.

local function sign(x)
	if x ~= 0 then
		return tostring(x)
	end
	return (1 / x > 0) and "+0" or "-0"
end

local z, one = 0, 1
local folded = -0

print("multiply", sign(z * -1))
print("divide", sign(z / -1))
print("subtract", sign((-z) - 0))
print("negate", sign(-z))
print("modulo", sign((-one) % one))
print("power", sign((-z) ^ 1))
print("add", sign((-z) + (-z)))
print("string times", sign("-0" * 1))
print("folded constant", sign(folded))
print("passed by select", sign(select(1, folded)))
print("passed by a vararg", sign((function(...)
	return ...
end)(folded)))
print("tonumber of a number", sign(tonumber(folded)))
print("tonumber of a string", sign(tonumber("-0")), sign(tonumber("-0", 10)))
print("difftime", sign(os.difftime(folded, 0)))
print("modf", sign(select(2, math.modf(-1))))
print("ceil", sign(math.ceil(-0.5)))
print("floor of the constant", sign(math.floor(folded)))
print("fmod", sign(math.fmod(-1, 1)))
print("sqrt", sign(math.sqrt(folded)))
print("sin", sign(math.sin(folded)))
print("abs", sign(math.abs(folded)))
print("ldexp", sign(math.ldexp(folded, 1)))
print("frexp", sign((math.frexp(folded))))
local t = {}
t[folded] = "folded key"
for k, v in pairs(t) do
	print("key", sign(k), v)
end
print("tostring", tostring(folded), tostring(-z))
