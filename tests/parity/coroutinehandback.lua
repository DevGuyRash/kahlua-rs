-- Errors that leave a coroutine without passing through `error`: what the resume hands back.
--
-- An error the VM raises (arithmetic, indexing, a call of nil, a concatenation) or a native other than
-- `error` raises comes back from the resume as `false` and the message in both real Kahluas. The game's
-- Kahlua stops the whole program instead when the error came from `error` (coroutineerrors records that),
-- so no such case can be here. Only the status, the types and the coroutine's state are printed: the game
-- decorates the messages themselves.

local function types(...)
	local parts = {}
	for i = 1, select("#", ...) do
		parts[#parts + 1] = type((select(i, ...)))
	end
	return table.concat(parts, ",")
end

local function try(label, body)
	local co = coroutine.create(body)
	local function report(ok, ...)
		print(label, ok, types(...), coroutine.status(co))
	end
	report(coroutine.resume(co))
end

try("arithmetic", function()
	return {} + 1
end)
try("index nil", function()
	local t = nil
	t.x = 1
end)
try("call nil", function()
	local f
	f()
end)
try("concat table", function()
	return {} .. "x"
end)
try("comparator", function()
	table.sort({ 3, 1, 2 }, function(a, b)
		return {} + 1
	end)
end)
try("deep arithmetic", function()
	local function inner()
		return {} + 1
	end
	return inner()
end)
print("pcall resume", types(pcall(coroutine.resume, coroutine.create(function()
	return {} + 1
end))))
local wrapped = coroutine.wrap(function()
	return {} + 1
end)
print("pcall wrap", (pcall(wrapped)))
local outer = coroutine.create(function()
	return coroutine.resume(coroutine.create(function()
		return {} + 1
	end))
end)
print("nested", types(coroutine.resume(outer)), coroutine.status(outer))
print("after the failures", "still running")
