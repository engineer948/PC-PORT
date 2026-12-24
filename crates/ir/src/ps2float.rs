// SPDX-License-Identifier: GPL-3.0-or-later
//! PS2-style single-precision arithmetic on raw 32-bit patterns (D49).
//!
//! This is the one reference for the `fp.*` IR instructions: the IR evaluator
//! and the MIPS oracle call these functions, and `pcport_rt.h` implements the
//! same integer algorithms (`pcp_f_*`); differential tests keep them equal.
//! No host floating point is used anywhere, so results are identical on every
//! platform and compiler.
//!
//! Model (from public descriptions of the R5900 FPU as remembered, UNVERIFIED
//! against hardware):
//! - no NaN / infinity: exponent 255 is an ordinary exponent;
//! - denormal inputs (exponent 0) are ±0 (sign kept);
//! - add/sub/mul results are rounded toward zero (truncated) to 24
//!   significant bits; DIV and SQRT round to nearest (ties to even) — D93,
//!   checked against real-PS2 output (ps2autotests `cpu/ee_fpu`);
//! - add/sub: an operand whose exponent is 25 or more below the other one's
//!   contributes nothing (the larger operand is returned unchanged; D93);
//! - overflow saturates to ±max (`sign | 0x7FFF_FFFF`), underflow gives ±0;
//! - an exact zero sum is +0 unless both operands are -0;
//! - x / 0 gives ±max with the sign of `sign(x) ^ sign(0)` (also for 0 / 0);
//! - sqrt uses |x|; rsqrt(a, b) = a × (1 / sqrt(b)): sqrt and the
//!   reciprocal rounded to nearest, the product truncated (D95, fits all
//!   real-PS2 RSQRT lines; a zero root keeps the DIV rule);
//! - MAX/MIN compare the bit patterns as sign-magnitude integers (-0 < +0,
//!   denormals by value; D93).
//!
//! - the FPU's MUL (not the VU's) uses [`mul_booth`]: its multiplier can lose
//!   a carry of a dropped low column (D94).
//!
//! `add_flags` / `mul_flags` report underflow/overflow of the final pack step
//! (VU MAC flags D54, FPU FCR31 flags D94).

const SIGN: u32 = 0x8000_0000;

/// Sign, biased exponent and 24-bit significand (implicit bit included);
/// `None` for (flushed) zero.
fn parts(x: u32) -> (u32, i32, Option<u64>) {
    let s = x & SIGN;
    let e = ((x >> 23) & 0xFF) as i32;
    if e == 0 {
        (s, 0, None)
    } else {
        (s, e, Some(((x & 0x7F_FFFF) | 0x80_0000) as u64))
    }
}

/// Underflow flag of the `*_flags` functions (non-zero result packed as ±0).
pub const FLAG_U: u32 = 1;
/// Overflow flag of the `*_flags` functions (result saturated to ±max).
pub const FLAG_O: u32 = 2;

/// Packs sign, biased exponent and a significand with its leading bit at
/// bit 23 (already truncated); saturates / flushes out-of-range exponents and
/// reports that as [`FLAG_O`] / [`FLAG_U`].
fn pack_f(s: u32, e: i32, m: u64) -> (u32, u32) {
    if e > 255 {
        (s | 0x7FFF_FFFF, FLAG_O)
    } else if e < 1 {
        (s, FLAG_U)
    } else {
        (s | (e as u32) << 23 | (m as u32 & 0x7F_FFFF), 0)
    }
}

/// Index of the highest set bit (`v != 0`).
fn top(v: u64) -> i32 {
    63 - v.leading_zeros() as i32
}

/// Normalises `v` (≠ 0), whose bit 23 + `k` has weight 2^(e - 127), to a
/// truncated 24-bit significand and packs it.
fn norm(s: u32, e: i32, v: u64, k: i32) -> u32 {
    norm_f(s, e, v, k).0
}

/// [`norm`] plus the flags of its pack step.
fn norm_f(s: u32, e: i32, v: u64, k: i32) -> (u32, u32) {
    let p = top(v);
    let m = if p >= 23 {
        v >> (p - 23)
    } else {
        v << (23 - p)
    };
    pack_f(s, e + (p - 23 - k), m)
}

