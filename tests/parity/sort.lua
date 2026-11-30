-- table.sort: the permutation the quicksort in stdlib.lua produces, ties and all.
-- Ties are shown by sorting records whose keys repeat and printing the tags that came with them, so an
-- unstable sort's own order is pinned.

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

local function keys(t)
	local parts = {}
	for i = 1, #t do
		parts[#parts + 1] = tostring(t[i])
	end
	return table.concat(parts, ",")
end

local function tags(t)
	local parts = {}
	for i = 1, #t do
		parts[#parts + 1] = tostring(t[i].key) .. ":" .. tostring(t[i].tag)
	end
	return table.concat(parts, " ")
end

local function records(values)
	local t = {}
	for i = 1, #values do
		t[i] = { key = values[i], tag = i }
	end
	return t
end

local function by_key(a, b)
	return a.key < b.key
end

local numbers = { 5, 3, 9, 1, 7, 2, 8, 6, 4 }
local t = {}
for i = 1, #numbers do
	t[i] = numbers[i]
end
table.sort(t)
print("numbers", keys(t))

local ties = { 3, 1, 2, 1, 3, 2, 1 }
local plain = {}
for i = 1, #ties do
	plain[i] = ties[i]
end
table.sort(plain)
print("ties plain", keys(plain))
local tagged = records(ties)
table.sort(tagged, by_key)
print("ties tagged", tags(tagged))

local already = records({ 1, 2, 3, 4, 5 })
table.sort(already, by_key)
print("sorted input", tags(already))

local backwards = records({ 5, 4, 3, 2, 1 })
table.sort(backwards, by_key)
print("reversed input", tags(backwards))

local same = records({ 7, 7, 7, 7 })
table.sort(same, by_key)
print("all equal", tags(same))

local one = { "only" }
table.sort(one)
print("single", keys(one))
local empty = {}
table.sort(empty)
print("empty", "#" .. #empty)

local words = { "pear", "Apple", "apple", "banana", "Banana", "" }
table.sort(words)
print("strings", keys(words))

local descending = {}
for i = 1, 9 do
	descending[i] = 10 - i
end
table.sort(descending, function(a, b)
	return a > b
end)
print("comparator reversed", keys(descending))

local mixed_lengths = { "b", "aa", "a", "bb", "ab" }
table.sort(mixed_lengths, function(a, b)
	return #a < #b
end)
print("comparator by length", keys(mixed_lengths))

outcome("comparator error", table.sort, { 3, 1, 2 }, function()
	error("comparator said no", 0)
end)
outcome("comparator always true", function()
	local t = { 3, 1, 2, 5, 4 }
	table.sort(t, function()
		return true
	end)
	return keys(t)
end)
outcome("comparator always false", function()
	local t = { 3, 1, 2, 5, 4 }
	table.sort(t, function()
		return false
	end)
	return keys(t)
end)
outcome("sort mixed types", table.sort, { 1, "a", {} })
outcome("sort with holes", function()
	local t = { 3, nil, 1 }
	table.sort(t)
	return keys(t)
end)
outcome("sort nil", table.sort, nil)
outcome("sort bad comparator", table.sort, { 2, 1 }, 5)

-- The quicksort recurses once per partition, so how large a descending list sorts is a frame limit.
local function sort_descending(n)
	local t = {}
	for i = 1, n do
		t[i] = n - i + 1
	end
	table.sort(t)
	return t[1] .. ".." .. t[n]
end
for _, n in ipairs({ 10, 50, 90, 300 }) do
	local ok, value = pcall(sort_descending, n)
	local text = tostring(value)
	local stop = type(value) == "string" and string.find(value, "\n", 1, true)
	print("descending " .. n, ok, stop and string.sub(text, 1, stop - 1) or text)
end
