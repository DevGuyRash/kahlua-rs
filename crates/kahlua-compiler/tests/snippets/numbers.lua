local ints = {0, 1, 42, 100000}
local floats = {0.5, .5, 3.14159, 1., 2.0}
local exps = {1e3, 1E3, 1e+3, 1e-3, 1.5e10, 2E-7}
local hex = {0xff, 0xFF, 0x10, 0x0, 0x7fffffff}
local dedupe = {1, 1, 1.0, 0.5, 0.5}
return ints, floats, exps, hex, dedupe
