-- Coroutines: resuming, yielding, status, errors and wrap. No coroutine is ever printed, only its type.
-- Every resume goes through pcall, because a Kahlua may raise where Lua 5.1 returns false, and a probe that
-- died on the first of those would record nothing after it.

-- A value as text that never carries an identity: anything but a string, a number, a boolean or nil shows
-- only its type. A Kahlua's pcall also hands back the stack trace and the Java exception; a call is reported
-- through a helper that keeps only whether it returned and what it returned or failed with.
local function shape(value)
	local kind = type(value)
	if kind == "string" then
		-- Only the first line: a resume hands back the stack trace with the message, and a trace says
		-- nothing a reader of this file wants. An address inside a message is written as 0xID.
		local stop = string.find(value, "\n", 1, true)
		local first = stop and string.sub(value, 1, stop - 1) or value
		return (string.gsub(first, "0x%x+", "0xID"))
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

local function resume(label, co, ...)
	outcome(label, coroutine.resume, co, ...)
end

local function status(label, co)
	outcome(label, coroutine.status, co)
end

-- A resume of a coroutine that is suspended, called straight rather than through pcall: the game's Kahlua
-- stops the whole program with "Internal Kahlua error - coroutine changed in pcall" when an error leaves a
-- coroutine that was resumed inside a pcall, so a probe that means to record the error cannot wrap it.
local function direct(label, co, ...)
	local function record(...)
		local parts = {}
		for i = 1, select("#", ...) do
			parts[#parts + 1] = shape((select(i, ...)))
		end
		print(label, table.concat(parts, "\t"))
	end
	record(coroutine.resume(co, ...))
end

local function caught(label, f, ...)
	local ok, value = pcall(f, ...)
	print(label, ok, type(value), shape(value))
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
status("status fresh", co)
direct("resume 1", co, 1, 2)
status("status suspended", co)
direct("resume 2", co, "sent")
direct("resume 3", co, "again")
status("status dead", co)
resume("resume dead", co)

print("running in main", select("#", coroutine.running()), type((coroutine.running())))
local inside = coroutine.create(function()
	print("running inside", select("#", coroutine.running()), type((coroutine.running())))
	outcome("status of self", coroutine.status, (coroutine.running()))
end)
direct("resume running", inside)

local nothing = coroutine.create(function() end)
direct("empty coroutine", nothing)
status("empty coroutine status", nothing)

local values = coroutine.create(function()
	coroutine.yield()
	coroutine.yield(nil)
	coroutine.yield(1, nil, 3)
	return
end)
direct("yield nothing", values)
direct("yield nil", values)
direct("yield three", values)
direct("return nothing", values)

caught("yield in main", coroutine.yield, 1)
local in_pcall = coroutine.create(function()
	return pcall(function()
		coroutine.yield("from inside pcall")
		return "after the yield"
	end)
end)
direct("yield across pcall", in_pcall)
status("status after that", in_pcall)

local nested_outer
local nested_inner = coroutine.create(function()
	coroutine.yield("from the inner one")
	return "inner done"
end)
nested_outer = coroutine.create(function()
	direct("inner resume", nested_inner)
	status("inner status", nested_inner)
	coroutine.yield("from the outer one")
	direct("inner resume again", nested_inner)
	return "outer done"
end)
direct("outer resume", nested_outer)
status("status of inner from main", nested_inner)
resume("outer resume again", nested_outer)

local self_resuming
self_resuming = coroutine.create(function()
	return pcall(coroutine.resume, self_resuming)
end)
resume("resume self", self_resuming)

local resumer = coroutine.create(function()
	coroutine.yield("waiting")
	return "done"
end)
direct("resume twice", resumer)
local from_inside = coroutine.create(function()
	return pcall(coroutine.resume, resumer)
end)
resume("resume from another", from_inside)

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
for _ = 1, 6 do
	local alive_again, value_again = coroutine.resume(counted)
	seen[#seen + 1] = tostring(alive_again) .. ":" .. tostring(value_again)
	if coroutine.status(counted) == "dead" then
		break
	end
end
print("loop", table.concat(seen, " "))
