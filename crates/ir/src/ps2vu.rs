// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared semantics of the PS2 vector-unit "upper" float operations (D51).
//!
//! VU0 macro mode (COP2 instructions of the EE) and the VU1 interpreter use
//! the same lane arithmetic: every lane is a PS2 float handled by
//! [`crate::ps2float`] (no NaN/Inf, truncation, saturation; UNVERIFIED against
//! hardware like D49). This module adds what is vector-specific: operand
//! selection (vector, broadcast lane, I, Q), the outer product permutation and
//! the per-lane destination mask, and (D54) the MAC/status/clip flags, the
//! divide unit and the conversions.
//!
//! Lane order is x, y, z, w (index 0..3). A destination mask is the 4-bit
//! field of the instruction: x = bit 3, y = bit 2, z = bit 1, w = bit 0.

use crate::ps2float as pf;

/// Four float bit patterns: x, y, z, w.
pub type Vec4 = [u32; 4];

/// Arithmetic kind of an upper operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuArith {
    Add,
    Sub,
    Mul,
    /// `acc + fs * t` (product truncated, then sum truncated).
    Madd,
    /// `acc - fs * t`.
    Msub,
    /// Outer product: `OPMULA` (result `fs' * ft'`) when writing ACC,
    /// `OPMSUB` (`acc - fs' * ft'`) when writing fd; see [`OUTER_FS`].
    Op,
    /// `MAX` / `MINI` (D54): D49 max/min, fd forms only, no MAC flags.
    Max,
    Min,
}

impl VuArith {
    /// Whether the op is an FMAC op that writes the MAC and status flags.
    pub fn sets_flags(self) -> bool {
        !matches!(self, VuArith::Max | VuArith::Min)
    }
}

/// Second operand of an upper operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuSrc {
    /// `ft` lane by lane.
    Vec,
    /// Broadcast of one `ft` lane (0 = x .. 3 = w).
    Bc(u8),
    /// The I register.
    I,
    /// The Q register.
    Q,
}

/// Destination-mask bit of lane `i` (0 = x .. 3 = w).
pub const fn lane_bit(i: usize) -> u8 {
    8 >> i
}

/// The second operand for every lane.
pub fn operand(src: VuSrc, ft: Vec4, i: u32, q: u32) -> Vec4 {
    match src {
        VuSrc::Vec => ft,
        VuSrc::Bc(b) => [ft[b as usize & 3]; 4],
        VuSrc::I => [i; 4],
        VuSrc::Q => [q; 4],
    }
}

/// Lane permutation of the outer product: lane `l` multiplies
/// `fs[OUTER_FS[l]]` by `ft[OUTER_FT[l]]` (x = fs.y·ft.z, y = fs.z·ft.x,
/// z = fs.x·ft.y; w is never written — only dest xyz decodes).
pub const OUTER_FS: [usize; 4] = [1, 2, 0, 3];
pub const OUTER_FT: [usize; 4] = [2, 0, 1, 3];

/// Result of lane `l` for `op` with operands already selected:
/// `s` = fs lane, `t` = operand lane, `a` = ACC lane. For [`VuArith::Op`]
/// the caller passes the permuted lanes (see [`OUTER_FS`]); `opa` = true
/// means OPMULA (product only), false OPMSUB.
pub fn lane(op: VuArith, opa: bool, s: u32, t: u32, a: u32) -> u32 {
    match op {
        VuArith::Add => pf::add(s, t),
        VuArith::Sub => pf::sub(s, t),
        VuArith::Mul => pf::mul(s, t),
        VuArith::Madd => pf::add(a, pf::mul(s, t)),
        VuArith::Msub => pf::sub(a, pf::mul(s, t)),
        VuArith::Op if opa => pf::mul(s, t),
        VuArith::Op => pf::sub(a, pf::mul(s, t)),
        VuArith::Max => pf::max(s, t),
        VuArith::Min => pf::min(s, t),
    }
}

