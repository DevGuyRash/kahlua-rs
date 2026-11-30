//! fdlibm's `exp`, `expm1`, `log`, `log10` and `pow`.
//!
//! These follow fdlibm 5.3's own `e_exp.c`, `s_expm1.c`, `e_log.c`, `e_log10.c` and `e_pow.c`, which is what Java
//! specifies for `StrictMath`. Later `msun` rewrites of the same functions compute the final sum in a different
//! order and differ from Java in the last bit, so the shape of every expression here matters as much as the
//! constants do: `one-((x*c)/(c-2.0)-x)` is not `1.0 + x*c/(2.0-c)`.
//!
//! fdlibm raises the inexact and divide-by-zero flags on purpose in places (`huge+x>one`, `-two54/zero`); those
//! expressions are kept because their value is what the result depends on, not for the flags, which Rust ignores.

#![allow(
    clippy::approx_constant,
    clippy::eq_op,
    clippy::excessive_precision,
    clippy::manual_range_contains
)]

use super::util::{fabs, hi, lo, scalbn, with_hi, with_lo};

const HUGE: f64 = 1.0e+300;
const TINY: f64 = 1.0e-300;
const TWO54: f64 = 1.80143985094819840000e+16; /* 0x43500000, 0x00000000 */
const TWOM1000: f64 = 9.33263618503218878990e-302; /* 0x01700000, 0x00000000 */

const HALF: [f64; 2] = [0.5, -0.5];
const LN2_HI_PAIR: [f64; 2] = [6.93147180369123816490e-01, -6.93147180369123816490e-01];
const LN2_LO_PAIR: [f64; 2] = [1.90821492927058770002e-10, -1.90821492927058770002e-10];
const LN2_HI: f64 = 6.93147180369123816490e-01; /* 0x3fe62e42, 0xfee00000 */
const LN2_LO: f64 = 1.90821492927058770002e-10; /* 0x3dea39ef, 0x35793c76 */
const INVLN2: f64 = 1.44269504088896338700e+00; /* 0x3ff71547, 0x652b82fe */

const O_THRESHOLD: f64 = 7.09782712893383973096e+02; /* 0x40862E42, 0xFEFA39EF */
const U_THRESHOLD: f64 = -7.45133219101941108420e+02; /* 0xc0874910, 0xD52D3051 */

/* exp's rational approximation of r = x*(exp(x)+1)/(exp(x)-1) */
const P1: f64 = 1.66666666666666019037e-01; /* 0x3FC55555, 0x5555553E */
const P2: f64 = -2.77777777770155933842e-03; /* 0xBF66C16C, 0x16BEBD93 */
const P3: f64 = 6.61375632143793436117e-05; /* 0x3F11566A, 0xAF25DE2C */
const P4: f64 = -1.65339022054652515390e-06; /* 0xBEBBBD41, 0xC5D26BF1 */
const P5: f64 = 4.13813679705723846039e-08; /* 0x3E663769, 0x72BEA4D0 */

/// `StrictMath.exp(double)`, fdlibm `e_exp.c`.
pub fn exp(x: f64) -> f64 {
    let mut x = x;
    let xsb = (hi(x) >> 31) as usize; /* sign bit of x */
    let hx = hi(x) & 0x7fff_ffff; /* high word of |x| */
    let mut k: i32 = 0;
    let mut hi_part = 0.0;
    let mut lo_part = 0.0;

    /* filter out non-finite argument */
    if hx >= 0x4086_2e42 {
        /* if |x| >= 709.78... */
        if hx >= 0x7ff0_0000 {
            if ((hx & 0xf_ffff) | lo(x)) != 0 {
                return x + x; /* NaN */
            }
            return if xsb == 0 { x } else { 0.0 }; /* exp(+-inf) = {inf, 0} */
        }
        if x > O_THRESHOLD {
            return HUGE * HUGE; /* overflow */
        }
        if x < U_THRESHOLD {
            return TWOM1000 * TWOM1000; /* underflow */
        }
    }

    /* argument reduction */
    if hx > 0x3fd6_2e42 {
        /* if |x| > 0.5 ln2 */
        if hx < 0x3ff0_a2b2 {
            /* and |x| < 1.5 ln2 */
            hi_part = x - LN2_HI_PAIR[xsb];
            lo_part = LN2_LO_PAIR[xsb];
            k = 1 - xsb as i32 - xsb as i32;
        } else {
            k = (INVLN2 * x + HALF[xsb]) as i32;
            let t = f64::from(k);
            hi_part = x - t * LN2_HI_PAIR[0]; /* t*ln2HI is exact here */
            lo_part = t * LN2_LO_PAIR[0];
        }
        x = hi_part - lo_part;
    } else if hx < 0x3e30_0000 {
        /* when |x| < 2**-28 */
        if HUGE + x > 1.0 {
            return 1.0 + x; /* trigger inexact */
        }
    }

    /* x is now in primary range */
    let t = x * x;
    let c = x - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
    if k == 0 {
        return 1.0 - ((x * c) / (c - 2.0) - x);
    }
    let y = 1.0 - ((lo_part - (x * c) / (2.0 - c)) - hi_part);
    if k >= -1021 {
        add_to_exponent(y, k)
    } else {
        add_to_exponent(y, k + 1000) * TWOM1000
    }
}

