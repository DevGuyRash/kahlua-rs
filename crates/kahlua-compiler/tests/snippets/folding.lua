local add = 1 + 2
local sub = 7 - 9
local mul = 3 * 4
local div = 7 / 2
local mod = 7 % 3
local neg = -5
local nested = 1 + 2 * 3 - 4 / 5
local divzero = 1 / 0
local negdivzero = -1 / 0
local nanmod = 0 % 0
local modzero = 7 % 0
local unmneg = - -3
local deep = 1 + 2 + 3 + 4 + 5 + 6
local mixed = 2 * 3 + x
local str = -"1"
return add, sub, mul, div, mod, neg, nested, divzero, negdivzero, nanmod, modzero, unmneg, deep, mixed, str
