// SPDX-License-Identifier: GPL-3.0-or-later
//
// Derived from ARMSX2 (https://github.com/ARMSX2/ARMSX2, GPL-3.0-or-later),
// commit 2e86b7c172a1487d31661786e0514bbec766a941: the EE FPU unit model in
// `pcsx2/FPU.cpp` (guard-masked adder `fpuGuardMask`/`eeGuardedSum`, adder
// underflow rule in `eeRoundToSingle`, multiplier array `eeMulArray`/
// `eeMulOneUlpLow`/`eeMulRound`, radix-2 SRT divide/square root
// `eeSrtDigit`/`eeDivideSignificand*`/`eeDivide`/`eeSqrtSignificand`) and the
// EFU series in `pcsx2/VUops.cpp` (`VuEfuModel`, coefficient words, term
// order). Reimplemented in integer Rust; see CREDITS.md.
//! The VU elementary function unit (EFU): the ops that write P (D99).
//!
//! The EFU is one FMAC plus the divide/square-root unit, and both are the EE
//! FPU's own hardware, so this module models that hardware more closely than
//! [`pc_port_ir::ps2float`] (whose add/div/sqrt are simpler rounding rules):
//!
//! - **adder** ([`add`]): no guard bits. The smaller operand loses its low
//!   `diff - 1` mantissa bits (`diff` = exponent difference, nothing for
//!   `diff <= 1`, everything for `diff >= 25`), then the exact sum is
//!   truncated. A non-zero result below 2^-126 keeps its 23 truncated
//!   fraction bits with exponent field 0 (the adder has no denormal path);
//! - **multiplier** ([`mul`]): the truncated product, one ULP lower where the
//!   Booth array's unbuilt low columns lose 2^15 and that borrow crosses the
//!   ULP. Not commutative: `ft` (second operand) is the recoded one;
//! - **divide / square root** ([`div`], [`sqrt`]): a radix-2 SRT digit
//!   recurrence with carry-save remainder and no rounding step, so the result
//!   is the truncated quotient/root or one more, decided by the digit
//!   selection — neither truncation nor round-to-nearest;
//! - **series** ([`esin`], [`eatan`], [`eexp`]): the published polynomial
//!   coefficients as f32 words, powers built by multiplying by x² (EEXP: by
//!   x), each term `power × coefficient` (EATAN's first: `c × t`), summed left
//!   to right, the constant term (π/4 or 1.0) added one slot before the last
//!   term. EATAN reduces `atan(x) = π/4 + atan((x − 1) / (x + 1))`; EATANxy /
//!   EATANxz take `atan(b / a)` through `(b − a) / (a + b)`.
//!
//! All 208 real-PS2 lines of ps2autotests `vu/lower/efu` (13 ops × 16 inputs)
//! match bit for bit (checked in Python and in `tests/efu.rs`). The FPU and
//! the VU FMAC still use [`pc_port_ir::ps2float`]; whether they should move to
//! this unit model is open (D99).

use crate::isa::Efu;

const SIGN: u32 = 0x8000_0000;
const MAX: u32 = 0x7FFF_FFFF;
const ONE: u32 = 0x3F80_0000;

/// Biased exponent field.
fn ex(x: u32) -> u32 {
    (x >> 23) & 0xFF
}

/// 24-bit significand with the hidden bit.
fn sig(x: u32) -> u32 {
    0x80_0000 | (x & 0x7F_FFFF)
}

/// Truncates `v · 2^(k − 150)` (v ≠ 0) to a single with sign `s`.
/// Saturates past 0x7FFFFFFF; below 2^-126 gives ±0, or for the adder
/// (`addsub`) the truncated fraction bits with exponent field 0.
fn chop(s: u32, v: u64, k: i32, addsub: bool) -> u32 {
    let p = 63 - v.leading_zeros() as i32;
    let m = if p >= 23 {
        v >> (p - 23)
    } else {
        v << (23 - p)
    } as u32;
    let e = k + p - 23;
    if e > 255 {
        s | MAX
    } else if e < 1 {
        if addsub {
            s | (m & 0x7F_FFFF)
        } else {
            s
        }
    } else {
        s | (e as u32) << 23 | (m & 0x7F_FFFF)
    }
}

