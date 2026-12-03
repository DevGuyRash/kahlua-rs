-- Lexer cases exercised by the two independent reviews.
local function shape(value)
	if type(value) == "string" then
		value = string.gsub(value, "\\", "\\\\")
		return (string.gsub(value, "\n", "\\n"))
	end
	return tostring(value)
end

do
local function closure_text(f)
	return tostring(setmetatable({}, { __tostring = function() return f end }))
end
local cases = {
 {"global function", "function gfoo() return {} + 1 end return gfoo"},
 {"dotted", "local a = {b={}}; function a.b.c() return {} + 1 end return a.b.c"},
 {"method", "local a = {}; function a:m() return {} + 1 end return a.m"},
 {"nested inner", "local function outer() local function inner() return {} + 1 end return inner end return outer()"},
 {"anon after inner", "local function outer() local function inner() end; return function() return {} + 1 end end return outer()"},
 {"after params", "local function f(a, b) return function() return {} + 1 end end return f(1,2)"},
 {"after number", "local x = 5; return function() return {} + 1 end"},
 {"after string", "local x = 'str'; return function() return {} + 1 end"},
 {"after long string", "local x = [[long]]; return function() return {} + 1 end"},
 {"after comment", "local y; -- foo\n return function() return {} + 1 end"},
 {"after long comment", "local y; --[[ zzz ]] return function() return {} + 1 end"},
 {"after keyword names", "local y = nil; local z = true; return function() return {} + 1 end"},
 {"escape string", "local x = 'a\\65\\n'; return function() return {} + 1 end"},
 {"utf8 string", "local x = 'caf\195\169'; return function() return {} + 1 end"},
 {"nul string", "local x = 'a\\0b'; return function() return {} + 1 end"},
 {"paren", "return (function() return {} + 1 end)"},
 {"field assign", "local t = {}; t.fld = function() return {} + 1 end; return t.fld"},
 {"index assign", "local t = {}; t['k'] = function() return {} + 1 end; return t.k"},
 {"table ctor field", "local t = {fld = function() return {} + 1 end}; return t.fld"},
 {"table ctor list", "local t = {function() return {} + 1 end}; return t[1]"},
 {"table ctor after name", "local nm; local t = {nm, function() return {} + 1 end}; return t[2]"},
 {"table ctor string key", "local t = {['k'] = function() return {} + 1 end}; return t.k"},
 {"table ctor later", "local t = {a = 1, b = function() return {} + 1 end}; return t.b"},
 {"table ctor nested", "local t = {a = {b = function() return {} + 1 end}}; return t.a.b"},
 {"for loop", "local r; for k, v in pairs({1}) do r = function() return {} + 1 end end return r"},
 {"call arg", "local function id(x) return x end return id(function() return {} + 1 end)"},
 {"call string arg", "local function id(s, x) return x end return id('lbl', function() return {} + 1 end)"},
 {"call number arg", "local function id(s, x) return x end return id(7, function() return {} + 1 end)"},
 {"local function recursion", "local function r() return function() return {} + 1 end end return r()"},
 {"upvalue", "local up = 1; local function f() return up + {} end return f"},
 {"vararg main", "local a = ...; return function() return {} + 1 end"},
 {"two fns same line", "local a, b = function() end, function() return {} + 1 end return b"},
 {"after goto-like", "local goto_ = 1; return function() return {} + 1 end"},
 {"semicolon", "local q = 1;;; return function() return {} + 1 end"},
 {"operator", "local q = 1 + 2 * 3; return function() return {} + 1 end"},
 {"name len 0 string", "local q = ''; return function() return {} + 1 end"},
 {"concat op", "local q = 'a' .. 'b'; return function() return {} + 1 end"},
 {"while", "local q = 1; while q < 0 do end return function() return {} + 1 end"},
 {"if", "local q = 1; if q then q = 2 end return function() return {} + 1 end"},
 {"repeat", "local q = 1; repeat q = q + 1 until q > 2 return function() return {} + 1 end"},
 {"fn in fn first", "return (function() return function() return {} + 1 end end)()"},
 {"fn in fn named", "local function a() return function() return {} + 1 end end return a()"},
 {"dots", "local function a(...) return function() return {} + 1 end end return a()"},
 {"two level stale", "local function a() local function b() end local function c() end return function() return {} + 1 end end return a()"},
 {"unary", "local q = -1; return function() return {} + 1 end"},
}
for _, c in ipairs(cases) do
	local label, src = c[1], c[2]
	local chunk, err = loadstring(src, "ch")
	if not chunk then
		print(label, "compile", shape(err))
	else
		local ok, f = pcall(chunk)
		if not ok then
			print(label, "run", shape(f))
		else
			local ok2, msg, trace = pcall(f)
			print(label, shape(msg), shape(select(2, pcall(closure_text, f))), shape(trace))
		end
	end