/// O/U flags (`ps2float::FLAG_U` / `FLAG_O`) of the final rounding step of
/// [`lane`] (D54: the product of MADD/MSUB/OPMSUB is ignored); 0 for MAX/MINI.
pub fn lane_ou(op: VuArith, opa: bool, s: u32, t: u32, a: u32) -> u32 {
    const SIGN: u32 = 0x8000_0000;
    match op {
        VuArith::Add => pf::add_flags(s, t).1,
        VuArith::Sub => pf::add_flags(s, t ^ SIGN).1,
        VuArith::Mul => pf::mul_flags(s, t).1,
        VuArith::Op if opa => pf::mul_flags(s, t).1,
        VuArith::Madd => pf::add_flags(a, pf::mul(s, t)).1,
        VuArith::Msub | VuArith::Op => pf::add_flags(a, pf::mul(s, t) ^ SIGN).1,
        VuArith::Max | VuArith::Min => 0,
    }
}

/// MAC flag bits of one lane: Z (bit 3 - l), S (+4), U (+8), O (+12) for
/// lane `l` with result `r` and O/U flags `ou` (D54).
pub fn mac_lane(l: usize, r: u32, ou: u32) -> u32 {
    let b = 3 - l as u32;
    let z = ((r >> 23) & 0xFF == 0) as u32;
    let sg = r >> 31;
    let u = ou & pf::FLAG_U;
    let o = (ou & pf::FLAG_O) >> 1;
    (z << b) | (sg << (b + 4)) | (u << (b + 8)) | (o << (b + 12))
}

/// Status flag after an FMAC op that produced MAC flags `mac`: Z/S/U/O
/// (bits 0..3) replaced, sticky copies (bits 6..9) OR-ed, I/D kept.
pub fn status_fmac(old: u32, mac: u32) -> u32 {
    let n = (mac & 0xF != 0) as u32
        | ((mac & 0xF0 != 0) as u32) << 1
        | ((mac & 0xF00 != 0) as u32) << 2
        | ((mac & 0xF000 != 0) as u32) << 3;
    (old & 0xFF0) | n | (n << 6)
}

/// Status flag after a divide-unit op: I (bit 4) / D (bit 5) replaced,
/// sticky copies (bits 10/11) OR-ed, the rest kept.
pub fn status_div(old: u32, invalid: bool, div0: bool) -> u32 {
    let n = (invalid as u32) << 4 | (div0 as u32) << 5;
    (old & 0xFCF) | n | (n << 6)
}

/// Divide-unit operation (writes Q).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuDiv {
    /// `Q = fs.fsf / ft.ftf`.
    Div,
    /// `Q = sqrt(ft.ftf)` (of |x|).
    Sqrt,
    /// `Q = fs.fsf / sqrt(ft.ftf)`.
    Rsqrt,
}

/// (Q, invalid, divide-by-zero) of a divide-unit op on the selected lanes
/// `s` = fs.fsf (unused for SQRT) and `t` = ft.ftf (D54).
pub fn div_unit(op: VuDiv, s: u32, t: u32) -> (u32, bool, bool) {
    let zero = |x: u32| (x >> 23) & 0xFF == 0;
    let neg = !zero(t) && t >> 31 != 0;
    match op {
        VuDiv::Div => (pf::div(s, t), zero(t) && zero(s), zero(t) && !zero(s)),
        VuDiv::Sqrt => (pf::sqrt(t), neg, false),
        VuDiv::Rsqrt => (
            pf::rsqrt(s, t),
            neg || (zero(t) && zero(s)),
            zero(t) && !zero(s),
        ),
    }
}

/// Fixed-point scales of ITOF/FTOI (index = the low 2 bits of the code).
pub const FIX_SHIFTS: [u32; 4] = [0, 4, 12, 15];

/// `ITOFn`: integer with `n` fraction bits → float (cvt.s.w, then an exact
/// multiply by 2^-n). A non-zero cvt.s.w result has an exponent of at
/// least 127, so the multiply is a plain exponent decrement (D105; same
/// values as `itof_generic` in the tests).
#[inline]
pub fn itof(x: u32, n: u32) -> u32 {
    let f = pf::cvt_s_w(x);
    if f == 0 {
        0
    } else {
        f - (n << 23)
    }
}

