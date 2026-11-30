-- A coroutine that fails: the error it raises, where it leaves the coroutine, and what wrap does with it.
--
-- These cases are a probe of their own because the game's Kahlua stops the whole program with
-- "Internal Kahlua error - coroutine changed in pcall" as soon as an error leaves a coroutine that was
-- resumed inside a pcall, and the reference runner runs every script inside one. So in that Kahlua nothing
-- after the first of these can be recorded, and keeping them apart lets the rest of the cases be.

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

local failing = coroutine.create(function()
	error("inside the coroutine")
end)
direct("error resume", failing)
status("status after error", failing)
resume("resume after error", failing)

local raising = coroutine.create(function()
	error({ code = 7 })
end)
local alive, value = coroutine.resume(raising)
print("error value", alive, type(value))

local wrapped = coroutine.wrap(function(start)
	local next_value = coroutine.yield(start + 1)
	coroutine.yield(next_value + 1)
	return "wrap done"
end)
caught("wrap", wrapped, 10)
caught("wrap again", wrapped, 20)
caught("wrap last", wrapped)
caught("wrap dead", wrapped)
local wrap_failing = coroutine.wrap(function()
	error("from a wrapped coroutine")
end)
caught("wrap error", wrap_failing)

