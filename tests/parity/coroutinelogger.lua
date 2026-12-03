-- An error in a null-named coroutine frame can stop the root protected call.
local f = assert(loadstring("return function() return {} + 1 end", "child"))()
local ok, msg, trace = coroutine.resume(coroutine.create(f))
print("continued", ok, msg, trace)
