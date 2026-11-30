//! fdlibm's inverse trigonometric functions.
//!
//! These follow fdlibm 5.3's `e_asin.c`, `e_acos.c`, `s_atan.c` and `e_atan2.c`, which is what Java specifies for
//! `StrictMath`. Later `msun` rewrites of the same functions regroup the final sums (`2*(pio2_hi-(s+w))` where
//! fdlibm has `pi-2.0*(s+w)`, `+-pi/2` where fdlibm goes on through its `atan2` tail even for `|y/x| > 2^60`) and
//! part from Java in the last bit, so the shape of every expression here matters as much as the constants do.
//!
//! `asin` and `acos` share one rational approximation of `(asin(x)-x)/x^3`; fdlibm carries the same coefficients
//! in both of its files, and the single `comp_r` below is its `p/q` with every association kept.

#![allow(clippy::approx_constant, clippy::eq_op, clippy::excessive_precision)]

use super::util::{fabs, hi, lo, with_lo};

const HUGE: f64 = 1.0e+300;
const TINY: f64 = 1.0e-300;

const PIO2_HI: f64 = 1.57079632679489655800e+00; /* 0x3FF921FB, 0x54442D18 */
const PIO2_LO: f64 = 6.12323399573676603587e-17; /* 0x3C91A626, 0x33145C07 */
const PIO4_HI: f64 = 7.85398163397448278999e-01; /* 0x3FE921FB, 0x54442D18 */
const PI: f64 = 3.14159265358979311600e+00; /* 0x400921FB, 0x54442D18 */

/* coefficient for R(x^2) */
const PS0: f64 = 1.66666666666666657415e-01; /* 0x3FC55555, 0x55555555 */
const PS1: f64 = -3.25565818622400915405e-01; /* 0xBFD4D612, 0x03EB6F7D */
const PS2: f64 = 2.01212532134862925881e-01; /* 0x3FC9C155, 0x0E884455 */
const PS3: f64 = -4.00555345006794114027e-02; /* 0xBFA48228, 0xB5688F3B */
const PS4: f64 = 7.91534994289814532176e-04; /* 0x3F49EFE0, 0x7501B288 */
const PS5: f64 = 3.47933107596021167570e-05; /* 0x3F023DE1, 0x0DFDF709 */
const QS1: f64 = -2.40339491173441421878e+00; /* 0xC0033A27, 0x1C8A2D4B */
const QS2: f64 = 2.02094576023350569471e+00; /* 0x40002AE5, 0x9C598AC8 */
const QS3: f64 = -6.88283971605453293030e-01; /* 0xBFE6066C, 0x1B8D0159 */
const QS4: f64 = 7.70381505559019352791e-02; /* 0x3FB3B8C5, 0xB12E9282 */

/// fdlibm's `p/q`, the rational approximation of `(asin(x)-x)/x^3` that `e_asin.c` and `e_acos.c` both carry.
fn comp_r(z: f64) -> f64 {
    let p = z * (PS0 + z * (PS1 + z * (PS2 + z * (PS3 + z * (PS4 + z * PS5)))));
    let q = 1.0 + z * (QS1 + z * (QS2 + z * (QS3 + z * QS4)));
    p / q
}

/// `StrictMath.asin(double)`, fdlibm `e_asin.c`.
pub fn asin(x: f64) -> f64 {
    let hx = hi(x) as i32;
    let ix = (hx & 0x7fff_ffff) as u32;
    if ix >= 0x3ff0_0000 {
        /* |x|>= 1 */
        if ((ix - 0x3ff0_0000) | lo(x)) == 0 {
            /* asin(1)=+-pi/2 with inexact */
            return x * PIO2_HI + x * PIO2_LO;
        }
        return (x - x) / (x - x); /* asin(|x|>1) is NaN */
    }
    if ix < 0x3fe0_0000 {
        /* |x|<0.5 */
        let mut t = 0.0;
        if ix < 0x3e40_0000 {
            /* if |x| < 2**-27 */
            if HUGE + x > 1.0 {
                return x; /* return x with inexact if x!=0 */
            }
        } else {
            t = x * x;
        }
        let w = comp_r(t);
        return x + x * w;
    }
    /* 1> |x|>= 0.5 */
    let v = 1.0 - fabs(x);
    let t = v * 0.5;
    let s = t.sqrt();
    let t = if ix >= 0x3fef_3333 {
        /* if |x| > 0.975 */
        let w = comp_r(t);
        PIO2_HI - (2.0 * (s + s * w) - PIO2_LO)
    } else {
        let w = with_lo(s, 0);
        let c = (t - w * w) / (s + w);
        let r = comp_r(t);
        let p = 2.0 * s * r - (PIO2_LO - 2.0 * c);
        let q = PIO4_HI - 2.0 * w;
        PIO4_HI - (p - q)
    };
    if hx > 0 { t } else { -t }
}

