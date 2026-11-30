-- Seeded randomness: `newrandom` over java.util.Random, and whatever math.random the profile has.
-- A seed makes the sequence exact, so these lines are an oracle for the generator itself.
-- Nothing unseeded is ever printed.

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

print("newrandom", type(newrandom))
if type(newrandom) ~= "function" then
	print("no newrandom", "nothing more to measure")
	return
end

local r = newrandom()
print("type", type(r))
print("methods", type(r.random), type(r.seed))

r:seed(42)
for i = 1, 6 do
	print("double " .. i, tostring(r:random()))
end

r:seed(42)
for i = 1, 6 do
	print("upper 100 " .. i, tostring(r:random(100)))
end

r:seed(42)
for i = 1, 6 do
	print("range 5 10 " .. i, tostring(r:random(5, 10)))
end

r:seed(0)
print("seed zero", tostring(r:random()), tostring(r:random(1000)))
r:seed(-1)
print("seed minus one", tostring(r:random()), tostring(r:random(1000)))
r:seed(2 ^ 31)
print("seed two to the 31", tostring(r:random()), tostring(r:random(1000)))
r:seed(1.5)
print("seed a fraction", tostring(r:random()), tostring(r:random(1000)))
r:seed("a seed of text")
print("seed a string", tostring(r:random()), tostring(r:random(1000)))
r:seed(true)
print("seed a boolean", tostring(r:random()), tostring(r:random(1000)))
call("seed no argument", function()
	local fresh = newrandom()
	fresh:seed()
	return tostring(fresh:random())
end)

r:seed(7)
print("range one", tostring(r:random(1, 1)))
r:seed(7)
print("range fractions", tostring(r:random(1.9, 3.9)))
r:seed(7)
print("range negative", tostring(r:random(-5, -1)))
r:seed(7)
call("range strings", function()
	return tostring(r:random("1", "6"))
end)
call("range reversed", function()
	local fresh = newrandom()
	fresh:seed(7)
	return tostring(fresh:random(10, 1))
end)
call("upper zero", function()
	local fresh = newrandom()
	fresh:seed(7)
	return tostring(fresh:random(0))
end)
call("random not a generator", r.random, 5)
call("random no self", r.random)
call("seed not a generator", r.seed, {}, 1)

-- Two generators with the same seed walk the same sequence.
local a, b = newrandom(), newrandom()
a:seed(123)
b:seed(123)
print("same seed", a:random() == b:random(), a:random(1000) == b:random(1000))

print("math.random", type(math.random), type(math.randomseed))
if type(math.random) == "function" and type(math.randomseed) == "function" then
	math.randomseed(42)
	print("math.random seeded", tostring(math.random()), tostring(math.random(100)), tostring(math.random(5, 10)))
	math.randomseed(42)
	print("math.random again", tostring(math.random()))
	call("math.random zero", math.random, 0)
	call("math.random reversed", math.random, 10, 1)
end

-- A host's own generator may be seeded from the clock, so only the shape of its answers is printed,
-- never a draw.
print("ZombRand", type(ZombRand), type(ZombRandFloat))
if type(ZombRand) == "function" then
	local function shape(label, ...)
		local ok, value = pcall(ZombRand, ...)
		if ok and type(value) == "number" then
			print(label, ok, "number", value == math.floor(value))
		else
			print(label, ok, type(value), tostring(value))
		end
	end
	local in_range = true
	for _ = 1, 50 do
		local draw = ZombRand(100)
		in_range = in_range and type(draw) == "number" and draw >= 0 and draw < 100 and draw == math.floor(draw)
	end
	print("ZombRand in range", in_range)
	shape("ZombRand 100", 100)
	shape("ZombRand range", 5, 10)
	shape("ZombRand zero", 0)
	shape("ZombRand negative", -5)
	shape("ZombRand no argument")
end