/// EFU/FPU adder: `a + b` with the guard-bit mask (see the module docs).
pub fn add(mut a: u32, mut b: u32) -> u32 {
    let diff = ex(a) as i32 - ex(b) as i32;
    if diff >= 25 {
        b &= SIGN;
    } else if diff >= 2 {
        b &= !0u32 << (diff - 1);
    } else if diff <= -25 {
        a &= SIGN;
    } else if diff <= -2 {
        a &= !0u32 << (-diff - 1);
    }
    match (ex(a) == 0, ex(b) == 0) {
        // Exact zeros (denormals are zero): -0 only for -0 + -0.
        (true, true) => return a & b & SIGN,
        (true, false) => return b,
        (false, true) => return a,
        _ => {}
    }
    // Larger magnitude first.
    let (big, small) = if a & MAX >= b & MAX { (a, b) } else { (b, a) };
    let d = ex(big) - ex(small);
    let hi = (sig(big) as u64) << d;
    let lo = sig(small) as u64;
    let v = if (a ^ b) & SIGN == 0 {
        hi + lo
    } else {
        hi - lo
    };
    if v == 0 {
        return 0;
    }
    chop(big & SIGN, v, ex(small) as i32, true)
}

/// `a − b` through [`add`].
pub fn sub(a: u32, b: u32) -> u32 {
    add(a, b ^ SIGN)
}

/// The Booth digit window of `b` for digit `bit`.
fn booth_window(b: u32, bit: u32) -> u32 {
    (if bit == 0 { b << 1 } else { b >> (bit * 2 - 1) }) & 7
}

/// Digit `bit`'s partial product of `a`, 32 bits wide on purpose; a negative
/// digit stays one's complement (its +1 is [`booth_correction`]).
fn booth_partial(a: u32, b: u32, bit: u32) -> u32 {
    let w = booth_window(b, bit);
    let mut a = a.wrapping_shl(bit * 2);
    if w == 3 || w == 4 {
        a = a.wrapping_add(a);
    }
    if (4..=6).contains(&w) {
        a ^= 0u32.wrapping_sub(1 << (bit * 2));
    }
    if (1..=6).contains(&w) {
        a
    } else {
        0
    }
}

/// The +1 a negative digit owes at its weight.
fn booth_correction(b: u32, bit: u32) -> u32 {
    if (4..=6).contains(&booth_window(b, bit)) {
        1 << (bit * 2)
    } else {
        0
    }
}

/// One 3:2 carry-save row: (sum, carry).
fn csa(a: u32, b: u32, c: u32) -> (u32, u32) {
    let u = a ^ b;
    (u ^ c, ((u & c) | (a & b)) << 1)
}

/// The significand product as the multiplier array builds it: the exact
/// product, less 2^15 where the truncated low columns come up short there.
fn mul_array(a: u32, b: u32) -> u64 {
    let full = a as u64 * b as u64;
    let p: [u32; 8] = std::array::from_fn(|i| booth_partial(a, b, i as u32));
    let (s0, c0) = csa(p[1], p[2], p[3]);
    let (s1, c1) = csa(p[4] & !0x7FF, p[5] & !0xFFF, p[6]);
    let hi1 = c1 | booth_correction(b, 6) | (p[5] & 0x800);
    let row7 = p[7] | (p[5] & 0x400).wrapping_add(booth_correction(b, 5));
    let (s2, c2) = csa(p[0], s0, c0);
    let (s3, c3) = csa(row7, s1, hi1);
    let (s4, c4) = csa(c2, s3, c3);
    let (s5, c5) = csa(s2, s4, c4);
    let lo = s5 & !0x7FFF;
    let hi = c5.wrapping_add(booth_correction(b, 7)) & !0x7FFF;
    full - ((lo.wrapping_add(hi) as u64 ^ full) & 0x8000)
}

/// Whether the array's lost 2^15 reaches the truncated result.
fn mul_one_ulp_low(fs: u32, ft: u32) -> bool {
    let (a, b) = (sig(fs), sig(ft));
    let prod = a as u64 * b as u64;
    let k = if prod >> 47 != 0 { 24 } else { 23 };
    if prod & ((1u64 << k) - 1) >= 0x8000 {
        return false; // the tail below the ULP absorbs the borrow
    }
    prod >> k != mul_array(a, b) >> k
}

