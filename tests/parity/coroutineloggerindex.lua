local function shape(v)
	if type(v) == "string" then return (string.gsub(string.gsub(v, "0x%x+", "0xID"), "\n", " | ")) end
	return tostring(v)
end
local body = loadstring("return function() local t; return t.x end")()
local c = coroutine.create(body)
print("bare null-named co", coroutine.resume(c))
print("after")
