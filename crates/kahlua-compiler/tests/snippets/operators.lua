local a, b, c = 1, 2, 3
local x = a + b * c - a / b % c
local y = -a + #"abc" - (not a and 1 or 2)
local z = a .. b .. c .. "tail"
local p = a ^ b ^ c
local q = (a + b) * (c - a)
local r = a < b and b <= c or c > a and a >= b
local s = a == b or a ~= c
g = a + 1
h = 1 + a
t = {}
t.k = a
t[b] = c
t[a + b] = t[c] * 2
return x, y, z, p, q, r, s
