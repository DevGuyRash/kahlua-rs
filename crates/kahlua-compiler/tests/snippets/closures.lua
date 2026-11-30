local counter = 0
local function outer(a)
  local b = a + 1
  local function middle(c)
    local d = b + c
    local function inner()
      counter = counter + 1
      return a + b + c + d + counter
    end
    return inner
  end
  return middle
end
local function recurse(n)
  if n <= 0 then return 0 end
  return n + recurse(n - 1)
end
local fact
fact = function(n) if n < 2 then return 1 end return n * fact(n - 1) end
local shared = 0
local function inc() shared = shared + 1 end
local function get() return shared end
return outer, recurse, fact, inc, get
