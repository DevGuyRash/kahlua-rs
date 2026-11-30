local fns = {}
local n = 0
repeat
  local x = n
  local f = function() return x end
  fns[#fns + 1] = f
  n = n + 1
until x >= 3 or n > 3
repeat
  local y = n
  n = n - 1
until y == 0
while n < 3 do
  local z = n
  fns[#fns + 1] = function() z = z + 1 return z end
  n = n + 1
end
for i = 1, 3 do
  local w = i
  fns[#fns + 1] = function() return w end
end
return fns
