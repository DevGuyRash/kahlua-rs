-- The order pairs walks each library table in: the order its functions were registered, since the game's
-- tables keep insertion order. Upstream's order is its ConcurrentHashMap's.

for _, name in ipairs({ "string", "table", "math", "coroutine", "os" }) do
	local library = _G[name]
	if type(library) == "table" then
		local keys = {}
		for key in pairs(library) do
			keys[#keys + 1] = tostring(key)
		end
		print(name, table.concat(keys, ","))
	else
		print(name, type(library))
	end
end
