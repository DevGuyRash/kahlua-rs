//! fdlibm's argument reduction: `x = n*pi/2 + y` with `|y| <= pi/4`.
//!
//! This follows fdlibm 5.3's `e_rem_pio2.c` and the multi-precision kernel `k_rem_pio2.c` it hands the huge
//! arguments to, which is what Java specifies for `StrictMath`. The later `msun` rewrite reduces the medium range
//! differently (`rint` in place of the `npio2_hw` table, a recomputed cascade) and parts from Java in the last
//! bit, so the shape of every expression here matters as much as the constants do.
//!
//! The 2/pi table is what makes `sin(1e300)` mean anything: an argument that large needs hundreds of bits of 2/pi
//! before the remainder has 53 good ones left, so it is carried here in full, 396 hex digits of it.
//!
//! The kernel keeps fdlibm's own fixed scratch arrays. fdlibm's analysis is what bounds them: with `jk = 4` the
//! reduction consumes the table 24 bits at a time and `jz` stays well inside 20. Rust checks the indices, so a
//! bound fdlibm got wrong would panic here rather than read past the array as the C does.

#![allow(
    clippy::approx_constant,
    clippy::eq_op,
    clippy::excessive_precision,
    clippy::needless_range_loop
)]

use super::util::{fabs, from_parts, hi, lo, scalbn};

/// Table of constants for 2/pi, 396 Hex digits (476 decimal) of 2/pi.
const TWO_OVER_PI: [u32; 66] = [
    0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C, 0x439041, 0xFE5163, 0xABDEBB, 0xC561B7,
    0x246E3A, 0x424DD2, 0xE00649, 0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129, 0xA73EE8, 0x8235F5, 0x2EBB44, 0x84E99C,
    0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C, 0x845F8B, 0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11,
    0x8B5A0A, 0x6D1F6D, 0x367ECF, 0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5, 0xF17B3D, 0x0739F7,
    0x8A5292, 0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330, 0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3, 0x91615E,
    0xE61B08, 0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA, 0x73A8C9, 0x60E27B, 0xC08C6B,
];

/// The high words of `n*pi/2` for `n` in `1..=32`: the medium-range path needs the slow cascade exactly when the
/// argument sits on one of them.
const NPIO2_HW: [u32; 32] = [
    0x3FF921FB, 0x400921FB, 0x4012D97C, 0x401921FB, 0x401F6A7A, 0x4022D97C, 0x4025FDBB, 0x402921FB, 0x402C463A,
    0x402F6A7A, 0x4031475C, 0x4032D97C, 0x40346B9C, 0x4035FDBB, 0x40378FDB, 0x403921FB, 0x403AB41B, 0x403C463A,
    0x403DD85A, 0x403F6A7A, 0x40407E4C, 0x4041475C, 0x4042106C, 0x4042D97C, 0x4043A28C, 0x40446B9C, 0x404534AC,
    0x4045FDBB, 0x4046C6CB, 0x40478FDB, 0x404858EB, 0x404921FB,
];

/*
 * invpio2:  53 bits of 2/pi
 * pio2_1:   first  33 bit of pi/2
 * pio2_1t:  pi/2 - pio2_1
 * pio2_2:   second 33 bit of pi/2
 * pio2_2t:  pi/2 - (pio2_1+pio2_2)
 * pio2_3:   third  33 bit of pi/2
 * pio2_3t:  pi/2 - (pio2_1+pio2_2+pio2_3)
 */
const INVPIO2: f64 = 6.36619772367581382433e-01; /* 0x3FE45F30, 0x6DC9C883 */
const PIO2_1: f64 = 1.57079632673412561417e+00; /* 0x3FF921FB, 0x54400000 */
const PIO2_1T: f64 = 6.07710050650619224932e-11; /* 0x3DD0B461, 0x1A626331 */
const PIO2_2: f64 = 6.07710050630396597660e-11; /* 0x3DD0B461, 0x1A600000 */
const PIO2_2T: f64 = 2.02226624879595063154e-21; /* 0x3BA3198A, 0x2E037073 */
const PIO2_3: f64 = 2.02226624871116645580e-21; /* 0x3BA3198A, 0x2E000000 */
const PIO2_3T: f64 = 8.47842766036889956997e-32; /* 0x397B839A, 0x252049C1 */

const TWO24: f64 = 1.67772160000000000000e+07; /* 0x41700000, 0x00000000 */
const TWON24: f64 = 5.96046447753906250000e-08; /* 0x3E700000, 0x00000000 */

