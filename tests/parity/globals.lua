-- What the environment holds: every global and every key of every global table, sorted, with its type.
--
-- The runner's own four globals (require, ARGS, clock, claim) are left out, so this probe is about the
-- profile. A key that is not a string is counted rather than named: upstream keys its `__classmetatables` by
-- Java class, and a class is not something a Lua program can print.
local runner = { require = true, ARGS = true, clock = true, claim = true }

-- The string keys of a table, sorted, and how many keys it has that are not strings.
local function sorted_keys(t)
	local names, others = {}, 0
	for key in pairs(t) do
		if type(key) == "string" then
			names[#names + 1] = key
		else
			others = others + 1
		end
	end
	table.sort(names)
	return names, others
end

print("_VERSION", _VERSION)
print("_G is _G", _G._G == _G)

local globals, other_globals = sorted_keys(_G)
print("_G other keys", other_globals)

local tables = {}
for i = 1, #globals do
	local name = globals[i]
	if not runner[name] then
		local value = _G[name]
		print("_G", name, type(value))
		if type(value) == "table" and value ~= _G then
			tables[#tables + 1] = name
		end
	end
end

for i = 1, #tables do
	local name = tables[i]
	local keys, others = sorted_keys(_G[name])
	for j = 1, #keys do
		print(name, keys[j], type(_G[name][keys[j]]))
	end
	print(name, "other keys", others)
end

-- Names a mod or a lab may reach for, present or absent.
local wanted = {
	"next", "ipairs", "pairs", "table.ipairs", "table.pairs", "table.next", "table.newarray",
	"table.isempty", "table.wipe", "table.maxn", "table.getn", "table.foreach", "table.foreachi",
	"string.trim", "string.split", "string.contains", "string.gsplit", "string.gmatch", "string.gfind",
	"string.indexOf", "string.startsWith", "string.endsWith", "string.replace",
	"math.random", "math.randomseed", "math.pow", "math.mod", "math.fmod", "math.atan2", "math.round",
	"os.clock", "os.getenv", "os.time", "os.date", "os.difftime", "newrandom", "ZombRand", "ZombRandFloat",
	"getTimestampMs", "xpcall", "pcall", "loadstring", "load", "dofile", "loadfile", "rawlen", "module",
	"setmetatable", "getmetatable", "debugstacktrace", "collectgarbage", "serialize", "deserialize",
	"pp", "loadstream", "bytecodeloader", "luautils", "instanceof", "java", "io", "debug", "jit",
	"coroutine.wrap", "coroutine.running", "coroutine.isyieldable", "unpack", "select", "rawequal",
}
table.sort(wanted)
for i = 1, #wanted do
	local path = wanted[i]
	local dot = string.find(path, ".", 1, true)
	local value
	if dot then
		local holder = _G[string.sub(path, 1, dot - 1)]
		value = type(holder) == "table" and holder[string.sub(path, dot + 1)] or nil
	else
		value = _G[path]
	end
	print("want", path, type(value))
end
