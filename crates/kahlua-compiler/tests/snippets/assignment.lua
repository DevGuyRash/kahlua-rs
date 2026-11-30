local a, b, c = 1, 2
local d, e = 1, 2, 3
a, b = b, a
a, b, c = c
local t = {}
t.x, t.y = 1, 2
t[a], t[b] = t[b], t[a]
a, t[a] = t[a], a
local i = 1
i, t[i] = i + 1, 20
g1, g2 = 1, 2
g1, t.z, b = b, g1, t.z
return a, b, c, d, e, t
