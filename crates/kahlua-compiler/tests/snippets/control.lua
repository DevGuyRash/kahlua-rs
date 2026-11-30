local x = 0
if x then x = 1 end
if x then x = 1 else x = 2 end
if x then x = 1 elseif not x then x = 2 elseif x == 0 then x = 3 else x = 4 end
if true then x = 1 end
if x == 0 then x = 1 end
do x = x + 1 end
do do do x = x + 1 end end end
local function early(a)
  if a then return 1 end
  if not a then return end
  return 2, 3
end
local function tail(a) return early(a) end
local function notail(a) return (early(a)) end
local nilcond = nil and 1
local nilor = nil or 1
local andchain = x and 1
local orchain = x or 1
return x, early, tail, notail, nilcond, nilor, andchain, orchain
