//! `java.lang.StrictMath`: the functions `MathLib` calls, with fdlibm's results bit for bit.
//!
//! Java specifies `StrictMath` as fdlibm 5.3's algorithms, so these are ports of fdlibm's own routines,
//! constants and expression shapes included. They are not ports of the later FreeBSD `msun` rewrites of the same
//! functions, which regroup several of these sums and differ from the JDK in the last bit; where the two part
//! company the vectors in `tests/data` decide, and they decide for fdlibm every time.
//!
//! `Math` is allowed to differ from `StrictMath` in the last bit, and on HotSpot it does, per machine: measured
//! on OpenJDK 27 here, `Math` and `StrictMath` disagree on 27 of 1213 arguments for `sin`, 72 of 1092 for `exp`
//! and 102 of 1255 for `log10`, and agree everywhere for `asin`, `acos`, `atan`, `atan2`, `expm1` and `cosh`.
//! kahlua-rs uses `StrictMath` throughout so that one Lua program gives one answer on every machine.
//!
//! `sqrt`, `floor`, `ceil`, `abs` and `rint` are exact IEEE operations, identical in Java and Rust, so they are
//! one line each.

mod explog;
mod hyper;
mod invtrig;
mod rem_pio2;
mod trig;
mod util;

pub use explog::{exp, expm1, log, log10, pow};
pub use hyper::{cosh, sinh, tanh};
pub use invtrig::{acos, asin, atan, atan2};
pub use trig::{cos, sin, tan};

/// `Math.abs(double)`.
pub fn abs(x: f64) -> f64 {
    util::fabs(x)
}

/// `Math.ceil(double)`.
pub fn ceil(x: f64) -> f64 {
    x.ceil()
}

/// `Math.floor(double)`.
pub fn floor(x: f64) -> f64 {
    x.floor()
}

/// `Math.sqrt(double)`.
pub fn sqrt(x: f64) -> f64 {
    x.sqrt()
}

/// `Math.rint(double)`: to the nearest integer, halves to even.
pub fn rint(x: f64) -> f64 {
    x.round_ties_even()
}

/// 180/pi, rounded once, as `Math.toDegrees` holds it.
const RADIANS_TO_DEGREES: f64 = 180.0 / core::f64::consts::PI;
/// pi/180, rounded once, as `Math.toRadians` holds it.
const DEGREES_TO_RADIANS: f64 = core::f64::consts::PI / 180.0;

/// `Math.toDegrees(double)`.
///
/// The documentation says `angrad * 180.0 / PI`, but the JDK multiplies by one ratio rounded once, which is a
/// different answer in the last bit for a quarter of the arguments tried; the vectors settle it.
pub fn to_degrees(angrad: f64) -> f64 {
    angrad * RADIANS_TO_DEGREES
}

/// `Math.toRadians(double)`, likewise one multiply by `PI/180`.
pub fn to_radians(angdeg: f64) -> f64 {
    angdeg * DEGREES_TO_RADIANS
}
