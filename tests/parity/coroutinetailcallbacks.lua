local function body() local t; return t.x end
local function record(label, ok, message, trace, exception)
	if type(trace) == "string" then
		trace = string.gsub(trace, "\\", "\\\\")
		trace = string.gsub(trace, "\n", "\\n")
	end
	print(label, ok, message, trace, tostring(exception))
end
record("tail pcall resume", pcall(function() return pcall(coroutine.resume, coroutine.create(body)) end))
record("tail resume in nested coroutine", pcall(function()
	return coroutine.resume(coroutine.create(function()
		return coroutine.resume(coroutine.create(body))
	end))
end))
record("tail resume in gsub callback", pcall(string.gsub, "abc", "b", function()
	return coroutine.resume(coroutine.create(body))
end))
record("tail pcall resume within child", coroutine.resume(coroutine.create(function()
	return pcall(function() return coroutine.resume(coroutine.create(body)) end)
end)))
