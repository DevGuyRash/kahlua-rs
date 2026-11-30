-- The order `pairs` walks a table in, after inserts, removals and re-inserts.
--
-- Upstream Kahlua2 backs its tables with a ConcurrentHashMap, whose order is unspecified; Project Zomboid's
-- Kahlua uses a LinkedHashMap, so its order is insertion order, and so is kahlua-rs's (docs/architecture.md).
-- This probe is the oracle for that order, and is only meaningful against a Kahlua that promises one.

local function order(t)
	local parts = {}
	for key, value in pairs(t) do
		parts[#parts + 1] = tostring(key) .. "=" .. tostring(value)
	end
	return table.concat(parts, " ")
end

local t = {}
t.b = 1
t.a = 2
t.c = 3
print("inserted", order(t))

t.a = 20
print("reassigned", order(t))

t.b = nil
print("removed", order(t))

t.b = 10
print("re-added", order(t))

t.d = 4
t.e = 5
print("appended", order(t))

t.c = nil
t.e = nil
t.c = 30
print("removed and re-added", order(t))

local mixed = {}
mixed[1] = "one"
mixed.name = "named"
mixed[2] = "two"
mixed[true] = "yes"
mixed[0.5] = "half"
print("mixed keys", order(mixed))

local constructed = { 10, 20, 30, x = "ex", y = "why" }
print("constructor", order(constructed))

local array = {}
for i = 1, 8 do
	array[i] = i * i
end
print("array", order(array))
for i = 2, 8, 2 do
	array[i] = nil
end
print("array holes", order(array))
for i = 2, 8, 2 do
	array[i] = -i
end
print("array refilled", order(array))

local many = {}
for i = 1, 20 do
	many["key" .. i] = i
end
local names = {}
for key in pairs(many) do
	names[#names + 1] = key
end
print("twenty keys", table.concat(names, ","))

-- An iterator kept across a change to the table.
local walked = {}
local live = { a = 1, b = 2, c = 3 }
local iterator = pairs(live)
local first = iterator(live)
walked[#walked + 1] = tostring(first)
live.d = 4
local second = iterator(live, first)
walked[#walked + 1] = tostring(second)
print("iterator across insert", table.concat(walked, " "))

print("table.pairs is pairs", table.pairs == pairs)
local iterated = 0
for _ in pairs({}) do
	iterated = iterated + 1
end
print("empty table", iterated)
