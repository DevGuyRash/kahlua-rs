//! fdlibm's `sin`, `cos` and `tan`, with their kernels over the reduced argument.
//!
//! These follow fdlibm 5.3's `s_sin.c`, `s_cos.c` and `s_tan.c` and the kernels `k_sin.c`, `k_cos.c` and
//! `k_tan.c`, which is what Java specifies for `StrictMath`. The later `msun` rewrites of the kernels regroup
//! these polynomials (`S2+z*(S3+z*S4)+z*w*(S5+z*S6)` where fdlibm has `S2+z*(S3+z*(S4+z*(S5+z*S6)))`) and sum
//! `k_cos` a different way, and they differ from Java in the last bit, so the shape of every expression here
//! matters as much as the constants do: `one-(0.5*z-(z*r-x*y))` is not `1.0-0.5*z+z*r-x*y`.
//!
//! Each kernel takes the reduced argument as a two-part sum `x+y`, because for an argument near a multiple of
//! pi/2 the reduction cancels away most of `x`'s bits and only the tail `y` carries the rest.

#![allow(clippy::approx_constant, clippy::eq_op, clippy::excessive_precision)]

use super::rem_pio2::rem_pio2;
use super::util::{fabs, from_parts, hi, lo, with_lo};

/// `StrictMath.sin(double)`, fdlibm `s_sin.c`.
pub fn sin(x: f64) -> f64 {
    let mut y = [0.0; 2];
    /* High word of x. */
    let ix = hi(x) & 0x7fff_ffff;

    /* |x| ~< pi/4 */
    if ix <= 0x3fe9_21fb {
        return kernel_sin(x, 0.0, 0);
    }
    /* sin(Inf or NaN) is NaN */
    if ix >= 0x7ff0_0000 {
        return x - x;
    }
    /* argument reduction needed */
    let n = rem_pio2(x, &mut y);
    match n & 3 {
        0 => kernel_sin(y[0], y[1], 1),
        1 => kernel_cos(y[0], y[1]),
        2 => -kernel_sin(y[0], y[1], 1),
        _ => -kernel_cos(y[0], y[1]),
    }
}

/// `StrictMath.cos(double)`, fdlibm `s_cos.c`.
pub fn cos(x: f64) -> f64 {
    let mut y = [0.0; 2];
    /* High word of x. */
    let ix = hi(x) & 0x7fff_ffff;

    /* |x| ~< pi/4 */
    if ix <= 0x3fe9_21fb {
        return kernel_cos(x, 0.0);
    }
    /* cos(Inf or NaN) is NaN */
    if ix >= 0x7ff0_0000 {
        return x - x;
    }
    /* argument reduction needed */
    let n = rem_pio2(x, &mut y);
    match n & 3 {
        0 => kernel_cos(y[0], y[1]),
        1 => -kernel_sin(y[0], y[1], 1),
        2 => -kernel_cos(y[0], y[1]),
        _ => kernel_sin(y[0], y[1], 1),
    }
}

/// `StrictMath.tan(double)`, fdlibm `s_tan.c`.
pub fn tan(x: f64) -> f64 {
    let mut y = [0.0; 2];
    /* High word of x. */
    let ix = hi(x) & 0x7fff_ffff;

    /* |x| ~< pi/4 */
    if ix <= 0x3fe9_21fb {
        return kernel_tan(x, 0.0, 1);
    }
    /* tan(Inf or NaN) is NaN */
    if ix >= 0x7ff0_0000 {
        return x - x; /* NaN */
    }
    /* argument reduction needed */
    let n = rem_pio2(x, &mut y);
    kernel_tan(y[0], y[1], 1 - ((n & 1) << 1)) /* 1 -- n even, -1 -- n odd */
}

const S1: f64 = -1.66666666666666324348e-01; /* 0xBFC55555, 0x55555549 */
const S2: f64 = 8.33333333332248946124e-03; /* 0x3F811111, 0x1110F8A6 */
const S3: f64 = -1.98412698298579493134e-04; /* 0xBF2A01A0, 0x19C161D5 */
const S4: f64 = 2.75573137070700676789e-06; /* 0x3EC71DE3, 0x57B1FE7D */
const S5: f64 = -2.50507602534068634195e-08; /* 0xBE5AE5E6, 0x8A2B9CEB */
const S6: f64 = 1.58969099521155010221e-10; /* 0x3DE5D93A, 0x5ACFD57C */

/// fdlibm's `__kernel_sin` (`k_sin.c`): `sin(x+y)` for `|x| <= pi/4`, with `y` the tail of `x` and `iy == 0`
/// standing for a `y` that is zero.
fn kernel_sin(x: f64, y: f64, iy: i32) -> f64 {
    let ix = hi(x) & 0x7fff_ffff; /* high word of x */
    if ix < 0x3e40_0000 {
        /* |x| < 2**-27 */
        if x as i32 == 0 {
            return x; /* generate inexact */
        }
    }
    let z = x * x;
    let v = z * x;
    let r = S2 + z * (S3 + z * (S4 + z * (S5 + z * S6)));
    if iy == 0 {
        x + v * (S1 + z * r)
    } else {
        x - ((z * (0.5 * y - v * r) - y) - v * S1)
    }
}