/// `FTOIn`: float × 2^n → integer toward zero, saturating. The scaling by
/// 2^n is folded into the conversion's exponent (D105; a product that
/// would saturate converts to the saturated integer either way).
#[inline]
pub fn ftoi(x: u32, n: u32) -> u32 {
    let e = ((x >> 23) & 0xFF) as i32;
    if e == 0 {
        return 0;
    }
    let ue = e - 127 + n as i32;
    if ue < 0 {
        return 0;
    }
    let neg = x & 0x8000_0000 != 0;
    if ue >= 31 {
        return if neg { 0x8000_0000 } else { 0x7FFF_FFFF };
    }
    let m = (x & 0x7F_FFFF) | 0x80_0000;
    let mag = if ue <= 23 {
        m >> (23 - ue)
    } else {
        m << (ue - 23)
    };
    if neg {
        mag.wrapping_neg()
    } else {
        mag
    }
}

/// Six new clip bits of `CLIPw.xyz fs, ft`: bit 0 +x (fs.x > |ft.w|), 1 −x
/// (fs.x < −|ft.w|), 2/3 y, 4/5 z (D49 compare order).
pub fn clip_bits(fs: Vec4, w: u32) -> u32 {
    let pos = w & 0x7FFF_FFFF;
    let neg = pos | 0x8000_0000;
    (0..3).fold(0, |acc, l| {
        acc | (pf::c_lt(pos, fs[l]) as u32) << (2 * l)
            | (pf::c_lt(fs[l], neg) as u32) << (2 * l + 1)
    })
}

/// Clip flag after a CLIP: the old judgements shift up by 6 (24 bits kept).
pub fn clip_update(old: u32, bits: u32) -> u32 {
    ((old << 6) | bits) & 0xFF_FFFF
}

/// Full upper operation with flags: (result lanes before masking, MAC flag).
/// The MAC flag covers only the lanes in `dest`; MAX/MINI give 0.
#[allow(clippy::too_many_arguments)]
pub fn compute_flags(
    op: VuArith,
    src: VuSrc,
    to_acc: bool,
    dest: u8,
    fs: Vec4,
    ft: Vec4,
    acc: Vec4,
    i: u32,
    q: u32,
) -> (Vec4, u32) {
    let r = compute(op, src, to_acc, fs, ft, acc, i, q);
    if !op.sets_flags() {
        return (r, 0);
    }
    let t = operand(src, ft, i, q);
    let mac = (0..4)
        .filter(|&l| dest & lane_bit(l) != 0)
        .map(|l| {
            let ou = if op == VuArith::Op {
                lane_ou(op, to_acc, fs[OUTER_FS[l]], ft[OUTER_FT[l]], acc[l])
            } else {
                lane_ou(op, to_acc, fs[l], t[l], acc[l])
            };
            mac_lane(l, r[l], ou)
        })
        .fold(0, |a, b| a | b);
    (r, mac)
}

/// Full upper operation on all four lanes (before masking). `to_acc` selects
/// the ACC-writing form (ADDA, …, OPMULA).
#[allow(clippy::too_many_arguments)]
pub fn compute(
    op: VuArith,
    src: VuSrc,
    to_acc: bool,
    fs: Vec4,
    ft: Vec4,
    acc: Vec4,
    i: u32,
    q: u32,
) -> Vec4 {
    let t = operand(src, ft, i, q);
    std::array::from_fn(|l| {
        if op == VuArith::Op {
            lane(op, to_acc, fs[OUTER_FS[l]], ft[OUTER_FT[l]], acc[l])
        } else {
            lane(op, to_acc, fs[l], t[l], acc[l])
        }
    })
}

/// Lanes of `new` selected by `dest`, the others from `old`.
pub fn merge(old: Vec4, new: Vec4, dest: u8) -> Vec4 {
    std::array::from_fn(|l| {
        if dest & lane_bit(l) != 0 {
            new[l]
        } else {
            old[l]
        }
    })
}