/// `StrictMath.acos(double)`, fdlibm `e_acos.c`.
pub fn acos(x: f64) -> f64 {
    let hx = hi(x) as i32;
    let ix = (hx & 0x7fff_ffff) as u32;
    if ix >= 0x3ff0_0000 {
        /* |x| >= 1 */
        if ((ix - 0x3ff0_0000) | lo(x)) == 0 {
            /* |x|==1 */
            if hx > 0 {
                return 0.0; /* acos(1) = 0 */
            }
            return PI + 2.0 * PIO2_LO; /* acos(-1)= pi */
        }
        return (x - x) / (x - x); /* acos(|x|>1) is NaN */
    }
    if ix < 0x3fe0_0000 {
        /* |x| < 0.5 */
        if ix <= 0x3c60_0000 {
            return PIO2_HI + PIO2_LO; /* if|x|<2**-57 */
        }
        let z = x * x;
        let r = comp_r(z);
        return PIO2_HI - (x - (PIO2_LO - x * r));
    }
    if hx < 0 {
        /* x < -0.5 */
        let z = (1.0 + x) * 0.5;
        let s = z.sqrt();
        let r = comp_r(z);
        let w = r * s - PIO2_LO;
        return PI - 2.0 * (s + w);
    }
    /* x > 0.5 */
    let z = (1.0 - x) * 0.5;
    let s = z.sqrt();
    let df = with_lo(s, 0);
    let c = (z - df * df) / (s + df);
    let r = comp_r(z);
    let w = r * s + c;
    2.0 * (df + w)
}

const ATANHI: [f64; 4] = [
    4.63647609000806093515e-01, /* atan(0.5)hi 0x3FDDAC67, 0x0561BB4F */
    7.85398163397448278999e-01, /* atan(1.0)hi 0x3FE921FB, 0x54442D18 */
    9.82793723247329054082e-01, /* atan(1.5)hi 0x3FEF730B, 0xD281F69B */
    1.57079632679489655800e+00, /* atan(inf)hi 0x3FF921FB, 0x54442D18 */
];

const ATANLO: [f64; 4] = [
    2.26987774529616870924e-17, /* atan(0.5)lo 0x3C7A2B7F, 0x222F65E2 */
    3.06161699786838301793e-17, /* atan(1.0)lo 0x3C81A626, 0x33145C07 */
    1.39033110312309984516e-17, /* atan(1.5)lo 0x3C700788, 0x7AF0CBBD */
    6.12323399573676603587e-17, /* atan(inf)lo 0x3C91A626, 0x33145C07 */
];

const AT: [f64; 11] = [
    3.33333333333329318027e-01,  /* 0x3FD55555, 0x5555550D */
    -1.99999999998764832476e-01, /* 0xBFC99999, 0x9998EBC4 */
    1.42857142725034663711e-01,  /* 0x3FC24924, 0x920083FF */
    -1.11111104054623557880e-01, /* 0xBFBC71C6, 0xFE231671 */
    9.09088713343650656196e-02,  /* 0x3FB745CD, 0xC54C206E */
    -7.69187620504482999495e-02, /* 0xBFB3B0F2, 0xAF749A6D */
    6.66107313738753120669e-02,  /* 0x3FB10D66, 0xA0D03D51 */
    -5.83357013379057348645e-02, /* 0xBFADDE2D, 0x52DEFD9A */
    4.97687799461593236017e-02,  /* 0x3FA97B4B, 0x24760DEB */
    -3.65315727442169155270e-02, /* 0xBFA2B444, 0x2C6A6C2F */
    1.62858201153657823623e-02,  /* 0x3F90AD3A, 0xE322DA11 */
];