#[inline]
pub fn add(a: u32, b: u32) -> u32 {
    add_flags(a, b).0
}

/// [`add`] and its flags: [`FLAG_U`] / [`FLAG_O`] of the final pack step
/// (0 when an operand is zero or the exact sum is 0; D54, VU MAC flags).
///
/// Same results as the straightforward formulation kept in the tests
/// (`add_flags_generic`): an operand at most 24 binades below the other is
/// aligned without losing a bit, so the sum is exact before the final
/// truncation (D105 speed-up).
#[inline]
pub fn add_flags(a: u32, b: u32) -> (u32, u32) {
    let ea = (a >> 23) & 0xFF;
    let eb = (b >> 23) & 0xFF;
    if ea == 0 || eb == 0 {
        return match (ea, eb) {
            (0, 0) => (a & b & SIGN, 0),
            (0, _) => (b, 0),
            _ => (a, 0),
        };
    }
    // Larger magnitude first: for non-zero values the magnitude order is
    // the order of the low 31 bits.
    let (x, y) = if a & 0x7FFF_FFFF >= b & 0x7FFF_FFFF {
        (a, b)
    } else {
        (b, a)
    };
    let (ex, ey) = ((x >> 23) & 0xFF, (y >> 23) & 0xFF);
    let d = ex - ey;
    // D93 (real-PS2 output): a far smaller operand is dropped entirely —
    // no sticky bit, so `max - 1` stays `max`.
    if d >= 25 {
        return (x, 0);
    }
    let mx = ((x & 0x7F_FFFF) | 0x80_0000) as u64;
    let my = ((y & 0x7F_FFFF) | 0x80_0000) as u64;
    // 24 extra low bits: the smaller operand loses nothing (d <= 24).
    let big = mx << 24;
    let small = my << (24 - d);
    let v = if (x ^ y) & SIGN == 0 {
        big + small
    } else {
        big - small
    };
    if v == 0 {
        return (0, 0);
    }
    norm_f(x & SIGN, ex as i32, v, 24)
}

pub fn sub(a: u32, b: u32) -> u32 {
    add(a, b ^ SIGN)
}

#[inline]
pub fn mul(a: u32, b: u32) -> u32 {
    mul_flags(a, b).0
}

/// [`mul`] and its flags ([`FLAG_U`] / [`FLAG_O`]; 0 for a zero operand).
///
/// The product of two 24-bit significands lies in [2^46, 2^48): its
/// leading bit is bit 46 or 47, so normalising is one compare (D105; same
/// results as `mul_flags_generic` in the tests).
#[inline]
pub fn mul_flags(a: u32, b: u32) -> (u32, u32) {
    let s = (a ^ b) & SIGN;
    let ea = ((a >> 23) & 0xFF) as i32;
    let eb = ((b >> 23) & 0xFF) as i32;
    if ea == 0 || eb == 0 {
        return (s, 0);
    }
    let p = ((a & 0x7F_FFFF) | 0x80_0000) as u64 * ((b & 0x7F_FFFF) | 0x80_0000) as u64;
    let hi = (p >> 47) as i32;
    let m = p >> (23 + hi);
    pack_f(s, ea + eb - 127 + hi, m)
}

/// Columns of each partial product below this one are not computed by the
/// R5900 FPU multiplier (D94; see [`mul_booth`]).
pub const BOOTH_DROP: u32 = 1;

/// The FPU multiplier's significand product (D94, model): radix-4 Booth
/// recoding of `y` (the `ft` significand), partial products of `x` in two's
/// complement (inverted multiple + "hot one"), with every column below
/// [`BOOTH_DROP`] dropped — so a negative partial product can lose its carry.
/// Real-PS2 data (ps2autotests `cpu/ee_fpu/muldiv`, 72 MUL lines):
/// 1.0 × 0x3FFFFFFF = 0x3FFFFFFE but 0x3FFFFFFF × 1.0 exact; every drop
/// column 1..=22 fits all lines, 0 (exact) and ≥ 23 do not; 1 is the
/// smallest change (UNVERIFIED choice).
pub fn booth_product(x: u64, y: u64) -> u64 {
    let bit = |n: i32| if n < 0 { 0 } else { ((y >> n) & 1) as i64 };
    let keep = !((1u64 << BOOTH_DROP) - 1);
    let mut tot = 0u64;
    for i in 0..13i32 {
        let d = -2 * bit(2 * i + 1) + bit(2 * i) + bit(2 * i - 1);
        if d == 0 {
            continue;
        }
        let mag = (d.unsigned_abs() * x) << (2 * i);
        let one = 1u64 << (2 * i);
        let (row, hot) = if d > 0 {
            (mag, 0)
        } else {
            (mag.wrapping_neg().wrapping_sub(one), one)
        };
        let hot = if hot & keep != 0 { hot } else { 0 };
        tot = tot.wrapping_add(row & keep).wrapping_add(hot);
    }
    tot
}

