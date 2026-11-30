local plain = "double"
local single = 'single'
local escapes = "\a\b\f\n\r\t\v\\\"\'\65\066\9\99\049\0"
local long = [[a long
string with ]] .. [==[ a level ]==]
local empty = [[]]
local firstnl = [[
starts after a newline]]
--[[ a long comment
spanning lines ]]
--[==[ a deeper comment ]==]
-- a short comment
local concat = plain .. single .. escapes .. long .. empty .. firstnl
local same = "double"
return plain, single, escapes, long, empty, firstnl, concat, same