/// fdlibm's `__HI(y) += k << 20`: scale `y` by `2^k` by adding to its exponent field.
fn add_to_exponent(y: f64, k: i32) -> f64 {
    with_hi(y, (hi(y) as i32).wrapping_add(k << 20) as u32)
}

/* expm1's scaled coefficients */
const Q1: f64 = -3.33333333333331316428e-02; /* BFA11111 111110F4 */
const Q2: f64 = 1.58730158725481460165e-03; /* 3F5A01A0 19FE5585 */
const Q3: f64 = -7.93650757867487942473e-05; /* BF14CE19 9EAADBB7 */
const Q4: f64 = 4.00821782732936239552e-06; /* 3ED0CFCA 86E65239 */
const Q5: f64 = -2.01099218183624371326e-07; /* BE8AFDB7 6E09C32D */

/// `StrictMath.expm1(double)`, fdlibm `s_expm1.c`. `sinh`, `cosh` and `tanh` are built on it.
pub fn expm1(x: f64) -> f64 {
    let mut x = x;
    let xsb = hi(x) & 0x8000_0000; /* sign bit of x */
    let hx = hi(x) & 0x7fff_ffff; /* high word of |x| */
    let mut k: i32 = 0;
    let mut c = 0.0;

    /* filter out huge and non-finite argument */
    if hx >= 0x4043_687a {
        /* if |x| >= 56*ln2 */
        if hx >= 0x4086_2e42 {
            /* if |x| >= 709.78... */
            if hx >= 0x7ff0_0000 {
                if ((hx & 0xf_ffff) | lo(x)) != 0 {
                    return x + x; /* NaN */
                }
                return if xsb == 0 { x } else { -1.0 }; /* exp(+-inf)-1 = {inf, -1} */
            }
            if x > O_THRESHOLD {
                return HUGE * HUGE; /* overflow */
            }
        }
        if xsb != 0 {
            /* x < -56*ln2, return -1 with inexact */
            if x + TINY < 0.0 {
                return TINY - 1.0;
            }
        }
    }

    /* argument reduction */
    if hx > 0x3fd6_2e42 {
        /* if |x| > 0.5 ln2 */
        let hi_part;
        let lo_part;
        if hx < 0x3ff0_a2b2 {
            /* and |x| < 1.5 ln2 */
            if xsb == 0 {
                hi_part = x - LN2_HI;
                lo_part = LN2_LO;
                k = 1;
            } else {
                hi_part = x + LN2_HI;
                lo_part = -LN2_LO;
                k = -1;
            }
        } else {
            k = (INVLN2 * x + if xsb == 0 { 0.5 } else { -0.5 }) as i32;
            let t = f64::from(k);
            hi_part = x - t * LN2_HI; /* t*ln2_hi is exact here */
            lo_part = t * LN2_LO;
        }
        x = hi_part - lo_part;
        c = (hi_part - x) - lo_part;
    } else if hx < 0x3c90_0000 {
        /* when |x| < 2**-54, return x */
        let t = HUGE + x; /* return x with inexact flags when x != 0 */
        return x - (t - (HUGE + x));
    }

    /* x is now in primary range */
    let hfx = 0.5 * x;
    let hxs = x * hfx;
    let r1 = 1.0 + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
    let t = 3.0 - r1 * hfx;
    let mut e = hxs * ((r1 - t) / (6.0 - x * t));
    if k == 0 {
        return x - (x * e - hxs); /* c is 0 */
    }
    e = x * (e - c) - c;
    e -= hxs;
    if k == -1 {
        return 0.5 * (x - e) - 0.5;
    }
    if k == 1 {
        if x < -0.25 {
            return -2.0 * (e - (x + 0.5));
        }
        return 1.0 + 2.0 * (x - e);
    }
    if k <= -2 || k > 56 {
        /* suffice to return exp(x)-1 */
        let mut y = 1.0 - (e - x);
        if k == 1024 {
            y = y * 2.0 * f64::from_bits(0x7fe0_0000_0000_0000);
        } else {
            y = add_to_exponent(y, k);
        }
        return y - 1.0;
    }
    if k < 20 {
        let t = with_hi(1.0, (0x3ff0_0000 - (0x20_0000 >> k)) as u32); /* t = 1 - 2^-k */
        let y = t - (e - x);
        add_to_exponent(y, k)
    } else {
        let t = with_hi(1.0, ((0x3ff - k) << 20) as u32); /* 2^-k */
        let y = x - (e + t) + 1.0;
        add_to_exponent(y, k)
    }
}