/// `StrictMath.atan(double)`, fdlibm `s_atan.c`.
pub fn atan(x: f64) -> f64 {
    let mut x = x;
    let hx = hi(x) as i32;
    let ix = (hx & 0x7fff_ffff) as u32;
    let id;
    if ix >= 0x4410_0000 {
        /* if |x| >= 2^66 */
        if ix > 0x7ff0_0000 || (ix == 0x7ff0_0000 && lo(x) != 0) {
            return x + x; /* NaN */
        }
        if hx > 0 {
            return ATANHI[3] + ATANLO[3];
        }
        return -ATANHI[3] - ATANLO[3];
    }
    if ix < 0x3fdc_0000 {
        /* |x| < 0.4375 */
        if ix < 0x3e20_0000 {
            /* |x| < 2^-29 */
            if HUGE + x > 1.0 {
                return x; /* raise inexact */
            }
        }
        id = -1;
    } else {
        x = fabs(x);
        if ix < 0x3ff3_0000 {
            /* |x| < 1.1875 */
            if ix < 0x3fe6_0000 {
                /* 7/16 <=|x|<11/16 */
                id = 0;
                x = (2.0 * x - 1.0) / (2.0 + x);
            } else {
                /* 11/16<=|x|< 19/16 */
                id = 1;
                x = (x - 1.0) / (x + 1.0);
            }
        } else if ix < 0x4003_8000 {
            /* |x| < 2.4375 */
            id = 2;
            x = (x - 1.5) / (1.0 + 1.5 * x);
        } else {
            /* 2.4375 <= |x| < 2^66 */
            id = 3;
            x = -1.0 / x;
        }
    }
    /* end of argument reduction */
    let z = x * x;
    let w = z * z;
    /* break sum from i=0 to 10 aT[i]z**(i+1) into odd and even poly */
    let s1 = z * (AT[0] + w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
    let s2 = w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
    if id < 0 {
        return x - x * (s1 + s2);
    }
    let id = id as usize;
    let z = ATANHI[id] - ((x * (s1 + s2) - ATANLO[id]) - x);
    if hx < 0 { -z } else { z }
}

const PI_O_4: f64 = 7.8539816339744827900e-01; /* 0x3FE921FB, 0x54442D18 */
const PI_O_2: f64 = 1.5707963267948965580e+00; /* 0x3FF921FB, 0x54442D18 */
const PI_LO: f64 = 1.2246467991473531772e-16; /* 0x3CA1A626, 0x33145C07 */

/// `StrictMath.atan2(double, double)`, fdlibm `e_atan2.c`.
pub fn atan2(y: f64, x: f64) -> f64 {
    let hx = hi(x) as i32;
    let ix = (hx & 0x7fff_ffff) as u32;
    let lx = lo(x);
    let hy = hi(y) as i32;
    let iy = (hy & 0x7fff_ffff) as u32;
    let ly = lo(y);
    if x.is_nan() || y.is_nan() {
        /* x or y is NaN */
        return x + y;
    }
    if hx == 0x3ff0_0000 && lx == 0 {
        return atan(y); /* x=1.0 */
    }
    let m = ((hy >> 31) & 1) | ((hx >> 30) & 2); /* 2*sign(x)+sign(y) */

    /* when y = 0 */
    if (iy | ly) == 0 {
        return match m {
            0 | 1 => y,      /* atan(+-0,+anything)=+-0 */
            2 => PI + TINY,  /* atan(+0,-anything) = pi */
            _ => -PI - TINY, /* atan(-0,-anything) =-pi */
        };
    }
    /* when x = 0 */
    if (ix | lx) == 0 {
        return if hy < 0 { -PI_O_2 - TINY } else { PI_O_2 + TINY };
    }
    /* when x is INF */
    if ix == 0x7ff0_0000 {
        if iy == 0x7ff0_0000 {
            return match m {
                0 => PI_O_4 + TINY,        /* atan(+INF,+INF) */
                1 => -PI_O_4 - TINY,       /* atan(-INF,+INF) */
                2 => 3.0 * PI_O_4 + TINY,  /* atan(+INF,-INF) */
                _ => -3.0 * PI_O_4 - TINY, /* atan(-INF,-INF) */
            };
        }
        return match m {
            0 => 0.0,        /* atan(+...,+INF) */
            1 => -0.0,       /* atan(-...,+INF) */
            2 => PI + TINY,  /* atan(+...,-INF) */
            _ => -PI - TINY, /* atan(-...,-INF) */
        };
    }
    /* when y is INF */
    if iy == 0x7ff0_0000 {
        return if hy < 0 { -PI_O_2 - TINY } else { PI_O_2 + TINY };
    }

    /* compute y/x */
    let k = (iy as i32 - ix as i32) >> 20;
    let z = if k > 60 {
        PI_O_2 + 0.5 * PI_LO /* |y/x| >  2**60 */
    } else if hx < 0 && k < -60 {
        0.0 /* |y|/x < -2**60 */
    } else {
        atan(fabs(y / x)) /* safe to do y/x */
    };
    match m {
        0 => z,                /* atan(+,+) */
        1 => -z,               /* atan(-,+) */
        2 => PI - (z - PI_LO), /* atan(+,-) */
        _ => (z - PI_LO) - PI, /* atan(-,-) */
    }
}
