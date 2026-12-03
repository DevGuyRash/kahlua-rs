local function shape(v)
	if type(v) == "string" then return (string.gsub(string.gsub(v, "0x%x+", "0xID"), "\n", " | ")) end
	return tostring(v)
end
-- a coroutine body whose function is truly null-named, erroring with error() inside a pcall
local body = loadstring("return function() error('boom') end")()
local ok, a, b = pcall(function() local c = coroutine.create(body); return coroutine.resume(c) end)
print("null-named co error()", ok, shape(a), shape(b))
print("after")