/* log's polynomial for R(z), z = s*s, s = f/(2+f) */
const LG1: f64 = 6.666666666666735130e-01; /* 3FE55555 55555593 */
const LG2: f64 = 3.999999999940941908e-01; /* 3FD99999 9997FA04 */
const LG3: f64 = 2.857142874366239149e-01; /* 3FD24924 94229359 */
const LG4: f64 = 2.222219843214978396e-01; /* 3FCC71C5 1D8E78AF */
const LG5: f64 = 1.818357216161805012e-01; /* 3FC74664 96CB03DE */
const LG6: f64 = 1.531383769920937332e-01; /* 3FC39A09 D078C69F */
const LG7: f64 = 1.479819860511658591e-01; /* 3FC2F112 DF3E5244 */

/// `StrictMath.log(double)`, fdlibm `e_log.c`.
pub fn log(x: f64) -> f64 {
    let mut x = x;
    let mut hx = hi(x) as i32;
    let lx = lo(x);
    let mut k: i32 = 0;

    if hx < 0x0010_0000 {
        /* x < 2**-1022 */
        if ((hx & 0x7fff_ffff) as u32 | lx) == 0 {
            return -TWO54 / 0.0; /* log(+-0) = -inf */
        }
        if hx < 0 {
            return (x - x) / 0.0; /* log(-#) = NaN */
        }
        k -= 54;
        x *= TWO54; /* subnormal number, scale up x */
        hx = hi(x) as i32;
    }
    if hx >= 0x7ff0_0000 {
        return x + x;
    }
    k += (hx >> 20) - 1023;
    hx &= 0x000f_ffff;
    let i = (hx + 0x9_5f64) & 0x10_0000;
    x = with_hi(x, (hx | (i ^ 0x3ff0_0000)) as u32); /* normalize x or x/2 */
    k += i >> 20;
    let f = x - 1.0;
    let dk = f64::from(k);

    if (0x000f_ffff & (2 + hx)) < 3 {
        /* |f| < 2**-20 */
        if f == 0.0 {
            if k == 0 {
                return 0.0;
            }
            return dk * LN2_HI + dk * LN2_LO;
        }
        let r = f * f * (0.5 - 0.33333333333333333 * f);
        if k == 0 {
            return f - r;
        }
        return dk * LN2_HI - ((r - dk * LN2_LO) - f);
    }
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    let r = t2 + t1;
    if ((hx - 0x6_147a) | (0x6_b851 - hx)) > 0 {
        let hfsq = 0.5 * f * f;
        if k == 0 {
            f - (hfsq - s * (hfsq + r))
        } else {
            dk * LN2_HI - ((hfsq - (s * (hfsq + r) + dk * LN2_LO)) - f)
        }
    } else if k == 0 {
        f - s * (f - r)
    } else {
        dk * LN2_HI - ((s * (f - r) - dk * LN2_LO) - f)
    }
}

const IVLN10: f64 = 4.34294481903251816668e-01; /* 0x3FDBCB7B, 0x1526E50E */
const LOG10_2HI: f64 = 3.01029995663611771306e-01; /* 0x3FD34413, 0x509F6000 */
const LOG10_2LO: f64 = 3.69423907715893078616e-13; /* 0x3D59FEF3, 0x11F12B36 */

