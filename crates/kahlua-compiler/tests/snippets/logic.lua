local a, b, c, d = 1, nil, false, true
local x = a and b
local y = a or b
local z = a and b or c
local w = (a and b) or (c and d) or a
local v = not (a and b)
if a and b then x = 1 elseif c or d then x = 2 else x = 3 end
while a and not c do a = nil end
local chain = a and a.b and a.b.c and a.b.c.d
local t = {a and 1, b or 2, c and d}
return x, y, z, w, v, chain, t
