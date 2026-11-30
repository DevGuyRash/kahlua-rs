-- What the environment holds: every global and every key of every global table, sorted, with its type.
-- The runner's own four globals (require, ARGS, clock, claim) are left out, so this probe is about the profile.
local runner = { require = true, ARGS = true, clock = true, claim = true }

local function sorted_keys(t)
	local names = {}
	for k, v in pairs(t) do
		if type(k) == "string" then
			names[#names + 1] = k
		else
			names[#names + 1] = "<" .. type(k) .. ">"
		end
	end
	table.sort(names)
	return names
end

print("_VERSION", _VERSION)
print("_G is _G", _G._G == _G)

local globals = sorted_keys(_G)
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
	local keys = sorted_keys(_G[name])
	for j = 1, #keys do
		print(name, keys[j], type(_G[name][keys[j]]))
	end
end

-- Names a mod or a lab may reach for, present or absent.
local wanted = {
	"next", "ipairs", "pairs", "table.ipairs", "table.pairs", "table.next", "table.newarray",
	"string.trim", "string.split", "string.contains", "string.gsplit", "string.gmatch", "string.gfind",
	"math.random", "math.randomseed", "math.pow", "math.mod", "math.fmod", "math.atan2",
	"os.clock", "os.getenv", "os.time", "os.date", "newrandom", "ZombRand", "ZombRandFloat",
	"getTimestampMs", "xpcall", "loadstring", "load", "dofile", "loadfile", "rawlen", "module",
	"setmetatable", "getmetatable", "debugstacktrace", "collectgarbage", "serialize", "tostring_",
	"luautils", "instanceof", "java", "io", "debug", "coroutine.wrap", "coroutine.running",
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
