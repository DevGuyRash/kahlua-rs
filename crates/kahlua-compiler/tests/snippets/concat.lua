local a, b, c, d, e = "a", "b", "c", "d", "e"
local two = a .. b
local three = a .. b .. c
local five = a .. b .. c .. d .. e
local grouped = (a .. b) .. (c .. d)
local mixed = a .. 1 .. b .. 2.5
local withcall = a .. tostring(b) .. c
local t = {x = a .. b}
local nested = a .. (b .. (c .. d))
return two, three, five, grouped, mixed, withcall, t, nested