/// EFU/FPU multiplier: truncated `fs × ft` with the array defect.
pub fn mul(fs: u32, ft: u32) -> u32 {
    let s = (fs ^ ft) & SIGN;
    if ex(fs) == 0 || ex(ft) == 0 {
        return s;
    }
    let v = sig(fs) as u64 * sig(ft) as u64;
    let k = (ex(fs) + ex(ft)) as i32 - 150;
    let w = chop(s, v, k, false);
    let p = 63 - v.leading_zeros() as i32;
    let e = k + p - 23;
    // Above the maximum (saturated, never measured), flushed, or a decrement
    // that would leave the normals: no defect applied.
    let over = e > 255 || (e == 255 && v > 0xFF_FFFFu64 << (p - 23));
    if over || ex(w) == 0 || w & MAX == 0x80_0000 {
        return w;
    }
    if mul_one_ulp_low(fs, ft) {
        w - 1
    } else {
        w
    }
}

/// The SRT selection function: the next digit as (plus, minus) masks.
fn srt_digit(sum: u32, carry: u32) -> (u32, u32) {
    const LOW: u32 = (1 << 24) - 1;
    let est = ((sum & !LOW).wrapping_add(carry) | (sum & LOW)) as i32;
    (
        0u32.wrapping_sub((est >= 1 << 23) as u32),
        0u32.wrapping_sub((est < (!0u32 << 24) as i32) as u32),
    )
}

/// One digit as -1/0/+1 (two's complement).
fn digit_value(plus: u32, minus: u32) -> u32 {
    minus.wrapping_sub(plus)
}

/// One recurrence step: subtract/add `addend` per the current digit, select
/// the next digit (from the un-recompressed pair on a zero digit) and shift.
fn srt_step(rem: (u32, u32), d: (u32, u32), addend: u32) -> ((u32, u32), (u32, u32)) {
    let cur = (rem.0, rem.1.wrapping_sub(d.0));
    let next = csa(cur.0, cur.1, addend);
    let m = d.0 | d.1;
    let sel = ((cur.0 & !m) | (next.0 & m), (cur.1 & !m) | (next.1 & m));
    ((next.0 << 1, next.1 << 1), srt_digit(sel.0, sel.1))
}

/// The quotient of two 24-bit significands as 25 digits (25 bits when
/// `ma >= mb`, 24 when not).
fn div_significand(ma: u32, mb: u32) -> u32 {
    let lt = (ma < mb) as u32;
    // Shortcut (taken from console captures, see the source): when the
    // remainder says so, the truncated quotient is the answer.
    let t2 = ((ma as u64) << 24) / mb as u64;
    let t = if lt != 0 { t2 } else { t2 >> 1 } as u32;
    let rem = (((ma as u64) << (23 + lt)) - t as u64 * mb as u64) as u32;
    let cap = if lt != 0 {
        if mb > 3 << 22 {
            mb - (1 << 22)
        } else {
            1 << 23
        }
    } else {
        1 << 22
    };
    if mb.wrapping_sub(rem) > cap {
        return if lt != 0 { t } else { t << 1 };
    }
    let divisor = mb << 2;
    let mut rem = (ma << 2, 0u32);
    let mut q = 0u32;
    let mut d = (!0u32, 0u32); // +1
    for _ in 0..24 {
        q = (q << 1).wrapping_add(digit_value(d.0, d.1));
        let addend = (!divisor & d.0) | (divisor & d.1);
        (rem, d) = srt_step(rem, d, addend);
    }
    (q << 1).wrapping_add(digit_value(d.0, d.1))
}

/// EFU divide: `a / b`; a zero divisor (denormals are zero) gives
/// `sign(a ^ b) | 0x7FFFFFFF`, a zero dividend a signed zero.
pub fn div(a: u32, b: u32) -> u32 {
    let s = (a ^ b) & SIGN;
    if ex(b) == 0 {
        return s | MAX;
    }
    if ex(a) == 0 {
        return s;
    }
    let mut q = div_significand(sig(a), sig(b));
    let mut e = ex(a) as i32 - ex(b) as i32 + 126;
    if q >= 1 << 24 {
        q >>= 1;
        e += 1;
    }
    if e > 255 {
        s | MAX
    } else if e < 1 {
        s
    } else {
        s | (e as u32) << 23 | (q & 0x7F_FFFF)
    }
}

/// floor(sqrt(v)).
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

