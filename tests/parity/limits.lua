-- How deep a program may go: the call frames, the value stack, the metatable chains and the compiler's
-- syntax levels. Upstream Kahlua's own numbers are `Coroutine.MAX_CALL_FRAME_STACK_SIZE` (100),
-- `Coroutine.MAX_STACK_SIZE` (1000) and `KahluaThread.MAX_INDEX_RECURSION` (100); a Kahlua that raised them
-- shows it here, and the measured depths say by how much.

-- The first line of an outcome: a Kahlua's pcall hands back the stack trace as well as the message, and a
-- trace from a thousand frames deep says nothing a reader of this file wants.
local function first_line(value)
	if type(value) ~= "string" then
		return tostring(value)
	end
	local stop = string.find(value, "\n", 1, true)
	return stop and string.sub(value, 1, stop - 1) or value
end

local function outcome(label, f, ...)
	local ok, value = pcall(f, ...)
	print(label, ok, first_line(value))
end

-- The largest n in 1..ceiling for which f(n) returns without raising, by doubling and then halving.
local function largest(f, ceiling)
	local function ok(n)
		return (pcall(f, n))
	end
	if not ok(1) then
		return "none"
	end
	local low, high = 1, 2
	while high <= ceiling and ok(high) do
		low = high
		high = high * 2
	end
	if high > ceiling then
		return "over " .. ceiling
	end
	while high - low > 1 do
		local middle = low + math.floor((high - low) / 2)
		if ok(middle) then
			low = middle
		else
			high = middle
		end
	end
	return low
end

-- Call frames: one Lua frame per step, three registers or so each.
local function recurse(n)
	if n <= 0 then
		return 0
	end
	return 1 + recurse(n - 1)
end
print("recursion depth", largest(recurse, 131072))
print("recursion 10", recurse(10))
outcome("recursion 100", recurse, 100)
outcome("recursion 200", recurse, 200)
outcome("recursion 1000", recurse, 1000)

-- The value stack alone: one frame, n values pushed by unpack.
local function spread(n)
	local t = {}
	for i = 1, n do
		t[i] = i
	end
	return select("#", unpack(t))
end
print("stack values", largest(spread, 131072))
print("spread 10", spread(10))
outcome("spread 500", spread, 500)
outcome("spread 2000", spread, 2000)

-- Tail calls reuse the frame, so they are not bounded by the frame limit.
local function tail(n)
	if n <= 0 then
		return "bottom"
	end
	return tail(n - 1)
end
outcome("tail 100000", tail, 100000)

-- A chain of metatables, each sending the lookup one step further: KahluaThread.MAX_INDEX_RECURSION.
local function chain(n)
	local bottom = { value = "bottom" }
	for _ = 1, n do
		bottom = setmetatable({}, { __index = bottom })
	end
	return bottom
end
local function read_chain(n)
	local value = chain(n).value
	if value == nil then
		error("chain of " .. n .. " did not reach the bottom", 0)
	end
	return value
end
print("index chain depth", largest(read_chain, 4096))
for _, n in ipairs({ 1, 10, 98, 99, 100, 101, 200 }) do
	outcome("index chain " .. n, read_chain, n)
end

-- A chain of __newindex handlers, bounded by the same constant.
local function write_chain(n)
	local bottom = {}
	local top = bottom
	for _ = 1, n do
		top = setmetatable({}, { __newindex = top })
	end
	top.key = "written"
	if rawget(bottom, "key") == nil then
		error("chain of " .. n .. " did not reach the bottom", 0)
	end
	return "written"
end
print("newindex chain depth", largest(write_chain, 4096))
for _, n in ipairs({ 1, 99, 100, 101 }) do
	outcome("newindex chain " .. n, write_chain, n)
end

-- Nested pcall: every step costs a native call as well as a Lua frame. A fixed ladder, never a search:
-- the reference nests one Java interpreter inside another for each step.
local function nest(n)
	if n <= 0 then
		return "bottom"
	end
	local ok, value = pcall(nest, n - 1)
	if not ok then
		return "stopped at " .. n .. ": " .. tostring(value)
	end
	return value
end
for _, n in ipairs({ 1, 5, 20, 40 }) do
	print("pcall nest " .. n, first_line(nest(n)))
end

-- The compiler's own limit on nested syntax levels (LexState's LUAI_MAXCCALLS).
local function nested_source(n)
	return "return " .. string.rep("(", n) .. "1" .. string.rep(")", n)
end
local function compiles(n)
	local chunk, message = loadstring(nested_source(n), "nested")
	if chunk == nil then
		error(tostring(message), 0)
	end
	return chunk()
end
print("syntax levels", largest(compiles, 4096))
for _, n in ipairs({ 1, 50, 100, 200, 300 }) do
	outcome("syntax level " .. n, compiles, n)
end
