local obj = {}
function obj:method(a, b) return self, a, b end
function obj.plain(a) return a end
function obj.nested.deep:inner(x) return self, x end
local r = obj:method(1, 2)
local s = obj.plain(3)
local t = obj:method"literal"
local u = obj:method{1, 2}
local v = ("string"):upper()
local w = obj:method(1, 2):method(3, 4)
return r, s, t, u, v, w