/// The root of a placed radicand `m` as a 24-bit significand.
fn sqrt_significand(m: u32) -> u32 {
    let x = (m as u64) << 22;
    let r = isqrt(x);
    if 2 * r + 1 - (x - r * r) > 1 << 23 {
        return r as u32;
    }
    let mut rem = (m, 0u32);
    let mut root = 0u32;
    let mut d = (!0u32, 0u32); // +1
    for i in 0..24 {
        let w = 1u32 << (24 - i);
        let (bp, bm) = (root.wrapping_add(w), root.wrapping_sub(w));
        let addend = (!bp & d.0) | (bm & d.1);
        let any = d.0 | d.1;
        root = (bp.wrapping_add(w) & d.0) | (bm.wrapping_sub(w) & d.1) | (root & !any);
        (rem, d) = srt_step(rem, d, addend);
    }
    // The last digit weighs 2^1, below the root's LSB.
    root = root.wrapping_add(digit_value(d.0, d.1) << 1);
    (root >> 2) & 0xFF_FFFF
}

/// EFU square root of |t| (always positive; ±0 and denormals give +0).
pub fn sqrt(t: u32) -> u32 {
    let e = ex(t);
    if e == 0 {
        return 0;
    }
    let m = sig(t) << if e & 1 != 0 { 1 } else { 2 };
    ((e + 127) >> 1) << 23 | (sqrt_significand(m) & 0x7F_FFFF)
}

/// 1 / d.
fn rcp(d: u32) -> u32 {
    div(ONE, d)
}

/// x² + y² + z², left to right.
fn square_sum(v: [u32; 4]) -> u32 {
    add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2]))
}

/// EATAN series coefficients c1, c3, ..., c15 and π/4 (f32 words).
const ATAN_C: [u32; 8] = [
    0x3F7F_FFF5,
    0xBEAA_A61C,
    0x3E4C_40A6,
    0xBE0E_6C63,
    0x3DC5_77DF,
    0xBD65_01C4,
    0x3CB3_1652,
    0xBB84_D7E7,
];
const ATAN_PI4: u32 = 0x3F49_0FDA;
/// ESIN coefficients of x³, x⁵, x⁷, x⁹.
const SIN_C: [u32; 4] = [0xBE2A_AAA4, 0x3C08_873E, 0xB94F_B21F, 0x362E_9C14];
/// EEXP coefficients of x .. x⁶.
const EXP_C: [u32; 6] = [
    0x3E7F_FFA8,
    0x3D00_07F4,
    0x3B29_D3FF,
    0x3933_E553,
    0x36B6_3510,
    0x3539_61AC,
];

/// π/4 + Σ c_i · t^(2i+1) for the reduced argument t.
fn atan_series(t: u32) -> u32 {
    let tt = mul(t, t);
    let mut tn = mul(tt, t);
    let mut p = add(mul(ATAN_C[0], t), mul(tn, ATAN_C[1]));
    for (i, &c) in ATAN_C.iter().enumerate().skip(2) {
        tn = mul(tn, tt);
        if i == 7 {
            p = add(p, ATAN_PI4);
        }
        p = add(p, mul(tn, c));
    }
    p
}

/// EATAN: atan(x) for x ≥ 0 (other inputs give what the series gives).
pub fn eatan(x: u32) -> u32 {
    atan_series(div(sub(x, ONE), add(x, ONE)))
}

/// EATANxy / EATANxz: atan(b / a).
pub fn eatan_ratio(a: u32, b: u32) -> u32 {
    atan_series(div(sub(b, a), add(a, b)))
}

/// ESIN: x + s3·x³ + s5·x⁵ + s7·x⁷ + s9·x⁹ (meant for |x| ≤ π/2).
pub fn esin(x: u32) -> u32 {
    let xx = mul(x, x);
    let mut xn = mul(xx, x);
    let mut p = add(x, mul(xn, SIN_C[0]));
    for &c in &SIN_C[1..] {
        xn = mul(xn, xx);
        p = add(p, mul(xn, c));
    }
    p
}

/// EEXP: e^-x ≈ 1 / (1 + e1·x + ... + e6·x⁶)⁴.
pub fn eexp(x: u32) -> u32 {
    let mut p = mul(x, EXP_C[0]);
    let mut xn = x;
    for (i, &c) in EXP_C.iter().enumerate().skip(1) {
        xn = mul(xn, x);
        if i == 5 {
            p = add(p, ONE);
        }
        p = add(p, mul(xn, c));
    }
    p = mul(p, p);
    p = mul(p, p);
    rcp(p)
}

