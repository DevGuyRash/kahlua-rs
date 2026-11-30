local sum = 0
for i = 1, 10 do sum = sum + i end
for i = 10, 1, -2 do sum = sum - i end
for i = 1.5, 3.5, 0.5 do sum = sum + i end
for k, v in pairs({}) do sum = sum + v end
for a, b, c in next, {}, nil do sum = sum + a end
local i = 0
while i < 10 do i = i + 1 if i == 5 then break end end
repeat i = i - 1 until i == 0
do local j = 1 while true do j = j + 1 break end end
for i = 1, 10 do for j = 1, 10 do if i == j then break end end end
return sum
