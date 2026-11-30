local function head(...)
  local a, b = ...
  return a, b
end
local function count(...)
  local t = {...}
  return #t, ...
end
local function pass(...)
  return head(...)
end
local function mixed(a, b, ...)
  local t = {a, b, ...}
  return t, select("#", ...), ...
end
local function nothing(...) end
print(head(1, 2), count(1, 2, 3), pass(4), mixed(5, 6, 7, 8))
return head, count, pass, mixed, nothing, ...
