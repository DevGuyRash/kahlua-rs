local f = print
f()
f(1)
f(1, 2, 3)
f(f(1))
f(f(1), 2)
f("string")
f{1, 2}
f[[long]]
local t = {f = f, g = {h = f}}
t.f(1)
t.g.h(2)
t["f"](3)
local a = f(1)
local b, c = f(1)
local d = {f(1)}
local e = {f(1), f(2)}
return f(1), f(2)