/// Lanes from the two 64-bit halves (`lo` = x | y << 32, `hi` = z | w << 32).
pub fn from_halves(lo: u64, hi: u64) -> Vec4 {
    [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32]
}

/// The two 64-bit halves of a vector.
pub fn to_halves(v: Vec4) -> (u64, u64) {
    (
        v[0] as u64 | (v[1] as u64) << 32,
        v[2] as u64 | (v[3] as u64) << 32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ITOF/FTOI as composed before D105 (conversion and an explicit
    /// multiply): the oracle of [`itof`] / [`ftoi`].
    fn itof_generic(x: u32, n: u32) -> u32 {
        let f = pf::cvt_s_w(x);
        if n == 0 {
            f
        } else {
            pf::mul(f, (127 - n) << 23)
        }
    }
    fn ftoi_generic(x: u32, n: u32) -> u32 {
        let f = if n == 0 {
            x
        } else {
            pf::mul(x, (127 + n) << 23)
        };
        pf::cvt_w_s(f)
    }

    /// D105: the folded ITOF/FTOI equal the composed forms on every
    /// exponent and random significands, all four scales.
    #[test]
    fn fast_itof_ftoi_equal_generic() {
        let mut r: u64 = 0xD105_0000_ABCD_1234;
        for k in 0..2_000_000u32 {
            r ^= r << 13;
            r ^= r >> 7;
            r ^= r << 17;
            let x = match k % 4 {
                0 => r as u32,
                // Every exponent, both signs.
                1 => (k / 4 % 512) << 23 | (r as u32 & 0x7F_FFFF),
                2 => (r as u32) >> (r >> 59),
                _ => [0, 1, 0x8000_0000, 0x7FFF_FFFF, 0xFFFF_FFFF, 0x4F00_0000][k as usize / 4 % 6],
            };
            for n in FIX_SHIFTS {
                assert_eq!(itof(x, n), itof_generic(x, n), "itof {x:#x} {n}");
                assert_eq!(ftoi(x, n), ftoi_generic(x, n), "ftoi {x:#x} {n}");
            }
        }
    }

    const ONE: u32 = 0x3F80_0000;
    const TWO: u32 = 0x4000_0000;
    const THREE: u32 = 0x4040_0000;

    #[test]
    fn halves_round_trip() {
        let v = [1, 2, 3, 4];
        let (lo, hi) = to_halves(v);
        assert_eq!((lo, hi), (0x2_0000_0001, 0x4_0000_0003));
        assert_eq!(from_halves(lo, hi), v);
    }

    #[test]
    fn broadcast_and_mask() {
        let ft = [10, 11, 12, 13];
        assert_eq!(operand(VuSrc::Bc(2), ft, 0, 0), [12; 4]);
        assert_eq!(operand(VuSrc::I, ft, 7, 8), [7; 4]);
        assert_eq!(operand(VuSrc::Q, ft, 7, 8), [8; 4]);
        // dest .xw = 0b1001
        assert_eq!(merge([1, 2, 3, 4], [5, 6, 7, 8], 0b1001), [5, 2, 3, 8]);
    }

    #[test]
    fn outer_product_is_cross_product() {
        // (1, 0, 0) x (0, 1, 0) = (0, 0, 1): OPMULA then OPMSUB with swapped
        // operands gives a x b = a.yzx * b.zxy - b.yzx * a.zxy.
        let a = [ONE, 0, 0, 0];
        let b = [0, ONE, 0, 0];
        let acc = compute(VuArith::Op, VuSrc::Vec, true, a, b, [0; 4], 0, 0);
        let c = compute(VuArith::Op, VuSrc::Vec, false, b, a, acc, 0, 0);
        assert_eq!(&c[..3], &[0, 0, ONE]);
        // (2, 3, 1) x (1, 2, 3) = (3*3 - 1*2, 1*1 - 2*3, 2*2 - 3*1) = (7, -5, 1)
        let a = [TWO, THREE, ONE, 0];
        let b = [ONE, TWO, THREE, 0];
        let acc = compute(VuArith::Op, VuSrc::Vec, true, a, b, [0; 4], 0, 0);
        let c = compute(VuArith::Op, VuSrc::Vec, false, b, a, acc, 0, 0);
        assert_eq!(&c[..3], &[0x40E0_0000, 0xC0A0_0000, ONE]);
    }

    #[test]
    fn flags_known_values() {
        const MAX: u32 = 0x7FFF_FFFF; // D49 max (exponent 255 is ordinary)
                                      // x: 1 - 1 = 0 (Z), y: -2 * 1 (S), z: max * 2 (O), w: tiny * tiny (U + Z).
        let tiny = 0x0080_0000; // min normal
        let (r, mac) = compute_flags(
            VuArith::Mul,
            VuSrc::Vec,
            false,
            0b0111,
            [0, 0xC000_0000, MAX, tiny],
            [ONE, ONE, TWO, tiny],
            [0; 4],
            0,
            0,
        );
        assert_eq!(r[2], MAX);
        // lane x not in dest → no bits; y: S (bit 4 + 2); z: O (bit 12 + 1);
        // w: Z (bit 0) + U (bit 8).
        assert_eq!(mac, 1 << 6 | 1 << 13 | 1 | 1 << 8);
        let st = status_fmac(0b11_0000, mac);
        assert_eq!(st, 0b11_0000 | 0b1111 | 0b1111 << 6);
        // A zero-free op clears the non-sticky bits, keeps sticky + I/D.
        assert_eq!(status_fmac(st, 0), 0b11_0000 | 0b1111 << 6);
        assert_eq!(status_div(0, false, true), 1 << 5 | 1 << 11);
        assert_eq!(
            status_div(1 << 11 | 1 << 5, true, false),
            1 << 4 | 1 << 10 | 1 << 11
        );
    }

    #[test]
    fn divide_unit_and_conversions() {
        assert_eq!(
            div_unit(VuDiv::Div, THREE, TWO),
            (0x3FC0_0000, false, false)
        );
        assert_eq!(div_unit(VuDiv::Div, ONE, 0), (0x7FFF_FFFF, false, true));
        assert!(div_unit(VuDiv::Div, 0, 0).1);
        assert_eq!(div_unit(VuDiv::Sqrt, 0, 0xC080_0000), (TWO, true, false)); // sqrt(|-4|)
        assert_eq!(
            div_unit(VuDiv::Rsqrt, ONE, 0x4080_0000),
            (0x3F00_0000, false, false)
        );
        assert_eq!(itof(3 << 4, 4), THREE);
        assert_eq!(itof(0xFFFF_FFFE, 0), 0xC000_0000);
        assert_eq!(ftoi(0x3FC0_0000, 0), 1); // 1.5 → 1
        assert_eq!(ftoi(0x3FC0_0000, 12), 0x1800); // 1.5 · 4096
        assert_eq!(ftoi(0xC040_0000, 15), (-3i32 << 15) as u32);
        assert_eq!(ftoi(0x7FFF_FFFF, 4), 0x7FFF_FFFF);
    }

    #[test]
    fn clip_judgements() {
        // |w| = 2: x = 3 > 2 (+x), y = -3 < -2 (-y), z = 2 (inside).
        let b = clip_bits([THREE, 0xC040_0000, TWO, 0], 0xC000_0000);
        assert_eq!(b, 0b00_10_01);
        assert_eq!(
            clip_update(0xFF_FFC0 | 1, b),
            (0xFF_FFC1 << 6 | b) & 0xFF_FFFF
        );
    }

    #[test]
    fn madd_uses_acc() {
        let r = compute(
            VuArith::Madd,
            VuSrc::Bc(0),
            false,
            [TWO; 4],
            [THREE, 0, 0, 0],
            [ONE; 4],
            0,
            0,
        );
        assert_eq!(r, [0x40E0_0000; 4]); // 1 + 2 * 3 = 7
    }
}