end
-- anonymous chunk names
local c = loadstring("return {} + 1")
print("anon chunk", shape(select(2, pcall(c))))
local c = loadstring("local function f() return {} + 1 end return f")()
print("anon nested", shape(select(2, pcall(c))), shape((select(3, pcall(c)))))
local c = loadstring("local function f() return {} + 1 end return f", "")()
print("empty chunk name", shape(select(2, pcall(c))), shape(select(3, pcall(c))))
local c = loadstring("return function() return {} + 1 end", "")()
print("empty chunk name null", shape(select(2, pcall(c))), shape(select(3, pcall(c))))
end

do
local function shape(v)
	if type(v) == "string" then
		local out = {}
		for i = 1, #v do
			local c = string.byte(v, i)
			if c < 32 or c == 60 or c > 126 then out[#out + 1] = string.format("<%d>", c) else out[#out + 1] = string.char(c) end
		end
		return table.concat(out)
	end
	return tostring(v)
end
local function closure_text(f)
	return tostring(setmetatable({}, { __tostring = function() return f end }))
end
local cases = {
 {"raw euro", "local x = '€'; return function() return {} + 1 end"},
 {"raw accent", "local x = 'é'; return function() return {} + 1 end"},
 {"raw emoji", "local x = '😀'; return function() return {} + 1 end"},
 {"raw cjk", "local x = '漢字'; return function() return {} + 1 end"},
 {"escape high", "local x = '\\200\\201'; return function() return {} + 1 end"},
 {"escape 255", "local x = '\\255'; return function() return {} + 1 end"},
 {"escape utf8 pair", "local x = '\\195\\169'; return function() return {} + 1 end"},
 {"escape utf8 trunc", "local x = '\\195'; return function() return {} + 1 end"},
 {"escape utf8 3", "local x = '\\226\\130\\172'; return function() return {} + 1 end"},
 {"escape utf8 4", "local x = '\\240\\159\\152\\128'; return function() return {} + 1 end"},
 {"escape overlong", "local x = '\\192\\128'; return function() return {} + 1 end"},
 {"escape surrogate", "local x = '\\237\\160\\128'; return function() return {} + 1 end"},
 {"escape nl", "local x = 'a\\\nb'; return function() return {} + 1 end"},
 {"escape tab", "local x = 'a\\tb\\r\\a\\b\\f\\v'; return function() return {} + 1 end"},
 {"escape quotes", "local x = 'a\\'b\\\"c\\\\d'; return function() return {} + 1 end"},
 {"long string lvl2", "local x = [==[ab]]cd]==]; return function() return {} + 1 end"},
 {"long string nl", "local x = [[\nab\ncd]]; return function() return {} + 1 end"},
 {"long string crlf", "local x = [[a\r\nb\rc\n\rd]]; return function() return {} + 1 end"},
 {"long string raw", "local x = [[é€]]; return function() return {} + 1 end"},
 {"long string empty", "local x = [[]]; return function() return {} + 1 end"},
 {"long string only nl", "local x = [[\n]]; return function() return {} + 1 end"},
 {"dec escape nul", "local x = '\\0'; return function() return {} + 1 end"},
 {"name underscore", "local _ = 1; return function() return {} + 1 end"},
 {"name long", "local " .. string.rep("n", 300) .. " = 1; return function() return {} + 1 end"},
 {"str long", "local x = '" .. string.rep("s", 300) .. "'; return function() return {} + 1 end"},
}
for _, c in ipairs(cases) do
	local label, src = c[1], c[2]
	local chunk, err = loadstring(src, "ch")
	if not chunk then
		print(label, "compile", shape(err))
	else
		local ok, f = pcall(chunk)
		if not ok then print(label, "run", shape(f))
		else
			local ok2, msg, trace = pcall(f)
			print(label, shape(msg), shape(select(2, pcall(closure_text, f))), shape(trace))
		end
	end
end
end

do
local function closure_text(f)
	return tostring(setmetatable({}, { __tostring = function() return f end }))
end
local B = "return function() return {} + 1 end"
local cases = {
 {"ctor call entry", "local function f(x) return x end local t = { f(function() return {} + 1 end) } return t[1]"},
 {"ctor mixed", "local t = { a = 1, 5, function() return {} + 1 end } return t[2]"},
 {"ctor mixed2", "local t = { a = 1, b = 2, c = function() return {} + 1 end } return t.c"},
 {"ctor nested ctor", "local t = { { x = 1 }, { y = function() return {} + 1 end } } return t[2].y"},
 {"ctor nested ctor2", "local t = { { function() return {} + 1 end } } return t[1][1]"},
 {"ctor str key", "local t = { ['a'] = 1, ['b'] = function() return {} + 1 end } return t.b"},
 {"ctor semicolon", "local t = { a = 1; b = function() return {} + 1 end } return t.b"},
 {"ctor names list", "local a, b = 1, 2; local t = { a, b, function() return {} + 1 end } return t[3]"},
 {"ctor name eq ctor", "local t = { a = { b = { c = function() return {} + 1 end } } } return t.a.b.c"},
 {"ctor name then string", "local function f(s) return s end local t = { f 'k', function() return {} + 1 end } return t[2]"},
 {"ctor name then table", "local function f(s) return s end local t = { f {}, function() return {} + 1 end } return t[2]"},
 {"ctor name dot", "local o = {p = 1}; local t = { o.p, function() return {} + 1 end } return t[2]"},
 {"ctor name colon", "local o = {m = function() end}; local t = { o:m(), function() return {} + 1 end } return t[2]"},
 {"ctor lookahead string", "local t = { 'only', function() return {} + 1 end } return t[2]"},
 {"ctor lookahead later", "local t = { x = 'p', function() return {} + 1 end } return t[1]"},
 {"method arg", "local o = {m = function(self, f) return f end}; return o:m(function() return {} + 1 end)"},
 {"dotted arg", "local o = {a = {c = function(f) return f end}}; return o.a.c(function() return {} + 1 end)"},
 {"index str arg", "local o = {k = function(f) return f end}; return o['k'](function() return {} + 1 end)"},
 {"paren call arg", "local f = function(g) return g end; return (f)(function() return {} + 1 end)"},
 {"two fns", "local function f(a, b) return b end; return f(function(p, q) end, function() return {} + 1 end)"},
 {"or", "local x; x = x or function() return {} + 1 end; return x"},
 {"and or", "local c = true; return c and function() return {} + 1 end or function() end"},
 {"not", "local c = not function() end; return function() return {} + 1 end"},
 {"for in", "local r; for _, f in ipairs({1}) do r = function() return {} + 1 end end return r"},
 {"for num", "local r; for i = 1, 1 do r = function() return {} + 1 end end return r"},
 {"table assign loop", "local t = {}; for i = 1, 2 do t[i] = function() return {} + 1 end end return t[2]"},
 {"multiple assign", "local a, b; a, b = 1, function() return {} + 1 end; return b"},
 {"string call", "local function f(s) return function() return {} + 1 end end return f'x'"},
 {"table call", "local function f(s) return function() return {} + 1 end end return f{}"},
 {"vararg", "local function f(...) return function() return {} + 1 end end return f(1)"},
 {"local multiple", "local a, b, c = 1, 2, function() return {} + 1 end; return c"},
 {"deep nest", "return (function() return (function() return (function() return {} + 1 end) end) end)()()"},
 {"closure upvalue", "local up = 0; local function mk() return function() up = up + {} end end return mk()"},
 {"after goto name", "local x = 1; do local y = 2 end; return function() return {} + 1 end"},
 {"function expr statement", "local t = {}; t.a = {}; t.a.b = function() return {} + 1 end; return t.a.b"},
 {"colon def after dot", "local t = {a = {}}; function t.a:m() return {} + 1 end; return t.a.m"},
 {"global dotted def", "gt = {a = {}}; function gt.a.zz() return {} + 1 end; return gt.a.zz"},
 {"global colon def", "gt2 = {}; function gt2:mm() return {} + 1 end; return gt2.mm"},
 {"return after fn", "local function a() end; local function b() end; return function() return {} + 1 end"},
 {"comment between", "local a = 1 --[[x]] --[==[ y ]==]\n return function() return {} + 1 end"},
 {"numbers", "local a = 0x10 + 1e3 + .5; return function() return {} + 1 end"},
 {"concat", "local a = 'x' .. 'y' .. 'z'; return function() return {} + 1 end"},
 {"len", "local a = #'hello'; return function() return {} + 1 end"},
}
for _, c in ipairs(cases) do
	local label, src = c[1], c[2]
	local chunk, err = loadstring(src, "ch")
	if not chunk then
		print(label, "compile", shape(err))
	else
		local ok, f = pcall(chunk)
		if not ok then print(label, "run", shape(f))
		else
			local ok2, msg, trace = pcall(f)
			print(label, shape(msg), shape(select(2, pcall(closure_text, f))), shape(trace))
		end
	end
end
end
