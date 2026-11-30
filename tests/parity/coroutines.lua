-- Coroutines: resuming, yielding, status, errors and wrap. No coroutine is ever printed, only its type.

local function caught(label, f, ...)
	local ok, value = pcall(f, ...)
	print(label, ok, type(value), type(value) == "string" and value or tostring(value))
end

local co = coroutine.create(function(a, b)
	print("inside", a, b)
	local sent = coroutine.yield(a + b)
	print("resumed with", sent)
	local more = coroutine.yield(sent, "second")
	print("resumed again with", more)
	return "returned", 42
end)
print("type", type(co))
print("status fresh", coroutine.status(co))
print("resume 1", coroutine.resume(co, 1, 2))
print("status suspended", coroutine.status(co))
print("resume 2", coroutine.resume(co, "sent"))
print("resume 3", coroutine.resume(co, "again"))
print("status dead", coroutine.status(co))
print("resume dead", coroutine.resume(co))

print("running in main", select("#", coroutine.running()), type((coroutine.running())))
local inside = coroutine.create(function()
	print("running inside", select("#", coroutine.running()), type((coroutine.running())))
	print("status of self", coroutine.status((coroutine.running())))
end)
print("resume running", coroutine.resume(inside))

local nothing = coroutine.create(function() end)
print("empty coroutine", coroutine.resume(nothing), coroutine.status(nothing))

local values = coroutine.create(function()
	coroutine.yield()
	coroutine.yield(nil)
	coroutine.yield(1, nil, 3)
	return
end)
print("yield nothing", coroutine.resume(values))
print("yield nil", coroutine.resume(values))
print("yield three", coroutine.resume(values))
print("return nothing", coroutine.resume(values))

local failing = coroutine.create(function()
	error("inside the coroutine")
end)
print("error resume", coroutine.resume(failing))
print("status after error", coroutine.status(failing))
print("resume after error", coroutine.resume(failing))

local raising = coroutine.create(function()
	error({ code = 7 })
end)
local ok, value = coroutine.resume(raising)
print("error value", ok, type(value))

local wrapped = coroutine.wrap(function(start)
	local next_value = coroutine.yield(start + 1)
	coroutine.yield(next_value + 1)
	return "wrap done"
end)
print("wrap", wrapped(10))
print("wrap again", wrapped(20))
print("wrap last", wrapped())
caught("wrap dead", wrapped)
local wrap_failing = coroutine.wrap(function()
	error("from a wrapped coroutine")
end)
caught("wrap error", wrap_failing)

caught("yield in main", coroutine.yield, 1)
local in_pcall = coroutine.create(function()
	return pcall(function()
		coroutine.yield("from inside pcall")
		return "after the yield"
	end)
end)
print("yield across pcall", coroutine.resume(in_pcall))
print("status after that", coroutine.status(in_pcall))

local nested_outer
local nested_inner = coroutine.create(function()
	coroutine.yield("from the inner one")
	return "inner done"
end)
nested_outer = coroutine.create(function()
	print("inner resume", coroutine.resume(nested_inner))
	print("inner status", coroutine.status(nested_inner))
	coroutine.yield("from the outer one")
	print("inner resume again", coroutine.resume(nested_inner))
	return "outer done"
end)
print("outer resume", coroutine.resume(nested_outer))
print("status of inner from main", coroutine.status(nested_inner))
print("outer resume again", coroutine.resume(nested_outer))

local self_resuming
self_resuming = coroutine.create(function()
	return coroutine.resume(self_resuming)
end)
print("resume self", coroutine.resume(self_resuming))

local resumer = coroutine.create(function()
	coroutine.yield("waiting")
	return "done"
end)
print("resume twice", coroutine.resume(resumer))
local from_inside = coroutine.create(function()
	return coroutine.resume(resumer)
end)
print("resume from another", coroutine.resume(from_inside))

caught("create non function", coroutine.create, 5)
caught("create nil", coroutine.create)
caught("resume non thread", coroutine.resume, {})
caught("status non thread", coroutine.status, "x")
caught("wrap non function", coroutine.wrap, 5)

local counted = coroutine.create(function()
	for i = 1, 3 do
		coroutine.yield(i)
	end
	return "counted"
end)
local seen = {}
while true do
	local alive, value = coroutine.resume(counted)
	seen[#seen + 1] = tostring(alive) .. ":" .. tostring(value)
	if coroutine.status(counted) == "dead" then
		break
	end
end
print("loop", table.concat(seen, " "))