/// `StrictMath.log10(double)`, fdlibm `e_log10.c`, which is `log` scaled.
pub fn log10(x: f64) -> f64 {
    let mut x = x;
    let mut hx = hi(x) as i32;
    let lx = lo(x);
    let mut k: i32 = 0;

    if hx < 0x0010_0000 {
        /* x < 2**-1022 */
        if ((hx & 0x7fff_ffff) as u32 | lx) == 0 {
            return -TWO54 / 0.0; /* log(+-0) = -inf */
        }
        if hx < 0 {
            return (x - x) / 0.0; /* log(-#) = NaN */
        }
        k -= 54;
        x *= TWO54; /* subnormal number, scale up x */
        hx = hi(x) as i32;
    }
    if hx >= 0x7ff0_0000 {
        return x + x;
    }
    k += (hx >> 20) - 1023;
    let i = ((k as u32) & 0x8000_0000) >> 31;
    hx = (hx & 0x000f_ffff) | ((0x3ff - i as i32) << 20);
    let y = f64::from(k + i as i32);
    x = with_hi(x, hx as u32);
    let z = y * LOG10_2LO + IVLN10 * log(x);
    z + y * LOG10_2HI
}

const BP: [f64; 2] = [1.0, 1.5];
const DP_H: [f64; 2] = [0.0, 5.84962487220764160156e-01]; /* 0x3FE2B803, 0x40000000 */
const DP_L: [f64; 2] = [0.0, 1.35003920212974897128e-08]; /* 0x3E4CFDEB, 0x43CFD006 */
const TWO53: f64 = 9007199254740992.0; /* 0x43400000, 0x00000000 */
/* poly coefficients for (3/2)*(log(x)-2s-2/3*s**3 */
const L1: f64 = 5.99999999999994648725e-01; /* 0x3FE33333, 0x33333303 */
const L2: f64 = 4.28571428578550184252e-01; /* 0x3FDB6DB6, 0xDB6FABFF */
const L3: f64 = 3.33333329818377432918e-01; /* 0x3FD55555, 0x518F264D */
const L4: f64 = 2.72728123808534006489e-01; /* 0x3FD17460, 0xA91D4101 */
const L5: f64 = 2.30660745775561754067e-01; /* 0x3FCD864A, 0x93C9DB65 */
const L6: f64 = 2.06975017800338417784e-01; /* 0x3FCA7E28, 0x4A454EEF */
const LG2_POW: f64 = 6.93147180559945286227e-01; /* 0x3FE62E42, 0xFEFA39EF */
const LG2_H: f64 = 6.93147182464599609375e-01; /* 0x3FE62E43, 0x00000000 */
const LG2_L: f64 = -1.90465429995776804525e-09; /* 0xBE205C61, 0x0CA86C39 */
const OVT: f64 = 8.0085662595372944372e-017; /* -(1024-log2(ovfl+.5ulp)) */
const CP: f64 = 9.61796693925975554329e-01; /* 0x3FEEC709, 0xDC3A03FD =2/(3ln2) */
const CP_H: f64 = 9.61796700954437255859e-01; /* 0x3FEEC709, 0xE0000000 =(float)cp */
const CP_L: f64 = -7.02846165095275826516e-09; /* 0xBE3E2FE0, 0x145B01F5 =tail of cp_h */
const IVLN2: f64 = 1.44269504088896338700e+00; /* 0x3FF71547, 0x652B82FE =1/ln2 */
const IVLN2_H: f64 = 1.44269502162933349609e+00; /* 0x3FF71547, 0x60000000 =24b 1/ln2 */
const IVLN2_L: f64 = 1.92596299112661746887e-08; /* 0x3E54AE0B, 0xF85DDF44 =1/ln2 tail */