const C1: f64 = 4.16666666666666019037e-02; /* 0x3FA55555, 0x5555554C */
const C2: f64 = -1.38888888888741095749e-03; /* 0xBF56C16C, 0x16C15177 */
const C3: f64 = 2.48015872894767294178e-05; /* 0x3EFA01A0, 0x19CB1590 */
const C4: f64 = -2.75573143513906633035e-07; /* 0xBE927E4F, 0x809C52AD */
const C5: f64 = 2.08757232129817482790e-09; /* 0x3E21EE9E, 0xBDB4B1C4 */
const C6: f64 = -1.13596475577881948265e-11; /* 0xBDA8FAE9, 0xBE8838D4 */

/// fdlibm's `__kernel_cos` (`k_cos.c`): `cos(x+y)` for `|x| <= pi/4`, with `y` the tail of `x`.
fn kernel_cos(x: f64, y: f64) -> f64 {
    let ix = hi(x) & 0x7fff_ffff; /* ix = |x|'s high word */
    if ix < 0x3e40_0000 {
        /* if x < 2**27 */
        if x as i32 == 0 {
            return 1.0; /* generate inexact */
        }
    }
    let z = x * x;
    let r = z * (C1 + z * (C2 + z * (C3 + z * (C4 + z * (C5 + z * C6)))));
    if ix < 0x3fd3_3333 {
        /* if |x| < 0.3 */
        return 1.0 - (0.5 * z - (z * r - x * y));
    }
    let qx = if ix > 0x3fe9_0000 {
        /* x > 0.78125 */
        0.28125
    } else {
        from_parts(ix - 0x0020_0000, 0) /* x/4 */
    };
    let hz = 0.5 * z - qx;
    let a = 1.0 - qx;
    a - (hz - (z * r - x * y))
}

const T: [f64; 13] = [
    3.33333333333334091986e-01,  /* 3FD55555, 55555563 */
    1.33333333333201242699e-01,  /* 3FC11111, 1110FE7A */
    5.39682539762260521377e-02,  /* 3FABA1BA, 1BB341FE */
    2.18694882948595424599e-02,  /* 3F9664F4, 8406D637 */
    8.86323982359930005737e-03,  /* 3F8226E3, E96E8493 */
    3.59207910759131235356e-03,  /* 3F6D6D22, C9560328 */
    1.45620945432529025516e-03,  /* 3F57DBC8, FEE08315 */
    5.88041240820264096874e-04,  /* 3F4344D8, F2F26501 */
    2.46463134818469906812e-04,  /* 3F3026F7, 1A8D1068 */
    7.81794442939557092300e-05,  /* 3F147E88, A03792A6 */
    7.14072491382608190305e-05,  /* 3F12B80F, 32F0A7E9 */
    -1.85586374855275456654e-05, /* BEF375CB, DB605373 */
    2.59073051863633712884e-05,  /* 3EFB2A70, 74BF7AD4 */
];
const PIO4: f64 = 7.85398163397448278999e-01; /* 3FE921FB, 54442D18 */
const PIO4LO: f64 = 3.06161699786838301793e-17; /* 3C81A626, 33145C07 */

/// fdlibm's `__kernel_tan` (`k_tan.c`): `tan(x+y)` for `|x| <= pi/4` when `iy == 1`, and `-1/tan(x+y)` when
/// `iy == -1`, with `y` the tail of `x`.
///
/// `tan` needs the reciprocal from the same kernel because `tan` of an argument near an odd multiple of pi/2 is
/// huge, and dividing 1 by the tangent of the remainder afterwards would cost a second rounding; near a multiple
/// of pi the reduced argument is tiny instead, and the branch below computes `-1/(x+y)` to full precision.
fn kernel_tan(x: f64, y: f64, iy: i32) -> f64 {
    let mut x = x;
    let mut y = y;
    let hx = hi(x); /* high word of x */
    let ix = hx & 0x7fff_ffff; /* high word of |x| */
    let big = ix >= 0x3fe5_9428; /* |x| >= 0.6744 */
    if ix < 0x3e30_0000 {
        /* x < 2**-28 */
        if x as i32 == 0 {
            /* generate inexact */
            if ((ix | lo(x)) | (iy + 1) as u32) == 0 {
                return 1.0 / fabs(x);
            }
            if iy == 1 {
                return x;
            }
            /* compute -1 / (x+y) carefully */
            let w = x + y;
            let z = with_lo(w, 0);
            let v = y - (z - x);
            let a = -1.0 / w;
            let t = with_lo(a, 0);
            let s = 1.0 + t * z;
            return t + a * (s + t * v);
        }
    }
    if big {
        if (hx as i32) < 0 {
            x = -x;
            y = -y;
        }
        let z = PIO4 - x;
        let w = PIO4LO - y;
        x = z + w;
        y = 0.0;
    }
    let z = x * x;
    let w = z * z;
    /*
     * Break x^5*(T[1]+x^2*T[2]+...) into
     *    x^5(T[1]+x^4*T[3]+...+x^20*T[11]) +
     *    x^5(x^2*(T[2]+x^4*T[4]+...+x^22*[T12]))
     */
    let r = T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
    let v = z * (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
    let s = z * x;
    let mut r = y + z * (s * (r + v) + y);
    r += T[0] * s;
    let w = x + r;
    if big {
        let v = f64::from(iy);
        return f64::from(1 - ((hx >> 30) & 2) as i32) * (v - 2.0 * (x - (w * w / (w + v) - r)));
    }
    if iy == 1 {
        return w;
    }
    /* compute -1.0/(x+r) accurately */
    let z = with_lo(w, 0);
    let v = r - (z - x); /* z+v = r+x */
    let a = -1.0 / w; /* a = -1.0/w */
    let t = with_lo(a, 0);
    let s = 1.0 + t * z;
    t + a * (s + t * v)
}
