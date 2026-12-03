-- tostring of tables and of what a __tostring returns.
--
-- The game's KahluaUtil.tostring calls a table's own `tostring` field when it is a function, converts what
-- that or a __tostring returns as Java's String.valueOf does, and writes any other table as its name (its
-- `Type` field when that is a string, else "table") and identity followed by its entries. Upstream writes a
-- table as "table" and its identity, and casts what a __tostring returns to a string. Identities are never
-- printed: every 0x and the digits after it read 0xID. A thread is left out, since Java writes it with its
-- identity hash, which no recording can fix.

local function show(label, value)
	local ok, text = pcall(tostring, value)
	if ok and type(text) == "string" then
		text = string.gsub(text, "0x%x+", "0xID")
	end
	print(label, ok, type(text), tostring(text))
end
local function returning(value)
	return setmetatable({}, { __tostring = function()
		return value
	end })
end

show("empty", {})
show("one field", { a = 1 })
show("array", { 10, 20 })
show("mixed", { 10, x = "y", 20 })
show("nested table", { inner = {} })
show("table key", { [{}] = 1 })
show("boolean and string", { flag = true, name = "text" })
show("function value", { f = print })
show("closure value", { f = function() end })
show("named by Type", { Type = "ISButton", x = 1 })
show("Type not a string", { Type = 7 })
local Class = { Type = "ISPanel" }
Class.__index = Class
show("Type through __index", setmetatable({ width = 3 }, Class))
show("nested named", { child = { Type = "ISLabel" } })
show("method named tostring", { tostring = function(self)
	return "from the method"
end })
show("tostring field not a function", { tostring = "text" })
show("__tostring string", returning("text"))
show("__tostring whole number", returning(3))
show("__tostring fraction", returning(0.5))
show("__tostring big number", returning(1e10))
show("__tostring nan", returning(0 / 0))
show("__tostring nil", returning(nil))
show("__tostring boolean", returning(true))
show("__tostring table", returning({}))
show("__tostring closure", returning(function() end))
show("__tostring function", returning(print))
show("number", 3)
show("string", "plain")
show("closure", function() end)
show("function", print)

-- A name lookup that runs Lua: one that adds an entry, which the game lists since it takes the keys after the
-- name, and one that removes the entry it is the key of while memory is reclaimed, whose value the game had
-- already read.
local adds = setmetatable({}, { __index = function(self, key)
	if key == "Type" then
		self.visible = 7
		return "Named"
	end
end })
show("a name lookup adds an entry", adds)
local holder = {}
local removing = setmetatable({}, { __index = function(self, field)
	if field == "Type" then
		holder[self] = nil
		local keep = {}
		for i = 1, 4000 do
			keep[i] = string.rep("x", 300) .. i
		end
		return "Key"
	end
end })
holder[removing] = { Type = "Before" }
show("a key's name lookup removes its entry", holder)

-- A `table.newarray` is written by its own iterator, which reads the live array: an entry's name lookup that
-- removes a later index and adds one past the end changes what is written after it.
local array = table.newarray()
array[1] = setmetatable({}, { __index = function(_, field)
	if field == "Type" then
		array[2] = nil
		array[3] = 30
		return "First"
	end
end })
array[2] = 20
local written = tostring(array)
print("array entry removed during the write", string.find(written, "2=", 1, true) ~= nil)
print("array entry added during the write", string.find(written, "3=30", 1, true) ~= nil)
