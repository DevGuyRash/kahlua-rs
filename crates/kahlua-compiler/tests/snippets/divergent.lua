-- Every line here is a place where Kahlua's compiler and luac5.1 part; see the crate's report.
local pow = 2 ^ 10
local powneg = 2 ^ -1
local overflow = 1e308 * 10
local underflow = -1e308 * 10
local zero = 0.0
local negzero = -0.0
local truncmod = -5 % 3
local truncmod2 = 5 % -3

-- Kahlua's goiftrue jumps straight out on a constant false, and its goiffalse on a constant true, where Lua 5.1
-- loads the constant into a register and tests it.
local falseand = false and 1
local trueor = true or 1
if false then falseand = 1 end
if nil then falseand = 2 else falseand = 3 end
while false do falseand = 4 end
repeat falseand = 5 until false
repeat falseand = 6 until nil

-- Kahlua only sends a VK through exp2anyreg before a unary minus, where Lua 5.1 sends anything that is not a
-- numeral, so these three emit a UNM whose operand addresses the constant table rather than a register.
local unmnil = -nil
local unmtrue = -true
local unmfalse = -false
return falseand, trueor, unmnil, unmtrue, unmfalse