/// FPU MUL (D94): like [`mul`], with the multiplier's [`booth_product`].
pub fn mul_booth(a: u32, b: u32) -> u32 {
    mul_booth_flags(a, b).0
}

/// [`mul_booth`] and its flags ([`FLAG_U`] / [`FLAG_O`]).
pub fn mul_booth_flags(a: u32, b: u32) -> (u32, u32) {
    let (sa, ea, ma) = parts(a);
    let (sb, eb, mb) = parts(b);
    let s = sa ^ sb;
    match (ma, mb) {
        (Some(x), Some(y)) => norm_f(s, ea + eb - 127, booth_product(x, y), 23),
        _ => (s, 0),
    }
}

pub fn div(a: u32, b: u32) -> u32 {
    let (sa, ea, ma) = parts(a);
    let (sb, eb, mb) = parts(b);
    let s = sa ^ sb;
    let Some(y) = mb else {
        return s | 0x7FFF_FFFF;
    };
    let Some(x) = ma else {
        return s;
    };
    // q = floor(x · 2^40 / y) ∈ (2^39, 2^41); its bit 40 has weight
    // 2^(ea - eb) (x / y ∈ (1/2, 2)). Rounded to nearest (D93).
    let n = x << 40;
    norm_rn(s, ea - eb + 127, n / y, 17, n % y != 0)
}

/// Like [`norm`] for `v` with more than 24 significant bits, but rounded to
/// nearest, ties to even; `sticky` = non-zero bits below `v` (D93).
fn norm_rn(s: u32, e: i32, v: u64, k: i32, sticky: bool) -> u32 {
    let p = top(v);
    debug_assert!(p > 23);
    let sh = p - 23;
    let mut m = v >> sh;
    let rest = v & ((1u64 << sh) - 1);
    let half = 1u64 << (sh - 1);
    if rest > half || (rest == half && (sticky || m & 1 == 1)) {
        m += 1;
    }
    let mut e = e + (p - 23 - k);
    if m == 1 << 24 {
        m >>= 1;
        e += 1;
    }
    pack_f(s, e, m).0
}