/// The P result of `op` on the source vector `v`; scalar ops read lane
/// `fsf`.
pub fn eval(op: Efu, v: [u32; 4], fsf: u8) -> u32 {
    let x = v[fsf as usize & 3];
    match op {
        Efu::Esadd => square_sum(v),
        Efu::Ersadd => rcp(square_sum(v)),
        Efu::Eleng => sqrt(square_sum(v)),
        Efu::Erleng => rcp(sqrt(square_sum(v))),
        Efu::Esum => add(add(add(v[0], v[1]), v[2]), v[3]),
        Efu::Ercpr => rcp(x),
        Efu::Esqrt => sqrt(x),
        Efu::Ersqrt => rcp(sqrt(x)),
        Efu::Esin => esin(x),
        Efu::Eatan => eatan(x),
        Efu::Eexp => eexp(x),
        Efu::Eatanxy => eatan_ratio(v[0], v[1]),
        Efu::Eatanxz => eatan_ratio(v[0], v[2]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adder_guard_mask() {
        // Unlike signs, exponent difference 2: the subtrahend's low bit is
        // masked away first (plain truncation of the exact sum would give
        // 0x3F3FFFFF).
        assert_eq!(sub(0x3F80_0000, 0x3E80_0001), 0x3F40_0000);
        // Difference >= 25: the smaller operand is gone entirely.
        assert_eq!(sub(0x0080_0000, 0x3F00_0000), 0xBF00_0000);
        assert_eq!(add(MAX, 0x3F80_0000), MAX);
        assert_eq!(add(0x8000_0000, 0x8000_0000), SIGN);
        assert_eq!(add(0x3F80_0000, 0xBF80_0000), 0);
        // Saturation and the adder's underflow pattern.
        assert_eq!(add(0x7F80_0000, 0x7F80_0000), MAX);
        assert_eq!(sub(0x0080_0001, 0x0080_0000), 0x0000_0000);
        // 3 · 2^-149: exponent field 0, fraction of 1.5.
        assert_eq!(sub(0x0100_0001, 0x00FF_FFFF), 0x0040_0000);
    }

    #[test]
    fn multiplier_defect_is_not_commutative() {
        // 1.0 × 0x3FFFFFFF comes out one ULP low, 0x3FFFFFFF × 1.0 does not
        // (the same real-PS2 rows D94 fitted).
        assert_eq!(mul(0x3F80_0000, 0x3FFF_FFFF), 0x3FFF_FFFE);
        assert_eq!(mul(0x3FFF_FFFF, 0x3F80_0000), 0x3FFF_FFFF);
        assert_eq!(mul(0x4000_0000, 0x4040_0000), 0x40C0_0000);
        assert_eq!(mul(MAX, MAX), MAX);
        assert_eq!(mul(0x0080_0000, 0x3F00_0000), 0);
    }

    #[test]
    fn divide_and_root_units() {
        assert_eq!(div(0x3F80_0000, 0x4040_0000), 0x3EAA_AAAB); // 1/3
        assert_eq!(div(0x3F80_0000, 0x0000_0000), MAX);
        assert_eq!(div(0x3F80_0000, 0x8000_0000), SIGN | MAX);
        assert_eq!(div(0, 0x4000_0000), 0);
        assert_eq!(sqrt(0x4080_0000), 0x4000_0000); // sqrt 4
        assert_eq!(sqrt(0xC080_0000), 0x4000_0000); // |x|
        assert_eq!(sqrt(0x4000_0000), 0x3FB5_04F3); // sqrt 2
                                                    // Neither truncation nor round-to-nearest (real-PS2 ERCPR/ESQRT).
        assert_eq!(rcp(0x4096_CBE4), 0x3E59_4CB0);
        assert_eq!(sqrt(0x4049_0FDB), 0x3FE2_DFC4);
    }

    #[test]
    fn isqrt_is_floor() {
        for v in [0u64, 1, 2, 3, 4, 15, 16, 17, (1 << 48) - 1, 1 << 47] {
            let r = isqrt(v);
            assert!(r * r <= v && (r + 1) * (r + 1) > v, "{v}");
        }
    }
}