/// fdlibm's `__ieee754_rem_pio2` (`e_rem_pio2.c`): returns `n` and writes the two-part remainder into `y`.
pub(crate) fn rem_pio2(x: f64, y: &mut [f64; 2]) -> i32 {
    let hx = hi(x) as i32; /* high word of x */
    let ix = (hx & 0x7fff_ffff) as u32;
    if ix <= 0x3fe9_21fb {
        /* |x| ~<= pi/4 , no need for reduction */
        y[0] = x;
        y[1] = 0.0;
        return 0;
    }
    if ix < 0x4002_d97c {
        /* |x| < 3pi/4, special case with n=+-1 */
        if hx > 0 {
            let mut z = x - PIO2_1;
            if ix != 0x3ff9_21fb {
                /* 33+53 bit pi is good enough */
                y[0] = z - PIO2_1T;
                y[1] = (z - y[0]) - PIO2_1T;
            } else {
                /* near pi/2, use 33+33+53 bit pi */
                z -= PIO2_2;
                y[0] = z - PIO2_2T;
                y[1] = (z - y[0]) - PIO2_2T;
            }
            return 1;
        }
        /* negative x */
        let mut z = x + PIO2_1;
        if ix != 0x3ff9_21fb {
            /* 33+53 bit pi is good enough */
            y[0] = z + PIO2_1T;
            y[1] = (z - y[0]) + PIO2_1T;
        } else {
            /* near pi/2, use 33+33+53 bit pi */
            z += PIO2_2;
            y[0] = z + PIO2_2T;
            y[1] = (z - y[0]) + PIO2_2T;
        }
        return -1;
    }
    if ix <= 0x4139_21fb {
        /* |x| ~<= 2^19*(pi/2), medium size */
        let mut t = fabs(x);
        let n = (t * INVPIO2 + 0.5) as i32;
        let nd = f64::from(n); /* fdlibm's fn */
        let mut r = t - nd * PIO2_1;
        let mut w = nd * PIO2_1T; /* 1st round good to 85 bit */
        if n < 32 && ix != NPIO2_HW[(n - 1) as usize] {
            y[0] = r - w; /* quick check no cancellation */
        } else {
            let j = (ix >> 20) as i32;
            y[0] = r - w;
            let mut i = j - (((hi(y[0]) >> 20) & 0x7ff) as i32);
            if i > 16 {
                /* 2nd iteration needed, good to 118 */
                t = r;
                w = nd * PIO2_2;
                r = t - w;
                w = nd * PIO2_2T - ((t - r) - w);
                y[0] = r - w;
                i = j - (((hi(y[0]) >> 20) & 0x7ff) as i32);
                if i > 49 {
                    /* 3rd iteration need, 151 bits acc */
                    t = r; /* will cover all possible cases */
                    w = nd * PIO2_3;
                    r = t - w;
                    w = nd * PIO2_3T - ((t - r) - w);
                    y[0] = r - w;
                }
            }
        }
        y[1] = (r - y[0]) - w;
        if hx < 0 {
            y[0] = -y[0];
            y[1] = -y[1];
            return -n;
        }
        return n;
    }
    /*
     * all other (large) arguments
     */
    if ix >= 0x7ff0_0000 {
        /* x is inf or NaN */
        y[0] = x - x;
        y[1] = y[0];
        return 0;
    }
    /* set z = scalbn(|x|,ilogb(x)-23) */
    let e0 = (ix >> 20) as i32 - 1046; /* e0 = ilogb(z)-23 */
    let mut z = from_parts((ix as i32 - (e0 << 20)) as u32, lo(x));
    let mut tx = [0.0; 3];
    for i in 0..2 {
        tx[i] = f64::from(z as i32);
        z = (z - tx[i]) * TWO24;
    }
    tx[2] = z;
    let mut nx = 3;
    while tx[nx - 1] == 0.0 {
        nx -= 1; /* skip zero term */
    }
    let n = kernel_rem_pio2(&tx, y, e0, nx);
    if hx < 0 {
        y[0] = -y[0];
        y[1] = -y[1];
        return -n;
    }
    n
}

/* pi/2 cut into 24-bit chunks */
const PIO2: [f64; 8] = [
    1.57079625129699707031e+00, /* 0x3FF921FB, 0x40000000 */
    7.54978941586159635335e-08, /* 0x3E74442D, 0x00000000 */
    5.39030252995776476554e-15, /* 0x3CF84698, 0x80000000 */
    3.28200341580791294123e-22, /* 0x3B78CC51, 0x60000000 */
    1.27065575308067607349e-29, /* 0x39F01B83, 0x80000000 */
    1.22933308981111328932e-36, /* 0x387A2520, 0x40000000 */
    2.73370053816464559624e-44, /* 0x36E38222, 0x80000000 */
    2.16741683877804819444e-51, /* 0x3569F31D, 0x00000000 */
];

/// fdlibm's `init_jk[prec]` for `prec == 2`, the precision `rem_pio2` always asks for: `jk+1` terms of the 2/pi
/// table to start from.
const JK: usize = 4;

