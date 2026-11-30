//! Java-compatible numerics for kahlua-rs: pure functions that give the same results as the Java platform methods
//! Kahlua2 calls.
//!
//! Kahlua2 runs on a JVM, so what its programs see of numbers is Java's: `Double.toString` decides what
//! `tostring(1/3)` looks like, `Double.valueOf` decides what `tonumber(s)` accepts, `java.util.Random` decides what
//! `math.random` returns, and `java.lang.Math` decides what `math.sin` computes. Everything here reproduces those
//! methods exactly, with no state and no I/O, so the rest of the port can stay ignorant of Java.
//!
//! Two deliberate departures, both noted where they live:
//!
//! * the math functions are `StrictMath`, that is fdlibm, rather than `Math`. HotSpot may compute `sin`, `cos`,
//!   `tan`, `exp`, `log`, `log10` and `pow` with platform intrinsics whose last bit differs from fdlibm's, and it
//!   differs by machine. fdlibm is the same bits everywhere, which is what a deterministic VM needs.
//! * strings are UTF-16 code units (`&[u16]`), because a Kahlua string is a Java string.
//!
//! Where Java throws `NumberFormatException` these functions return `None`; where Java throws for an out-of-range
//! argument (`Random::next_int_bound`) they return `None` too, and the math functions answer NaN or an infinity
//! where Java does, so a Lua program cannot bring the host down through any of this.

#![forbid(unsafe_code)]

mod big;
mod cast;
mod digits;
mod dtoa;
mod kahlua;
mod parse;
mod random;
pub mod strict;
mod utf8;

pub use cast::{double_hash_code, double_to_int, double_to_long, double_to_short, string_hash_code};
pub use digits::char_digit;
pub use dtoa::{MAX_NUMBER_TEXT, double_to_string, number_to_string, write_number};
pub use kahlua::{fmod, frexp, ipow, is_negative, ldexp, modf, round, tonumber};
pub use parse::{parse_double, parse_int, parse_long};
pub use random::{Random, SeedUniquifier};
pub use utf8::{decode_utf8, encode_utf8};
