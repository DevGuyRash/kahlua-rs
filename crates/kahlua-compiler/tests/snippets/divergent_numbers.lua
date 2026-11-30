-- Number literals that Kahlua reads with Java's Double.parseDouble and Long.parseLong, and luac5.1 with strtod
-- and strtoul. The reference listing holds Java's own bits for each, so it checks this crate's parser.
--
-- read_numeral only ever collects digits and dots, then one optional signed Ee exponent, then letters, digits and
-- underscores. So a hexadecimal float can reach Java's parser only without a point and with an unsigned binary
-- exponent: `0X1.8p1` and `0X1p-4` are two tokens and a malformed number, not hexadecimal floats.
local hexfloat = {0X1p4, 0X1p0, 0X10p0, 0XFFp8, 0X1p1024}
local hexfloat_rounding = {0X20000000000001p0, 0X20000000000003p0, 0X1fffffffffffffp0}
local suffixes = {1d, 1f, 1.5D, 1.5F, 1e3d}
local decimal_edges = {1e400, 1e-400, 1e308, 1e-308, 5e-324, 2.2250738585072014e-308}
local plain = {5., .5, 0.0, 9007199254740993, 9007199254740992}
local hex = {0xFF, 0x7fffffffffffffff, 0x10, 0x0}
return hexfloat, hexfloat_rounding, suffixes, decimal_edges, plain, hex
