local body = loadstring('return function() local t; return t.x end')()
local ok, msg = pcall(function() return coroutine.resume(coroutine.create(body)) end)
print('coroutinechildtail', ok, msg)
