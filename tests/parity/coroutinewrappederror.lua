local function body()
	error("boom")
end
local ok, message = pcall(coroutine.wrap(body))
print("protected wrap rethrows child error", ok, message)