/// `StrictMath.pow(double, double)`, fdlibm `e_pow.c`.
///
/// fdlibm returns NaN for `pow(1.0, NaN)`, where C99 and `msun` return 1.0. Java's specification keeps fdlibm's
/// answer ("if the second argument is NaN, then the result is NaN"), so this does too.
pub fn pow(x: f64, y: f64) -> f64 {
    let hx = hi(x) as i32;
    let lx = lo(x);
    let hy = hi(y) as i32;
    let ly = lo(y);
    let mut ix = hx & 0x7fff_ffff;
    let iy = hy & 0x7fff_ffff;

    /* y == zero: x**0 = 1 */
    if (iy as u32 | ly) == 0 {
        return 1.0;
    }

    /* +-NaN return x+y */
    if ix > 0x7ff0_0000 || (ix == 0x7ff0_0000 && lx != 0) || iy > 0x7ff0_0000 || (iy == 0x7ff0_0000 && ly != 0) {
        return x + y;
    }

    /* determine if y is an odd int when x < 0
     * yisint = 0 ... y is not an integer
     * yisint = 1 ... y is an odd int
     * yisint = 2 ... y is an even int
     */
    let mut yisint = 0;
    if hx < 0 {
        if iy >= 0x4340_0000 {
            yisint = 2; /* even integer y */
        } else if iy >= 0x3ff0_0000 {
            let k = (iy >> 20) - 0x3ff; /* exponent */
            if k > 20 {
                let j = ly >> (52 - k);
                if (j << (52 - k)) == ly {
                    yisint = 2 - (j & 1) as i32;
                }
            } else if ly == 0 {
                let j = iy >> (20 - k);
                if (j << (20 - k)) == iy {
                    yisint = 2 - (j & 1);
                }
            }
        }
    }

    /* special value of y */
    if ly == 0 {
        if iy == 0x7ff0_0000 {
            /* y is +-inf */
            if ((ix - 0x3ff0_0000) | lx as i32) == 0 {
                /* Java parts from fdlibm here: fdlibm says (+-1)**+-inf is 1, and Java's specification says
                 * "if the absolute value of the first argument equals 1 and the second argument is infinite,
                 * then the result is NaN". */
                return (x - x) / (x - x);
            } else if ix >= 0x3ff0_0000 {
                /* (|x|>1)**+-inf = inf, 0 */
                return if hy >= 0 { y } else { 0.0 };
            } else {
                /* (|x|<1)**+-inf = 0, inf */
                return if hy >= 0 { 0.0 } else { -y };
            }
        }
        if iy == 0x3ff0_0000 {
            /* y is +-1 */
            return if hy >= 0 { x } else { 1.0 / x };
        }
        if hy == 0x4000_0000 {
            return x * x; /* y is 2 */
        }
        if hy == 0x3fe0_0000 {
            /* y is 0.5 */
            if hx >= 0 {
                return x.sqrt(); /* x >= +0 */
            }
        }
    }

    let mut ax = fabs(x);
    /* special value of x */
    if lx == 0 && (ix == 0x7ff0_0000 || ix == 0 || ix == 0x3ff0_0000) {
        /* x is +-0, +-inf, +-1 */
        let mut z = ax;
        if hy < 0 {
            z = 1.0 / z; /* z = (1/|x|) */
        }
        if hx < 0 {
            if ((ix - 0x3ff0_0000) | yisint) == 0 {
                z = (z - z) / (z - z); /* (-1)**non-int is NaN */
            } else if yisint == 1 {
                z = -z; /* (x<0)**odd = -(|x|**odd) */
            }
        }
        return z;
    }

    /* (x<0)**(non-int) is NaN */
    let mut s = 1.0; /* sign of result */
    if hx < 0 {
        if yisint == 0 {
            return (x - x) / (x - x);
        }
        if yisint == 1 {
            s = -1.0; /* (x<0)**(odd int) */
        }
    }

    let (t1, t2) = if iy > 0x41e0_0000 {
        /* |y| > 2**31 */
        if iy > 0x43f0_0000 {
            /* if |y| > 2**64, must o/uflow */
            if ix <= 0x3fef_ffff {
                return if hy < 0 { HUGE * HUGE } else { TINY * TINY };
            }
            if ix >= 0x3ff0_0000 {
                return if hy > 0 { HUGE * HUGE } else { TINY * TINY };
            }
        }
        /* over/underflow if x is not close to one */
        if ix < 0x3fef_ffff {
            return if hy < 0 { s * HUGE * HUGE } else { s * TINY * TINY };
        }
        if ix > 0x3ff0_0000 {
            return if hy > 0 { s * HUGE * HUGE } else { s * TINY * TINY };
        }
        /* now |1-x| is TINY <= 2**-20, suffice to compute log(x) by x-x^2/2+x^3/3-x^4/4 */
        let t = ax - 1.0; /* t has 20 trailing zeros */
        let w = (t * t) * (0.5 - t * (0.3333333333333333333333 - t * 0.25));
        let u = IVLN2_H * t; /* ivln2_h has 21 sig. bits */
        let v = t * IVLN2_L - w * IVLN2;
        let t1 = with_lo(u + v, 0);
        (t1, v - (t1 - u))
    } else {
        let mut n = 0;
        if ix < 0x0010_0000 {
            /* take care of subnormal number */
            ax *= TWO53;
            n -= 53;
            ix = hi(ax) as i32;
        }
        n += (ix >> 20) - 0x3ff;
        let j = ix & 0x000f_ffff;
        /* determine interval */
        ix = j | 0x3ff0_0000; /* normalize ix */
        let k;
        if j <= 0x3_988e {
            k = 0; /* |x| < sqrt(3/2) */
        } else if j < 0xb_b67a {
            k = 1; /* |x| < sqrt(3) */
        } else {
            k = 0;
            n += 1;
            ix -= 0x0010_0000;
        }
        ax = with_hi(ax, ix as u32);

        /* compute ss = s_h+s_l = (x-1)/(x+1) or (x-1.5)/(x+1.5) */
        let u = ax - BP[k]; /* bp[0]=1.0, bp[1]=1.5 */
        let v = 1.0 / (ax + BP[k]);
        let ss = u * v;
        let s_h = with_lo(ss, 0);
        /* t_h = ax + bp[k] High */
        let t_h = f64::from_bits(u64::from(((ix as u32 >> 1) | 0x2000_0000) + 0x0008_0000 + ((k as u32) << 18)) << 32);
        let t_l = ax - (t_h - BP[k]);
        let s_l = v * ((u - s_h * t_h) - s_h * t_l);
        /* compute log(ax) */
        let s2 = ss * ss;
        let mut r = s2 * s2 * (L1 + s2 * (L2 + s2 * (L3 + s2 * (L4 + s2 * (L5 + s2 * L6)))));
        r += s_l * (s_h + ss);
        let s2 = s_h * s_h;
        let t_h = with_lo(3.0 + s2 + r, 0);
        let t_l = r - ((t_h - 3.0) - s2);
        /* u+v = ss*(1+...) */
        let u = s_h * t_h;
        let v = s_l * t_h + t_l * ss;
        /* 2/(3log2)*(ss+...) */
        let p_h = with_lo(u + v, 0);
        let p_l = v - (p_h - u);
        let z_h = CP_H * p_h; /* cp_h+cp_l = 2/(3*log2) */
        let z_l = CP_L * p_h + p_l * CP + DP_L[k];
        /* log2(ax) = (ss+..)*2/(3*log2) = n + dp_h + z_h + z_l */
        let t = f64::from(n);
        let t1 = with_lo(((z_h + z_l) + DP_H[k]) + t, 0);
        (t1, z_l - (((t1 - t) - DP_H[k]) - z_h))
    };

    /* split up y into y1+y2 and compute (y1+y2)*(t1+t2) */
    let y1 = with_lo(y, 0);
    let p_l = (y - y1) * t1 + y * t2;
    let mut p_h = y1 * t1;
    let z = p_l + p_h;
    let mut j = hi(z) as i32;
    let i = lo(z) as i32;
    if j >= 0x4090_0000 {
        /* z >= 1024 */
        if ((j - 0x4090_0000) | i) != 0 {
            return s * HUGE * HUGE; /* overflow */
        }
        if p_l + OVT > z - p_h {
            return s * HUGE * HUGE; /* overflow */
        }
    } else if (j & 0x7fff_ffff) >= 0x4090_cc00 {
        /* z <= -1075 */
        if ((j as u32).wrapping_sub(0xc090_cc00) | i as u32) != 0 {
            return s * TINY * TINY; /* underflow */
        }
        if p_l <= z - p_h {
            return s * TINY * TINY; /* underflow */
        }
    }

    /* compute 2**(p_h+p_l) */
    let i = j & 0x7fff_ffff;
    let mut k = (i >> 20) - 0x3ff;
    let mut n = 0;
    if i > 0x3fe0_0000 {
        /* if |z| > 0.5, set n = [z+0.5] */
        n = j + (0x0010_0000 >> (k + 1));
        k = ((n & 0x7fff_ffff) >> 20) - 0x3ff; /* new k for n */
        let t = f64::from_bits(u64::from((n & !(0x000f_ffff >> k)) as u32) << 32);
        n = ((n & 0x000f_ffff) | 0x0010_0000) >> (20 - k);
        if j < 0 {
            n = -n;
        }
        p_h -= t;
    }
    let t = with_lo(p_l + p_h, 0);
    let u = t * LG2_H;
    let v = (p_l - (t - p_h)) * LG2_POW + t * LG2_L;
    let mut z = u + v;
    let w = v - (z - u);
    let t = z * z;
    let t1 = z - t * (P1 + t * (P2 + t * (P3 + t * (P4 + t * P5))));
    let r = (z * t1) / (t1 - 2.0) - (w + z * w);
    z = 1.0 - (r - z);
    j = hi(z) as i32;
    j += n << 20;
    if (j >> 20) <= 0 {
        z = scalbn(z, n); /* subnormal output */
    } else {
        z = with_hi(z, j as u32);
    }
    s * z
}
