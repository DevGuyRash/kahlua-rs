-- How pairs walks a table that changes under it.
--
-- The game's KahluaTableImpl.iterator copies the table's keys when pairs is called and reads each key's value
-- as it reaches it: a key deleted during the loop still comes, with a nil value, a key added is never reached,
-- and a table empty at the call yields nothing. Upstream walks its ConcurrentHashMap instead.

local function walk(t, change)
	local seen = {}
	for k, v in pairs(t) do
		change(t, k)
		seen[#seen + 1] = tostring(k) .. "=" .. tostring(v)
	end
	return table.concat(seen, ",")
end

print("delete and add", walk({ a = 1, b = 2, c = 3 }, function(t, k)
	if k == "a" then
		t.b = nil
		t.z = 9
	end
end))
print("value changed", walk({ a = 1, b = 2 }, function(t, k)
	if k == "a" then
		t.b = 20
	end
end))
print("array part", walk({ 10, 20, 30 }, function(t, k)
	if k == 1 then
		t[3] = nil
	end
end))

local cleared = { a = 1, b = 2, c = 3 }
for k in pairs(cleared) do
	cleared[k] = nil
end
print("cleared in the loop", next == nil and "no next" or "next", (function()
	local n = 0
	for _ in pairs(cleared) do
		n = n + 1
	end
	return n
end)())

local empty = {}
local from_empty = pairs(empty)
empty.x = 1
print("empty at the call", select("#", from_empty()))

local early = { a = 1 }
local before = pairs(early)
early.a = nil
early.b = 2
print("taken before the change", before())
print("then", select("#", before()))

-- A KahluaArray, which table.newarray makes, walks itself live in the game.
local array = table.newarray(10, 20, 30)
local walk_array = table.pairs(array)
array[2] = nil
array[4] = 40
local array_seen = {}
for k, v in walk_array do
	array_seen[#array_seen + 1] = k .. "=" .. tostring(v)
end
print("newarray walked live", table.concat(array_seen, ","))

local shared = { a = 1, b = 2 }
local first, second = pairs(shared), pairs(shared)
local k1 = first()
local k2 = second()
print("independent", k1 == k2, select("#", first()), select("#", second()))
print("results", select("#", pairs({ a = 1 })), type(pairs({ a = 1 })))

-- ipairs: the game's table.ipairs hands every call the same iterator function.
local one, two = ipairs({}), ipairs({ 1 })
print("ipairs one iterator", rawequal(one, two), type(one))
