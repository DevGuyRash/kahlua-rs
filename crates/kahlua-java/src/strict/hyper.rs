//! fdlibm's `sinh`, `cosh` and `tanh`.
//!
//! musl replaced all three with its own routines, so these follow fdlibm 5.3's `e_sinh.c`, `e_cosh.c` and
//! `s_tanh.c`, which is what Java specifies: the same thresholds (22, `log(DBL_MAX)`, the overflow word
//! `0x408633ce 8fb9f87d`) and the same expressions over `expm1` and `exp`.

use super::explog::{exp, expm1};
use super::util::{fabs, hi, lo};

const SHUGE: f64 = 1.0e307;
const HUGE: f64 = 1.0e300;
const TINY: f64 = 1.0e-300;

/// `StrictMath.sinh(double)`, fdlibm `e_sinh.c`.
pub fn sinh(x: f64) -> f64 {
    let jx = hi(x);
    let ix = jx & 0x7fff_ffff;

    /* x is INF or NaN */
    if ix >= 0x7ff0_0000 {
        return x + x;
    }

    let h = if (jx as i32) < 0 { -0.5 } else { 0.5 };
    /* |x| in [0,22], return sign(x)*0.5*(E+E/(E+1)) */
    if ix < 0x4036_0000 {
        /* |x| < 22 */
        if ix < 0x3e30_0000 {
            /* |x| < 2**-28 */
            if SHUGE + x > 1.0 {
                return x; /* sinh(tiny) = tiny with inexact */
            }
        }
        let t = expm1(fabs(x));
        if ix < 0x3ff0_0000 {
            return h * (2.0 * t - t * t / (t + 1.0));
        }
        return h * (t + t / (t + 1.0));
    }

    /* |x| in [22, log(maxdouble)] return 0.5*exp(|x|) */
    if ix < 0x4086_2e42 {
        return h * exp(fabs(x));
    }

    /* |x| in [log(maxdouble), overflowthresold] */
    if ix < 0x4086_33ce || (ix == 0x4086_33ce && lo(x) <= 0x8fb9_f87d) {
        let w = exp(0.5 * fabs(x));
        let t = h * w;
        return t * w;
    }

    /* |x| > overflowthresold, sinh(x) overflows */
    x * SHUGE
}

/// `StrictMath.cosh(double)`, fdlibm `e_cosh.c`.
pub fn cosh(x: f64) -> f64 {
    let ix = hi(x) & 0x7fff_ffff;

    /* x is INF or NaN */
    if ix >= 0x7ff0_0000 {
        return x * x;
    }

    /* |x| in [0,0.5*ln2], return 1+expm1(|x|)^2/(2*exp(|x|)) */
    if ix < 0x3fd6_2e43 {
        let t = expm1(fabs(x));
        let w = 1.0 + t;
        if ix < 0x3c80_0000 {
            return w; /* cosh(tiny) = 1 */
        }
        return 1.0 + (t * t) / (w + w);
    }

    /* |x| in [0.5*ln2,22], return (exp(|x|)+1/exp(|x|))/2 */
    if ix < 0x4036_0000 {
        let t = exp(fabs(x));
        return 0.5 * t + 0.5 / t;
    }

    /* |x| in [22, log(maxdouble)] return half*exp(|x|) */
    if ix < 0x4086_2e42 {
        return 0.5 * exp(fabs(x));
    }

    /* |x| in [log(maxdouble), overflowthresold] */
    if ix < 0x4086_33ce || (ix == 0x4086_33ce && lo(x) <= 0x8fb9_f87d) {
        let w = exp(0.5 * fabs(x));
        let t = 0.5 * w;
        return t * w;
    }

    /* |x| > overflowthresold, cosh(x) overflows */
    HUGE * HUGE
}

/// `StrictMath.tanh(double)`, fdlibm `s_tanh.c`.
pub fn tanh(x: f64) -> f64 {
    let jx = hi(x);
    let ix = jx & 0x7fff_ffff;

    /* x is INF or NaN */
    if ix >= 0x7ff0_0000 {
        if (jx as i32) >= 0 {
            return 1.0 / x + 1.0; /* tanh(+-inf) = +-1 */
        }
        return 1.0 / x - 1.0; /* tanh(NaN) = NaN */
    }

    let z;
    if ix < 0x4036_0000 {
        /* |x| < 22 */
        if ix < 0x3c80_0000 {
            /* |x| < 2**-55: tanh(small) = small, and not merely x, which is a bit away */
            return x * (1.0 + x);
        }
        if ix >= 0x3ff0_0000 {
            /* |x| >= 1 */
            let t = expm1(2.0 * fabs(x));
            z = 1.0 - 2.0 / (t + 2.0);
        } else {
            let t = expm1(-2.0 * fabs(x));
            z = -t / (t + 2.0);
        }
    } else {
        /* |x| > 22, return +-1 */
        z = 1.0 - TINY; /* raise inexact flag */
    }
    if (jx as i32) >= 0 { z } else { -z }
}