/// Floor of the square root (bit by bit, as in `pcp_isqrt`).
fn isqrt(v: u64) -> u64 {
    let (mut rem, mut root) = (v, 0u64);
    let mut bit = 1u64 << 62;
    while bit > rem {
        bit >>= 2;
    }
    while bit != 0 {
        if rem >= root + bit {
            rem -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    root
}

pub fn sqrt(a: u32) -> u32 {
    let (_, e, m) = parts(a);
    let Some(mut m) = m else {
        return 0;
    };
    // value = m · 2^(E - 23) with E = e - 127; make E even.
    let mut ue = e - 127;
    if ue & 1 != 0 {
        m <<= 1;
        ue -= 1;
    }
    // sqrt(m · 2^-23) · 2^31 = sqrt(m · 2^39) ∈ [2^31, 2^32·√2): 8 extra
    // bits, rounded to nearest (D93).
    let v = m << 39;
    let r = isqrt(v);
    norm_rn(0, ue / 2 + 127, r, 8, r * r != v)
}

/// RSQRT (D95): `a × RN(1 / RN(sqrt(b)))` with a truncating product. A Python
/// scan over the 20 finite real-PS2 lines (ps2autotests `cpu/ee_fpu/sqrt`)
/// rejected `a / sqrt(b)` in every rounding combination and every single
/// rounding of the exact value; this one fits all of them (3/√3 = 0x3FDDB3D7,
/// MAX/√MAX = 0x5FB504F2, 1/√25 = 0x3E4CCCCD, 1/√0x7F800001 = 0x1F800000).
/// The hardware's real datapath is unknown (UNVERIFIED model). A zero root
/// keeps the DIV rule (`sign(a) | max`).
pub fn rsqrt(a: u32, b: u32) -> u32 {
    let r = sqrt(b);
    if r == 0 {
        return div(a, r);
    }
    mul(a, div(ONE_F, r))
}

/// 1.0f.
const ONE_F: u32 = 0x3F80_0000;

/// CVT.S.W: signed 32-bit integer → float, truncated.
pub fn cvt_s_w(a: u32) -> u32 {
    if a == 0 {
        return 0;
    }
    let s = a & SIGN;
    let mag = if s != 0 { a.wrapping_neg() } else { a } as u64;
    norm(s, 127, mag, -23)
}

/// CVT.W.S: float → signed 32-bit integer, toward zero; |x| ≥ 2^31
/// saturates to 0x7FFF_FFFF / 0x8000_0000.
pub fn cvt_w_s(a: u32) -> u32 {
    let (s, e, m) = parts(a);
    let Some(m) = m else {
        return 0;
    };
    let ue = e - 127;
    if ue < 0 {
        return 0;
    }
    if ue >= 31 {
        return if s != 0 { 0x8000_0000 } else { 0x7FFF_FFFF };
    }
    let mag = if ue <= 23 {
        m >> (23 - ue)
    } else {
        m << (ue - 23)
    } as u32;
    if s != 0 {
        mag.wrapping_neg()
    } else {
        mag
    }
}

/// Total order key: zeros (incl. denormals) are 0, otherwise ±magnitude.
fn key(x: u32) -> i64 {
    if (x >> 23) & 0xFF == 0 {
        0
    } else if x & SIGN != 0 {
        -((x & 0x7FFF_FFFF) as i64)
    } else {
        x as i64
    }
}

pub fn c_eq(a: u32, b: u32) -> bool {
    key(a) == key(b)
}
pub fn c_lt(a: u32, b: u32) -> bool {
    key(a) < key(b)
}
pub fn c_le(a: u32, b: u32) -> bool {
    key(a) <= key(b)
}

/// MAX.S / MIN.S: one operand's bit pattern, compared as sign-magnitude
/// integers (two negatives: the smaller pattern is the larger value), so
/// -0 < +0 and denormals keep their order (D93, real-PS2 output).
pub fn max(a: u32, b: u32) -> u32 {
    let (x, y) = (a as i32, b as i32);
    (if x < 0 && y < 0 { x.min(y) } else { x.max(y) }) as u32
}
pub fn min(a: u32, b: u32) -> u32 {
    let (x, y) = (a as i32, b as i32);
    (if x < 0 && y < 0 { x.max(y) } else { x.min(y) }) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The add formulation before D105 (operands via `parts`, 32 extra
    /// bits with a sticky bit): the oracle of [`add_flags`].
    fn add_flags_generic(a: u32, b: u32) -> (u32, u32) {
        let (sa, ea, ma) = parts(a);
        let (sb, eb, mb) = parts(b);
        let (ma, mb) = match (ma, mb) {
            (None, None) => return (sa & sb, 0),
            (None, Some(_)) => return (b, 0),
            (Some(_), None) => return (a, 0),
            (Some(x), Some(y)) => (x, y),
        };
        let ((s1, e1, m1), (s2, e2, m2)) = if (ea, ma) >= (eb, mb) {
            ((sa, ea, ma), (sb, eb, mb))
        } else {
            ((sb, eb, mb), (sa, ea, ma))
        };
        let d = (e1 - e2) as u32;
        if d >= 25 {
            return (s1 | (e1 as u32) << 23 | (m1 as u32 & 0x7F_FFFF), 0);
        }
        let big = m1 << 32;
        let wide = m2 << 32;
        let small = if d >= 64 {
            1
        } else {
            let v = wide >> d;
            v | u64::from(v << d != wide)
        };
        let v = if s1 == s2 { big + small } else { big - small };
        if v == 0 {
            return (0, 0);
        }
        norm_f(s1, e1, v, 32)
    }

    /// The mul formulation before D105 (generic normalisation).
    fn mul_flags_generic(a: u32, b: u32) -> (u32, u32) {
        let (sa, ea, ma) = parts(a);
        let (sb, eb, mb) = parts(b);
        let s = sa ^ sb;
        match (ma, mb) {
            (Some(x), Some(y)) => norm_f(s, ea + eb - 127, x * y, 23),
            _ => (s, 0),
        }
    }

    /// A float pattern biased towards edge cases: zeros, denormals, ±max,
    /// huge and tiny exponents, near-equal magnitudes for cancellation.
    fn edge_float(x: &mut u64, prev: u32) -> u32 {
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        let r = *x;
        match (r >> 59) & 15 {
            0 => 0,
            1 => SIGN,
            2 => 0x7FFF_FFFF | (r as u32 & SIGN),
            3 => r as u32 & 0x807F_FFFF,
            4 => r as u32 | 0x7F00_0000,
            5 => r as u32 & 0x80FF_FFFF,
            6 => r as u32,
            // Cancellation: the previous value with a few low bits changed
            // and possibly the sign flipped.
            7 => prev ^ (r as u32 & 0x8000_000F),
            // Exponent distance around the 24/25 drop limit.
            8 => {
                let e = ((prev >> 23) & 0xFF).wrapping_sub(22 + (r >> 40) as u32 % 6) & 0xFF;
                (prev & SIGN) ^ (r as u32 & SIGN) | e << 23 | (r as u32 & 0x7F_FFFF)
            }
            _ => ((((r >> 40) % 60) as u32 + 97) << 23) | (r as u32 & 0x807F_FFFF),
        }
    }

    /// D105: the fast add/mul equal the generic formulations bit for bit
    /// (values and flags) on random and edge-case operands.
    #[test]
    fn fast_add_mul_equal_generic() {
        let mut x: u64 = 0xD105_D105_0123_4567;
        let mut prev = 0x3F80_0000;
        for _ in 0..3_000_000 {
            let a = edge_float(&mut x, prev);
            let b = edge_float(&mut x, a);
            prev = b;
            assert_eq!(
                add_flags(a, b),
                add_flags_generic(a, b),
                "add {a:#x} {b:#x}"
            );
            assert_eq!(
                add_flags(b, a),
                add_flags_generic(b, a),
                "add {b:#x} {a:#x}"
            );
            assert_eq!(
                mul_flags(a, b),
                mul_flags_generic(a, b),
                "mul {a:#x} {b:#x}"
            );
        }
        // Every exponent pair with fixed significands (all distances).
        for ea in 0..256u32 {
            for eb in 0..256u32 {
                for (ma, mb) in [(0, 0), (0x7F_FFFF, 1), (0x40_0000, 0x7F_FFFF), (1, 1)] {
                    for sg in [0, SIGN] {
                        let a = ea << 23 | ma;
                        let b = sg | eb << 23 | mb;
                        assert_eq!(add_flags(a, b), add_flags_generic(a, b), "{a:#x} {b:#x}");
                        assert_eq!(mul_flags(a, b), mul_flags_generic(a, b), "{a:#x} {b:#x}");
                    }
                }
            }
        }
    }

    /// D94: real-PS2 FPU MUL values (ps2autotests `cpu/ee_fpu/muldiv`).
    #[test]
    fn booth_mul_real_ps2_values() {
        assert_eq!(mul_booth(0x3F80_0000, 0x3FFF_FFFF), 0x3FFF_FFFE);
        assert_eq!(mul_booth(0x3FFF_FFFF, 0x3F80_0000), 0x3FFF_FFFF);
        assert_eq!(mul_booth(0x3F80_0000, 0x7FFF_FFFF), 0x7FFF_FFFE);
        assert_eq!(mul_booth(0x3F80_0000, 0xFFFF_FFFF), 0xFFFF_FFFE);
        assert_eq!(mul_booth(0x7FFF_FFFF, 0x3F80_0000), 0x7FFF_FFFF);
        assert_eq!(mul_booth(0x4040_0000, 0x4040_0000), 0x4110_0000);
        assert_eq!(mul_booth(0x3F80_0000, 0x3F80_0000), 0x3F80_0000);
        assert_eq!(mul_booth(0x4000_0000, 0x4000_0000), 0x4080_0000);
        // Overflow still saturates and flags.
        assert_eq!(
            mul_booth_flags(0x7F7F_FFFF, 0x7F7F_FFFF),
            (0x7FFF_FFFF, FLAG_O)
        );
    }

    /// D121: the closed form of the C helper `pcp_f_booth` (pcport_rt.h)
    /// equals the reference for every 24-bit y and a spread of x (the C
    /// helper itself is cross-checked in `difftest/tests/ps2float_c.rs`).
    #[test]
    fn booth_product_closed_form() {
        let closed = |x: u64, y: u64| {
            let t = y & x & 1;
            x * y - if (y >> 1) & 1 == 1 { 2 - t } else { t }
        };
        for x in [0x80_0000, 0xAA_AAAB] {
            for y in 0x80_0000..0x100_0000u64 {
                assert_eq!(booth_product(x, y), closed(x, y), "{x:#x} {y:#x}");
            }
        }
        let mut v: u64 = 7;
        for _ in 0..200_000 {
            v ^= v << 13;
            v ^= v >> 7;
            v ^= v << 17;
            let (x, y) = (
                0x80_0000 | (v & 0x7F_FFFF),
                0x80_0000 | ((v >> 32) & 0x7F_FFFF),
            );
            assert_eq!(booth_product(x, y), closed(x, y), "{x:#x} {y:#x}");
        }
    }

    /// The Booth product never exceeds the exact one and differs from it
    /// only by lost low carries (a few units of 2^BOOTH_DROP).
    #[test]
    fn booth_product_is_close_to_exact() {
        let mut x: u64 = 0x80_0001;
        for i in 0..20_000u64 {
            x = (x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407 + i))
                >> 1;
            let a = (x & 0x7F_FFFF) | 0x80_0000;
            let b = ((x >> 24) & 0x7F_FFFF) | 0x80_0000;
            let e = a * b;
            let p = booth_product(a, b);
            assert!(p <= e && e - p <= 13 << BOOTH_DROP, "{a:#x} {b:#x}");
        }
    }

    const ONE: u32 = 0x3F80_0000;
    const TWO: u32 = 0x4000_0000;
    const MAX: u32 = 0x7FFF_FFFF;
    fn f(x: f32) -> u32 {
        x.to_bits()
    }

    /// Exact cases agree with IEEE (no rounding involved).
    #[test]
    fn exact_results_match_ieee() {
        let vals = [
            1.0f32, -2.5, 3.0, 0.125, 1024.0, -7.75, 6.0, 0.5, -0.25, 96.0,
        ];
        for &x in &vals {
            for &y in &vals {
                assert_eq!(add(f(x), f(y)), f(x + y), "{x} + {y}");
                assert_eq!(sub(f(x), f(y)), f(x - y), "{x} - {y}");
                assert_eq!(mul(f(x), f(y)), f(x * y), "{x} * {y}");
                assert_eq!(c_lt(f(x), f(y)), x < y);
                assert_eq!(c_le(f(x), f(y)), x <= y);
                assert_eq!(c_eq(f(x), f(y)), x == y);
            }
        }
        assert_eq!(div(f(7.5), f(2.5)), f(3.0));
        assert_eq!(div(f(1.0), f(-8.0)), f(-0.125));
        assert_eq!(sqrt(f(16.0)), f(4.0));
        assert_eq!(sqrt(f(2.25)), f(1.5));
        assert_eq!(sqrt(f(-9.0)), f(3.0)); // |x|
        assert_eq!(rsqrt(f(3.0), f(4.0)), f(1.5));
        assert_eq!(cvt_s_w(-5i32 as u32), f(-5.0));
        assert_eq!(cvt_s_w(0x8000_0000), f(-2147483648.0));
        assert_eq!(cvt_w_s(f(-5.9)), -5i32 as u32);
        assert_eq!(cvt_w_s(f(0.99)), 0);
        assert_eq!(cvt_w_s(f(1e10)), 0x7FFF_FFFF);
        assert_eq!(cvt_w_s(f(-1e10)), 0x8000_0000);
    }

    /// Truncation instead of round-to-nearest.
    #[test]
    fn results_are_truncated() {
        // DIV rounds to nearest (D93): 1/3 = 0x3EAAAAAB, 2/3 = 0x3F2AAAAB.
        assert_eq!(div(ONE, f(3.0)), 0x3EAA_AAAB);
        assert_eq!(div(TWO, f(3.0)), 0x3F2A_AAAB);
        // 1 - 1.25·2^-24 truncates to 0x3F7FFFFE (nearest: ...FF).
        assert_eq!(sub(ONE, 0x33A0_0000), 0x3F7F_FFFE);
        // 1 ± 2^-30: an operand 25+ exponents smaller is dropped (D93).
        assert_eq!(sub(ONE, f(2f32.powi(-30))), ONE);
        assert_eq!(add(ONE, f(2f32.powi(-30))), ONE);
        // 16777217 is not representable: truncated to 16777216.
        assert_eq!(cvt_s_w(16_777_217), f(16_777_216.0));
        assert_eq!(cvt_s_w(16_777_219), f(16_777_218.0)); // nearest: ...220
                                                          // sqrt(2) truncated: 0x3FB504F3 (IEEE nearest is also ...F3).
        assert_eq!(sqrt(TWO), 0x3FB5_04F3);
        // 1.1f * 1.1f = 1.2100000525…: truncated 0x3F9AE148 (1.2100000381).
        assert_eq!(mul(0x3F8C_CCCD, 0x3F8C_CCCD), 0x3F9A_E148);
        // 1.5 · (1 + 2^-23) = 1.5 + 1.5 ulp: truncated +1 ulp, nearest +2.
        let a = 0x3F80_0001;
        assert_eq!(mul(0x3FC0_0000, a), 0x3FC0_0001);
        assert_eq!((1.5f32 * f32::from_bits(a)).to_bits(), 0x3FC0_0002);
    }

    #[test]
    fn no_nan_no_inf_saturation_and_flush() {
        // Exponent 255 is a normal number: 0x7F800000 = 2^128.
        assert!(c_lt(0x7F7F_FFFF, 0x7F80_0000));
        assert_eq!(mul(0x7F80_0000, f(0.5)), 0x7F00_0000);
        // Overflow saturates with the result's sign.
        assert_eq!(mul(f(-1e30), f(1e30)), 0xFFFF_FFFF);
        assert_eq!(add(MAX, MAX), MAX);
        // Division by zero (and 0/0) gives ±max.
        assert_eq!(div(ONE, 0), MAX);
        assert_eq!(div(ONE, 0x8000_0000), 0xFFFF_FFFF);
        assert_eq!(div(0, 0), MAX);
        // Denormal inputs are zero; underflow gives zero.
        assert_eq!(add(0x0000_0001, ONE), ONE);
        assert_eq!(mul(f(1e-30), f(1e-30)), 0);
        assert_eq!(mul(f(-1e-30), f(1e-30)), SIGN);
        assert!(c_eq(0x0000_0001, 0x8000_0000));
        assert_eq!(sqrt(0x0000_0001), 0);
        // Zero signs.
        assert_eq!(add(SIGN, SIGN), SIGN);
        assert_eq!(add(SIGN, 0), 0);
        assert_eq!(sub(ONE, ONE), 0);
        assert_eq!(mul(f(-2.0), 0), SIGN);
    }

    #[test]
    fn max_min_and_compares_order_signed_values() {
        assert_eq!(max(f(-1.0), f(-2.0)), f(-1.0));
        assert_eq!(min(f(-1.0), f(-2.0)), f(-2.0));
        // -0 < +0 for MAX/MIN (D93, real PS2).
        assert_eq!(max(0, SIGN), 0);
        assert_eq!(max(SIGN, 0), 0);
        assert_eq!(min(0, SIGN), SIGN);
        assert_eq!(min(SIGN, 0), SIGN);
        // Denormals keep their order.
        assert_eq!(max(0, 1), 1);
        assert!(c_le(f(-0.0), 0) && c_le(0, f(-0.0)));
        assert!(!c_lt(f(3.0), f(3.0)));
    }

    /// Truncated add/sub/mul/div of ordinary values: never above the exact
    /// result in magnitude, and less than one ulp below it (checked against
    /// f64, which holds these results exactly or with a sign-safe error).
    #[test]
    fn truncation_is_within_one_ulp_toward_zero() {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Exponents 120..140: no overflow/underflow, and f64 holds
            // every exact sum (≤ 24 + 20 bits) and product.
            let e = 120 + (x >> 40) as u32 % 21;
            ((x as u32) & 0x807F_FFFF) | e << 23
        };
        for _ in 0..20_000 {
            let (a, b) = (next(), next());
            let (fa, fb) = (f32::from_bits(a) as f64, f32::from_bits(b) as f64);
            for (op, exact, got) in [("mul", fa * fb, mul(a, b)), ("add", fa + fb, add(a, b))] {
                if exact == 0.0 {
                    continue;
                }
                let g = f32::from_bits(got) as f64;
                let ulp = f32::from_bits(got & 0xFF80_0000).abs() as f64 * 2f64.powi(-23);
                assert!(g.abs() <= exact.abs(), "{op} {a:#x} {b:#x}: {g} > {exact}");
                assert!(
                    exact.abs() - g.abs() < ulp.max(f64::MIN_POSITIVE),
                    "{op} {a:#x} {b:#x}: {g} vs {exact}"
                );
                assert_eq!(g.is_sign_negative(), exact < 0.0, "{op} sign");
            }
        }
    }

    /// Values printed by a real PS2 (ps2autotests `cpu/ee_fpu`, D93).
    #[test]
    fn real_ps2_values() {
        // A far smaller operand is dropped: max - 1 = max, 2^128(1+ulp) - 1.
        assert_eq!(sub(MAX, ONE), MAX);
        assert_eq!(add(0xFFFF_FFFF, ONE), 0xFFFF_FFFF);
        assert_eq!(sub(0x7F80_0001, ONE), 0x7F80_0001);
        assert_eq!(sub(ONE, 0x7F80_0001), 0xFF80_0001);
        // DIV and SQRT round to nearest.
        assert_eq!(div(ONE, 0x3FFF_FFFF), 0x3F00_0001);
        assert_eq!(sqrt(0x3FFF_FFFF), 0x3FB5_04F3);
        assert_eq!(sqrt(MAX), 0x5FB5_04F3);
        assert_eq!(sqrt(0xDEAD_BEEF), 0x4F15_2108);
        assert_eq!(rsqrt(ONE, f(25.0)), 0x3E4C_CCCD);
        // RSQRT last bits from real-PS2 output (D95).
        assert_eq!(rsqrt(f(3.0), f(3.0)), 0x3FDD_B3D7);
        assert_eq!(rsqrt(f(2.0), f(2.0)), 0x3FB5_04F3);
        assert_eq!(rsqrt(MAX, MAX), 0x5FB5_04F2);
        assert_eq!(rsqrt(0xFFFF_FFFF, MAX), 0xDFB5_04F2);
        assert_eq!(rsqrt(ONE, 0x3FFF_FFFF), 0x3F35_04F3);
        assert_eq!(rsqrt(ONE, MAX), 0x1F35_04F3);
        assert_eq!(rsqrt(ONE, 0x7F80_0001), 0x1F80_0000);
        assert_eq!(rsqrt(f(5.0), f(25.0)), ONE);
        assert_eq!(rsqrt(0x3FFF_FFFF, ONE), 0x3FFF_FFFF);
        assert_eq!(rsqrt(0x7F80_0001, ONE), 0x7F80_0001);
        assert_eq!(rsqrt(0, 0), MAX);
        assert_eq!(rsqrt(SIGN, 0), 0xFFFF_FFFF);
        assert_eq!(rsqrt(0, ONE), 0);
        // MAX/MIN on signed zeros.
        assert_eq!(max(SIGN, 0), 0);
        assert_eq!(min(0, SIGN), SIGN);
    }

    /// DIV/SQRT: the nearest float (checked against f64).
    #[test]
    fn div_sqrt_round_to_nearest() {
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let mk = |v: u64| ((v as u32) & 0x807F_FFFF) | (120 + (v >> 40) as u32 % 21) << 23;
            let (a, b) = (mk(x), mk(x.rotate_left(23)));
            let q = (f32::from_bits(a) as f64 / f32::from_bits(b) as f64) as f32;
            assert_eq!(div(a, b), q.to_bits(), "div {a:#x} {b:#x}");
            let r = (f32::from_bits(a & 0x7FFF_FFFF) as f64).sqrt() as f32;
            assert_eq!(sqrt(a), r.to_bits(), "sqrt {a:#x}");
        }
    }
}
