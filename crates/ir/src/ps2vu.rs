// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared semantics of the PS2 vector-unit "upper" float operations (D51).
//!
//! VU0 macro mode (COP2 instructions of the EE) and the VU1 interpreter use
//! the same lane arithmetic: every lane is a PS2 float handled by
//! [`crate::ps2float`] (no NaN/Inf, truncation, saturation; UNVERIFIED against
//! hardware like D49). This module adds what is vector-specific: operand
//! selection (vector, broadcast lane, I, Q), the outer product permutation and
//! the per-lane destination mask. MAC/status flags are not modelled yet.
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
    /// `OPMSUB` (`acc - fs' * ft'`) when writing fd; see [`outer`].
    Op,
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
    }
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
