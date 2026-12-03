local body = loadstring('return function() local t; return t.x end')()
local co = coroutine.create(function() return pcall(function() local a, b = coroutine.resume(coroutine.create(body)); return a, b end) end)
local ok, msg = coroutine.resume(co)
print('coroutinenestedidentity', ok, msg)
