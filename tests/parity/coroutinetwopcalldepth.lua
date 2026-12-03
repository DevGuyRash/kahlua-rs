local body = loadstring('return function() local t; return t.x end')()
local ok, msg = pcall(pcall, function() local a, b = coroutine.resume(coroutine.create(body)); return a, b end)
print('coroutinetwopcalldepth', ok, msg)