/// fdlibm's `__kernel_rem_pio2` (`k_rem_pio2.c`), at fdlibm's `prec == 2`: the last three digits of `N` with
/// `y = x - N*pi/2`, where `x` is `nx` chunks of 24 bits and `x[0]`'s scaled exponent is `e0`.
///
/// It multiplies `x` by the 2/pi table chunk by chunk, skipping the part of the product that is a multiple of 8,
/// so the work does not grow with the exponent of the argument. fdlibm's other three precisions are left out
/// because `rem_pio2` is the only caller and never asks for them.
fn kernel_rem_pio2(x: &[f64; 3], y: &mut [f64; 2], e0: i32, nx: usize) -> i32 {
    let mut iq = [0_i32; 20];
    let mut f = [0.0; 20];
    let mut fq = [0.0; 20];
    let mut q = [0.0; 20];

    let jk = JK;
    let jp = jk;

    /* determine jx,jv,q0, note that 3>q0 */
    let jx = nx - 1;
    let jv = ((e0 - 3) / 24).max(0) as usize;
    let mut q0 = e0 - 24 * (jv as i32 + 1);

    /* set up f[0] to f[jx+jk] where f[jx+jk] = ipio2[jv+jk] */
    let m = jx + jk;
    for i in 0..=m {
        let j = jv as i32 - jx as i32 + i as i32;
        f[i] = if j < 0 { 0.0 } else { f64::from(TWO_OVER_PI[j as usize]) };
    }

    /* compute q[0],q[1],...q[jk] */
    for i in 0..=jk {
        let mut fw = 0.0;
        for j in 0..=jx {
            fw += x[j] * f[jx + i - j];
        }
        q[i] = fw;
    }

    let mut jz = jk;
    let mut z: f64;
    let mut n: i32;
    let mut ih: i32;
    loop {
        /* distill q[] into iq[] reversingly */
        let mut i = 0;
        let mut j = jz;
        z = q[jz];
        while j > 0 {
            let fw = f64::from((TWON24 * z) as i32);
            iq[i] = (z - TWO24 * fw) as i32;
            z = q[j - 1] + fw;
            i += 1;
            j -= 1;
        }

        /* compute n */
        z = scalbn(z, q0); /* actual value of z */
        z -= 8.0 * (z * 0.125).floor(); /* trim off integer >= 8 */
        n = z as i32;
        z -= f64::from(n);
        ih = 0;
        if q0 > 0 {
            /* need iq[jz-1] to determine n */
            let i = iq[jz - 1] >> (24 - q0);
            n += i;
            iq[jz - 1] -= i << (24 - q0);
            ih = iq[jz - 1] >> (23 - q0);
        } else if q0 == 0 {
            ih = iq[jz - 1] >> 23;
        } else if z >= 0.5 {
            ih = 2;
        }

        if ih > 0 {
            /* q > 0.5 */
            n += 1;
            let mut carry = 0;
            for i in 0..jz {
                /* compute 1-q */
                let j = iq[i];
                if carry == 0 {
                    if j != 0 {
                        carry = 1;
                        iq[i] = 0x100_0000 - j;
                    }
                } else {
                    iq[i] = 0xff_ffff - j;
                }
            }
            if q0 > 0 {
                /* rare case: chance is 1 in 12 */
                match q0 {
                    1 => iq[jz - 1] &= 0x7f_ffff,
                    2 => iq[jz - 1] &= 0x3f_ffff,
                    _ => {}
                }
            }
            if ih == 2 {
                z = 1.0 - z;
                if carry != 0 {
                    z -= scalbn(1.0, q0);
                }
            }
        }

        /* check if recomputation is needed */
        if z != 0.0 {
            break;
        }
        let mut j = 0;
        for i in (jk..jz).rev() {
            j |= iq[i];
        }
        if j != 0 {
            break;
        }
        /* need recomputation */
        let mut k = 1;
        while iq[jk - k] == 0 {
            k += 1; /* k = no. of terms needed */
        }
        for i in jz + 1..=jz + k {
            /* add q[jz+1] to q[jz+k] */
            f[jx + i] = f64::from(TWO_OVER_PI[jv + i]);
            let mut fw = 0.0;
            for j in 0..=jx {
                fw += x[j] * f[jx + i - j];
            }
            q[i] = fw;
        }
        jz += k;
    }

    /* chop off zero terms */
    if z == 0.0 {
        jz -= 1;
        q0 -= 24;
        while iq[jz] == 0 {
            jz -= 1;
            q0 -= 24;
        }
    } else {
        /* break z into 24-bit if necessary */
        z = scalbn(z, -q0);
        if z >= TWO24 {
            let fw = f64::from((TWON24 * z) as i32);
            iq[jz] = (z - TWO24 * fw) as i32;
            jz += 1;
            q0 += 24;
            iq[jz] = fw as i32;
        } else {
            iq[jz] = z as i32;
        }
    }

    /* convert integer "bit" chunk to floating-point value */
    let mut fw = scalbn(1.0, q0);
    for i in (0..=jz).rev() {
        q[i] = fw * f64::from(iq[i]);
        fw *= TWON24;
    }

    /* compute PIo2[0,...,jp]*q[jz,...,0] */
    for i in (0..=jz).rev() {
        let mut fw = 0.0;
        let mut k = 0;
        while k <= jp && k <= jz - i {
            fw += PIO2[k] * q[i + k];
            k += 1;
        }
        fq[jz - i] = fw;
    }

    /* compress fq[] into y[] */
    let mut fw = 0.0;
    for i in (0..=jz).rev() {
        fw += fq[i];
    }
    y[0] = if ih == 0 { fw } else { -fw };
    let mut tail = fq[0] - fw;
    for i in 1..=jz {
        tail += fq[i];
    }
    y[1] = if ih == 0 { tail } else { -tail };
    n & 7
}
