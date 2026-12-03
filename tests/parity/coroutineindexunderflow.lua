local function body() local t; return t.x end
local mt = setmetatable({}, {__index = function() return coroutine.resume(coroutine.create(body)) end})
local ok, msg = pcall(function() return mt.x end)
print("index handler tail resume", ok, msg)
