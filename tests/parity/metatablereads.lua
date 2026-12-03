-- Reads through a metatable's own entries.
--
-- The game's KahluaTableImpl.rawget answers a key the table lacks with its metatable's rawget of the same
-- key, and so on up the chain, before any __index is consulted; so do the VM's own reads, the length
-- operator and the library functions that read a table. Upstream reads the table alone. A chain that never
-- ends overflows the game's Java stack, which its pcall catches; this port raises an error there instead.

local function result(ok, value)
	if ok then
		return true, tostring(value)
	end
	return false, type(value)
end

local a = { x = 1 }
local b = setmetatable({}, a)
local c = setmetatable({}, b)
print("chain", c.x, rawget(c, "x"), b.x)

local m = { __index = function()
	return "idx"
end, y = "field" }
local t = setmetatable({}, m)
print("before index", t.y, t.z, type(rawget(t, "__index")))

print("length", #setmetatable({}, { [1] = "a", [2] = "b" }), #setmetatable({ "own" }, { [2] = "b", [3] = "c" }))

local seen = {}
for i, v in ipairs(setmetatable({}, { [1] = "a", [2] = "b" })) do
	seen[#seen + 1] = i .. "=" .. v
end
print("ipairs", table.concat(seen, ","))

local n = setmetatable({}, { [1] = "base" })
print("unpack concat", unpack(n, 1, 1), table.concat(n, ",", 1, 1), select("#", unpack(n)))
table.insert(n, "added")
print("insert", rawget(n, 1), rawget(n, 2))

local C = {}
C.__index = C
print("class miss", setmetatable({}, C).missing)

local w = setmetatable({}, {
	k = "meta",
	__newindex = function(self, key)
		rawset(self, key, "via newindex")
	end,
})
w.k = "direct"
w.other = "x"
print("newindex", rawget(w, "k"), rawget(w, "other"))

local proto = { __add = function()
	return "added"
end }
local v = setmetatable({}, setmetatable({}, proto))
print("metamethod through the chain", result(pcall(function()
	return v + 1
end)))

local s = {}
setmetatable(s, s)
print("self miss", (pcall(function()
	return s.missing
end)))
print("self rawget", (pcall(rawget, s, "missing")))
print("self write", (pcall(function()
	s.newkey = 1
end)))
local p, q = {}, {}
setmetatable(p, q)
setmetatable(q, p)
print("two-cycle", (pcall(function()
	return p.x
end)))
local long = { entry = 1 }
for _ = 1, 101 do
	long = setmetatable({}, long)
end
print("chain of 101", pcall(rawget, long, "entry"))
local clock = setmetatable({}, { year = 2020, month = 3, day = 2, hour = 12, min = 0, sec = 0 })
print("os.time through the metatable", result(pcall(os.time, clock)))
local saved_package = package
package = nil
setmetatable(_G, { package = { classpath = "" } })
local found, loaded = pcall(bytecodeloader, "missing")
setmetatable(_G, nil)
package = saved_package
print("bytecodeloader through the metatable", found, loaded)
-- A field the date table lacks whose name no chunk has used (this file never writes it) is still looked for up
-- the chain, so a table that is its own metatable fails the game's walk.
local cyclic = { year = 2020, month = 3, day = 2, hour = 12, min = 0, sec = 0 }
setmetatable(cyclic, cyclic)
print("os.time on a cycle missing a field", (pcall(os.time, cyclic)))
print("done")
