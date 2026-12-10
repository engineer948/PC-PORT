// SPDX-License-Identifier: GPL-3.0-or-later
//! R5900 MMI part 2 (DECISIONS D66): permutes/packs/abs, halfword/word
//! shifts, the multiply/divide/multiply-add lane ops on the 128-bit HI/LO
//! pair, PMFHL.SLW/SH and the SA register (MFSA/MTSA/MTSAB/MTSAH/QFSRV).
//! This module is the oracle semantics; the lifter builds the same in IR.
//!
//! Values are 128-bit (`u128`): a GPR is `lo64 | hi64 << 64` (D30), the HI/LO
//! pair is `LO | LO1 << 64` and `HI | HI1 << 64` (D36). Lanes are numbered
//! from bit 0: word `k` = bits `32k..32k+31`, halfword `k` = bits `16k..`.
//!
//! Encodings (sub-op in bits 10..6 of MMI0..3, funct for the rest) were
//! cross-checked against the ghidra-emotionengine SLEIGH spec (Apache-2.0,
//! facts only, CREDITS.md); PMULTW is missing there and follows PMULTUW's
//! slot in MMI2. Semantics are not taken from that spec (D65).

/// `rd = f(rs, rt)` 128-bit ops without HI/LO or SA. "Unary" ops read rt
/// only (their rs field is ignored).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pperm {
    Pextlw,
    Pextlh,
    Pextlb,
    Pextuw,
    Pextuh,
    Pextub,
    Ppacw,
    Ppach,
    Ppacb,
    Pext5,
    Ppac5,
    Pinth,
    Pinteh,
    Pcpyld,
    Pcpyud,
    Pcpyh,
    Pexch,
    Pexcw,
    Pexeh,
    Pexew,
    Prevh,
    Prot3w,
    Pabsw,
    Pabsh,
    Padsbh,
    Psllvw,
    Psrlvw,
    Psravw,
}

pub const ALL_PERM: [Pperm; 28] = {
    use Pperm::*;
    [
        Pextlw, Pextlh, Pextlb, Pextuw, Pextuh, Pextub, Ppacw, Ppach, Ppacb, Pext5, Ppac5, Pinth,
        Pinteh, Pcpyld, Pcpyud, Pcpyh, Pexch, Pexcw, Pexeh, Pexew, Prevh, Prot3w, Pabsw, Pabsh,
        Padsbh, Psllvw, Psrlvw, Psravw,
    ]
};

/// Immediate shifts `rd = rt op sa` per halfword (amount `sa & 15`) or per
/// word (amount `sa`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pshift {
    Psllh,
    Psrlh,
    Psrah,
    Psllw,
    Psrlw,
    Psraw,
}

pub const ALL_SHIFT: [Pshift; 6] = {
    use Pshift::*;
    [Psllh, Psrlh, Psrah, Psllw, Psrlw, Psraw]
};

/// Ops on the 128-bit HI/LO pair (and possibly rd).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Philo {
    Pmultw,
    Pmultuw,
    Pmaddw,
    Pmadduw,
    Pmsubw,
    Pdivw,
    Pdivuw,
    Pdivbw,
    Pmulth,
    Pmaddh,
    Pmsubh,
    Phmadh,
    Phmsbh,
    Pmfhi,
    Pmflo,
    Pmthi,
    Pmtlo,
}

pub const ALL_HILO: [Philo; 17] = {
    use Philo::*;
    [
        Pmultw, Pmultuw, Pmaddw, Pmadduw, Pmsubw, Pdivw, Pdivuw, Pdivbw, Pmulth, Pmaddh, Pmsubh,
        Phmadh, Phmsbh, Pmfhi, Pmflo, Pmthi, Pmtlo,
    ]
};

const MMI0: u32 = 0x08;
const MMI1: u32 = 0x28;
const MMI2: u32 = 0x09;
const MMI3: u32 = 0x29;

/// (MMI funct, sub-op in bits 10..6).
pub fn perm_encoding(op: Pperm) -> (u32, u32) {
    use Pperm::*;
    match op {
        Pextlw => (MMI0, 0x12),
        Ppacw => (MMI0, 0x13),
        Pextlh => (MMI0, 0x16),
        Ppach => (MMI0, 0x17),
        Pextlb => (MMI0, 0x1A),
        Ppacb => (MMI0, 0x1B),
        Pext5 => (MMI0, 0x1E),
        Ppac5 => (MMI0, 0x1F),
        Pabsw => (MMI1, 0x01),
        Padsbh => (MMI1, 0x04),
        Pabsh => (MMI1, 0x05),
        Pextuw => (MMI1, 0x12),
        Pextuh => (MMI1, 0x16),
        Pextub => (MMI1, 0x1A),
        Psllvw => (MMI2, 0x02),
        Psrlvw => (MMI2, 0x03),
        Pinth => (MMI2, 0x0A),
        Pcpyld => (MMI2, 0x0E),
        Pexeh => (MMI2, 0x1A),
        Prevh => (MMI2, 0x1B),
        Pexew => (MMI2, 0x1E),
        Prot3w => (MMI2, 0x1F),
        Psravw => (MMI3, 0x03),
        Pinteh => (MMI3, 0x0A),
        Pcpyud => (MMI3, 0x0E),
        Pexch => (MMI3, 0x1A),
        Pcpyh => (MMI3, 0x1B),
        Pexcw => (MMI3, 0x1E),
    }
}

/// (MMI funct, sub-op in bits 10..6).
pub fn hilo_encoding(op: Philo) -> (u32, u32) {
    use Philo::*;
    match op {
        Pmaddw => (MMI2, 0x00),
        Pmsubw => (MMI2, 0x04),
        Pmfhi => (MMI2, 0x08),
        Pmflo => (MMI2, 0x09),
        Pmultw => (MMI2, 0x0C),
        Pdivw => (MMI2, 0x0D),
        Pmaddh => (MMI2, 0x10),
        Phmadh => (MMI2, 0x11),
        Pmsubh => (MMI2, 0x14),
        Phmsbh => (MMI2, 0x15),
        Pmulth => (MMI2, 0x1C),
        Pdivbw => (MMI2, 0x1D),
        Pmadduw => (MMI3, 0x00),
        Pmthi => (MMI3, 0x08),
        Pmtlo => (MMI3, 0x09),
        Pmultuw => (MMI3, 0x0C),
        Pdivuw => (MMI3, 0x0D),
    }
}

/// MMI funct of an immediate shift (sa field = amount).
pub fn shift_funct(op: Pshift) -> u32 {
    match op {
        Pshift::Psllh => 0x34,
        Pshift::Psrlh => 0x36,
        Pshift::Psrah => 0x37,
        Pshift::Psllw => 0x3C,
        Pshift::Psrlw => 0x3E,
        Pshift::Psraw => 0x3F,
    }
}

/// Sub-op of QFSRV in MMI1.
pub const QFSRV_ENC: (u32, u32) = (MMI1, 0x1B);

pub fn perm_from_encoding(funct: u32, sub: u32) -> Option<Pperm> {
    ALL_PERM
        .into_iter()
        .find(|&op| perm_encoding(op) == (funct, sub))
}

pub fn hilo_from_encoding(funct: u32, sub: u32) -> Option<Philo> {
    ALL_HILO
        .into_iter()
        .find(|&op| hilo_encoding(op) == (funct, sub))
}

pub fn shift_from_funct(funct: u32) -> Option<Pshift> {
    ALL_SHIFT.into_iter().find(|&op| shift_funct(op) == funct)
}

/// Unary perms read only rt; `pcpyh rd, rt` etc.
pub fn perm_is_unary(op: Pperm) -> bool {
    use Pperm::*;
    matches!(
        op,
        Pext5 | Ppac5 | Pcpyh | Pexch | Pexcw | Pexeh | Pexew | Prevh | Prot3w | Pabsw | Pabsh
    )
}

/// HI/LO ops: (reads rs, reads rt, writes rd). PMTHI/PMTLO read rs; PMFHI/
/// PMFLO write rd only; divides write HI/LO only.
pub fn hilo_operands(op: Philo) -> (bool, bool, bool) {
    use Philo::*;
    match op {
        Pmfhi | Pmflo => (false, false, true),
        Pmthi | Pmtlo => (true, false, false),
        Pdivw | Pdivuw | Pdivbw => (true, true, false),
        _ => (true, true, true),
    }
}

pub fn perm_name(op: Pperm) -> &'static str {
    use Pperm::*;
    match op {
        Pextlw => "pextlw",
        Pextlh => "pextlh",
        Pextlb => "pextlb",
        Pextuw => "pextuw",
        Pextuh => "pextuh",
        Pextub => "pextub",
        Ppacw => "ppacw",
        Ppach => "ppach",
        Ppacb => "ppacb",
        Pext5 => "pext5",
        Ppac5 => "ppac5",
        Pinth => "pinth",
        Pinteh => "pinteh",
        Pcpyld => "pcpyld",
        Pcpyud => "pcpyud",
        Pcpyh => "pcpyh",
        Pexch => "pexch",
        Pexcw => "pexcw",
        Pexeh => "pexeh",
        Pexew => "pexew",
        Prevh => "prevh",
        Prot3w => "prot3w",
        Pabsw => "pabsw",
        Pabsh => "pabsh",
        Padsbh => "padsbh",
        Psllvw => "psllvw",
        Psrlvw => "psrlvw",
        Psravw => "psravw",
    }
}

pub fn shift_name(op: Pshift) -> &'static str {
    match op {
        Pshift::Psllh => "psllh",
        Pshift::Psrlh => "psrlh",
        Pshift::Psrah => "psrah",
        Pshift::Psllw => "psllw",
        Pshift::Psrlw => "psrlw",
        Pshift::Psraw => "psraw",
    }
}

pub fn hilo_name(op: Philo) -> &'static str {
    use Philo::*;
    match op {
        Pmultw => "pmultw",
        Pmultuw => "pmultuw",
        Pmaddw => "pmaddw",
        Pmadduw => "pmadduw",
        Pmsubw => "pmsubw",
        Pdivw => "pdivw",
        Pdivuw => "pdivuw",
        Pdivbw => "pdivbw",
        Pmulth => "pmulth",
        Pmaddh => "pmaddh",
        Pmsubh => "pmsubh",
        Phmadh => "phmadh",
        Phmsbh => "phmsbh",
        Pmfhi => "pmfhi",
        Pmflo => "pmflo",
        Pmthi => "pmthi",
        Pmtlo => "pmtlo",
    }
}

// ---- lane helpers on u128 ----

/// Lane `k` of width `bits` (zero-extended).
pub fn get(v: u128, bits: u32, k: u32) -> u128 {
    (v >> (bits * k)) & (u128::MAX >> (128 - bits))
}

/// Builds a value from lanes (lane 0 first), each masked to `bits`.
pub fn from_lanes(bits: u32, lanes: impl IntoIterator<Item = u128>) -> u128 {
    let m = u128::MAX >> (128 - bits);
    lanes
        .into_iter()
        .enumerate()
        .fold(0, |acc, (k, x)| acc | (x & m) << (bits * k as u32))
}

fn w(v: u128, k: u32) -> u32 {
    get(v, 32, k) as u32
}
fn h(v: u128, k: u32) -> u16 {
    get(v, 16, k) as u16
}

/// Interleave: result lanes `t0, s0, t1, s1, ..` from the lanes of the
/// 64-bit half `half` (0 = low, 1 = high) of rt (`t`) and rs (`s`).
fn interleave(bits: u32, rs: u128, rt: u128, half: u32) -> u128 {
    let n = 64 / bits;
    from_lanes(
        bits,
        (0..n).flat_map(|k| [get(rt, bits, half * n + k), get(rs, bits, half * n + k)]),
    )
}

/// Pack: the even lanes of rt (low 64 bits of rd), then those of rs.
fn pack(bits: u32, rs: u128, rt: u128) -> u128 {
    let n = 64 / bits;
    from_lanes(
        bits,
        (0..n)
            .map(|k| get(rt, bits, 2 * k))
            .chain((0..n).map(|k| get(rs, bits, 2 * k))),
    )
}

/// Reorders the halfwords (or words) of each 64-bit half by `idx`
/// (result lane j = source lane idx[j] of the same half).
fn shuffle(bits: u32, v: u128, idx: &[u32]) -> u128 {
    let n = idx.len() as u32;
    from_lanes(
        bits,
        (0..2).flat_map(|half| idx.iter().map(move |&i| get(v, bits, half * n + i))),
    )
}

/// The `rd = f(rs, rt)` result of a [`Pperm`] op.
pub fn perm(op: Pperm, rs: u128, rt: u128) -> u128 {
    use Pperm::*;
    match op {
        Pextlw => interleave(32, rs, rt, 0),
        Pextlh => interleave(16, rs, rt, 0),
        Pextlb => interleave(8, rs, rt, 0),
        Pextuw => interleave(32, rs, rt, 1),
        Pextuh => interleave(16, rs, rt, 1),
        Pextub => interleave(8, rs, rt, 1),
        Ppacw => pack(32, rs, rt),
        Ppach => pack(16, rs, rt),
        Ppacb => pack(8, rs, rt),
        // 1-5-5-5 (A B G R, R in bits 4..0) → 8-8-8-8 with the 5 bits at the
        // top of each byte (A at bit 31), low bits 0.
        Pext5 => from_lanes(
            32,
            (0..4).map(|k| {
                let x = w(rt, k);
                ((x & 0x1F) << 3
                    | (x >> 5 & 0x1F) << 11
                    | (x >> 10 & 0x1F) << 19
                    | (x >> 15 & 1) << 31) as u128
            }),
        ),
        Ppac5 => from_lanes(
            32,
            (0..4).map(|k| {
                let x = w(rt, k);
                ((x >> 3 & 0x1F) | (x >> 11 & 0x1F) << 5 | (x >> 19 & 0x1F) << 10 | (x >> 31) << 15)
                    as u128
            }),
        ),
        // rd.h = t0 s4 t1 s5 t2 s6 t3 s7.
        Pinth => from_lanes(
            16,
            (0..4).flat_map(|k| [h(rt, k) as u128, h(rs, k + 4) as u128]),
        ),
        // rd.h = t0 s0 t2 s2 t4 s4 t6 s6.
        Pinteh => from_lanes(
            16,
            (0..4).flat_map(|k| [h(rt, 2 * k) as u128, h(rs, 2 * k) as u128]),
        ),
        Pcpyld => (rt & u64::MAX as u128) | rs << 64,
        Pcpyud => rs >> 64 | (rt >> 64) << 64,
        Pcpyh => shuffle(16, rt, &[0, 0, 0, 0]),
        Pexch => shuffle(16, rt, &[0, 2, 1, 3]),
        Pexeh => shuffle(16, rt, &[2, 1, 0, 3]),
        Prevh => shuffle(16, rt, &[3, 2, 1, 0]),
        Pexcw => from_lanes(32, [0, 2, 1, 3].map(|k| w(rt, k) as u128)),
        Pexew => from_lanes(32, [2, 1, 0, 3].map(|k| w(rt, k) as u128)),
        Prot3w => from_lanes(32, [1, 2, 0, 3].map(|k| w(rt, k) as u128)),
        // |x|, with the most negative value saturating to the maximum.
        Pabsw => from_lanes(
            32,
            (0..4).map(|k| {
                let x = w(rt, k) as i32;
                x.checked_abs().unwrap_or(i32::MAX) as u32 as u128
            }),
        ),
        Pabsh => from_lanes(
            16,
            (0..8).map(|k| {
                let x = h(rt, k) as i16;
                x.checked_abs().unwrap_or(i16::MAX) as u16 as u128
            }),
        ),
        // Halfwords 0..3: rs - rt; 4..7: rs + rt (wrapping).
        Padsbh => from_lanes(
            16,
            (0..8).map(|k| {
                let (a, b) = (h(rs, k), h(rt, k));
                (if k < 4 {
                    a.wrapping_sub(b)
                } else {
                    a.wrapping_add(b)
                }) as u128
            }),
        ),
        // Per 64-bit half: word 0 of rt shifted by word 0 of rs (& 31), the
        // 32-bit result sign-extended to 64 bits.
        Psllvw | Psrlvw | Psravw => from_lanes(
            64,
            [0, 2].map(|k| {
                let (x, s) = (w(rt, k), w(rs, k) & 31);
                let r = match op {
                    Psllvw => x << s,
                    Psrlvw => x >> s,
                    _ => ((x as i32) >> s) as u32,
                };
                r as i32 as i64 as u64 as u128
            }),
        ),
    }
}

/// `rd = rt op sa` for an immediate MMI shift.
pub fn shift(op: Pshift, rt: u128, sa: u8) -> u128 {
    let (bits, s) = match op {
        Pshift::Psllh | Pshift::Psrlh | Pshift::Psrah => (16, (sa & 15) as u32),
        _ => (32, (sa & 31) as u32),
    };
    from_lanes(
        bits,
        (0..128 / bits).map(|k| {
            let x = get(rt, bits, k);
            match op {
                Pshift::Psllh | Pshift::Psllw => x << s,
                Pshift::Psrlh | Pshift::Psrlw => x >> s,
                // Arithmetic: sign-extend the lane to 64 bits first.
                _ => ((((x as u64) << (64 - bits)) as i64 >> (64 - bits + s)) as u64) as u128,
            }
        }),
    )
}

/// The result of a [`Philo`] op: the new 128-bit LO and HI, and rd (None =
/// rd is not written).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HiLo {
    pub rd: Option<u128>,
    pub lo: u128,
    pub hi: u128,
}

fn sx32(x: u32) -> u64 {
    x as i32 as i64 as u64
}

/// Signed 32-bit divide with the R5900 DIV rules (divide by zero: quotient
/// `a < 0 ? 1 : -1`, remainder `a`, UNVERIFIED as for DIV; MIN / -1 = MIN
/// rem 0).
pub fn sdiv32(a: i32, b: i32) -> (i32, i32) {
    if b == 0 {
        (if a < 0 { 1 } else { -1 }, a)
    } else {
        (a.wrapping_div(b), a.wrapping_rem(b))
    }
}

/// Unsigned 32-bit divide (by zero: quotient all ones, remainder `a`).
pub fn udiv32(a: u32, b: u32) -> (u32, u32) {
    match (a.checked_div(b), a.checked_rem(b)) {
        (Some(q), Some(r)) => (q, r),
        _ => (u32::MAX, a),
    }
}

/// A [`Philo`] op on rs, rt and the current 128-bit LO/HI.
pub fn hilo(op: Philo, rs: u128, rt: u128, lo: u128, hi: u128) -> HiLo {
    use Philo::*;
    match op {
        Pmfhi => HiLo {
            rd: Some(hi),
            lo,
            hi,
        },
        Pmflo => HiLo {
            rd: Some(lo),
            lo,
            hi,
        },
        Pmthi => HiLo {
            rd: None,
            lo,
            hi: rs,
        },
        Pmtlo => HiLo {
            rd: None,
            lo: rs,
            hi,
        },
        // Word pipelines: pipe i uses word 2i of rs/rt and the low words of
        // LO/HI half i; LO/HI half i = sign-extended low/high word of the
        // 64-bit result, rd half i = the 64-bit result.
        Pmultw | Pmultuw | Pmaddw | Pmadduw | Pmsubw => {
            let mut out = HiLo {
                rd: Some(0),
                lo: 0,
                hi: 0,
            };
            for i in 0..2 {
                let (a, b) = (w(rs, 2 * i), w(rt, 2 * i));
                let prod = if matches!(op, Pmultuw | Pmadduw) {
                    a as u64 * b as u64
                } else {
                    (a as i32 as i64 * b as i32 as i64) as u64
                };
                let acc = (w(hi, 2 * i) as u64) << 32 | w(lo, 2 * i) as u64;
                let r = match op {
                    Pmaddw | Pmadduw => acc.wrapping_add(prod),
                    Pmsubw => acc.wrapping_sub(prod),
                    _ => prod,
                };
                let s = 64 * i;
                out.lo |= (sx32(r as u32) as u128) << s;
                out.hi |= (sx32((r >> 32) as u32) as u128) << s;
                out.rd = out.rd.map(|d| d | (r as u128) << s);
            }
            out
        }
        Pdivw | Pdivuw => {
            let (mut nl, mut nh) = (0u128, 0u128);
            for i in 0..2 {
                let (a, b) = (w(rs, 2 * i), w(rt, 2 * i));
                let (q, r) = if op == Pdivw {
                    let (q, r) = sdiv32(a as i32, b as i32);
                    (q as u32, r as u32)
                } else {
                    udiv32(a, b)
                };
                nl |= (sx32(q) as u128) << (64 * i);
                nh |= (sx32(r) as u128) << (64 * i);
            }
            HiLo {
                rd: None,
                lo: nl,
                hi: nh,
            }
        }
        // Each word of rs divided by halfword 0 of rt (signed); LO word k =
        // quotient, HI word k = remainder.
        Pdivbw => {
            let b = h(rt, 0) as i16 as i32;
            let qr: Vec<(i32, i32)> = (0..4).map(|k| sdiv32(w(rs, k) as i32, b)).collect();
            HiLo {
                rd: None,
                lo: from_lanes(32, qr.iter().map(|&(q, _)| q as u32 as u128)),
                hi: from_lanes(32, qr.iter().map(|&(_, r)| r as u32 as u128)),
            }
        }
        Pmulth | Pmaddh | Pmsubh | Phmadh | Phmsbh => {
            let p: Vec<i32> = (0..8)
                .map(|k| h(rs, k) as i16 as i32 * h(rt, k) as i16 as i32)
                .collect();
            // Destination of product k: LO/HI word (k/4*2 + k%2), HI if k%4 >= 2.
            let (mut lw, mut hw) = ([0u32; 4], [0u32; 4]);
            match op {
                Pmulth | Pmaddh | Pmsubh => {
                    for (k, &pk) in p.iter().enumerate() {
                        let (dst, j) = if k % 4 < 2 {
                            (&mut lw, k)
                        } else {
                            (&mut hw, k)
                        };
                        let j = j / 4 * 2 + j % 2;
                        let old = if k % 4 < 2 {
                            w(lo, j as u32)
                        } else {
                            w(hi, j as u32)
                        };
                        dst[j] = match op {
                            Pmaddh => old.wrapping_add(pk as u32),
                            Pmsubh => old.wrapping_sub(pk as u32),
                            _ => pk as u32,
                        };
                    }
                }
                _ => {
                    // Horizontal pairs: even word = p[2m+1] ± p[2m]; odd word
                    // (undefined in the manuals) = p[2m+1], or !p[2m+1] for
                    // PHMSBH (UNVERIFIED, D66).
                    for m in 0..4 {
                        let (a, b) = (p[2 * m + 1], p[2 * m]);
                        let (even, odd) = if op == Phmadh {
                            (a.wrapping_add(b), a)
                        } else {
                            (a.wrapping_sub(b), !a)
                        };
                        let dst = if m % 2 == 0 { &mut lw } else { &mut hw };
                        let j = m / 2 * 2;
                        dst[j] = even as u32;
                        dst[j + 1] = odd as u32;
                    }
                }
            }
            let nlo = from_lanes(32, lw.map(|x| x as u128));
            let nhi = from_lanes(32, hw.map(|x| x as u128));
            // rd = LO.w0, HI.w0, LO.w2, HI.w2 (after the update).
            let rd = from_lanes(32, [lw[0], hw[0], lw[2], hw[2]].map(|x| x as u128));
            HiLo {
                rd: Some(rd),
                lo: nlo,
                hi: nhi,
            }
        }
    }
}

/// PMFHL with the saturating formats: per pipeline (`l` = LO or LO1, `h` =
/// HI or HI1) the 64-bit rd half. fmt 2 = SLW: `h.w0:l.w0` as a signed
/// 64-bit value saturated to i32, sign-extended; fmt 4 = SH: halfwords
/// sat16(l.w0), sat16(l.w1), sat16(h.w0), sat16(h.w1).
pub fn pmfhl_sat(fmt: u8, l: u64, h: u64) -> u64 {
    if fmt == 2 {
        let v = ((h as u32 as u64) << 32 | l as u32 as u64) as i64;
        v.clamp(i32::MIN as i64, i32::MAX as i64) as u64
    } else {
        let s = |x: u64| (x as u32 as i32).clamp(i16::MIN as i32, i16::MAX as i32) as u16 as u64;
        s(l) | s(l >> 32) << 16 | s(h) << 32 | s(h >> 32) << 48
    }
}

/// MTSAB: SA = byte shift `(rs ^ imm) & 15`.
pub fn mtsab(rs: u64, imm: u16) -> u32 {
    (rs as u32 ^ imm as u32) & 15
}

/// MTSAH: SA = halfword shift `(rs ^ imm) & 7`, kept as bytes (× 2).
pub fn mtsah(rs: u64, imm: u16) -> u32 {
    ((rs as u32 ^ imm as u32) & 7) * 2
}

/// QFSRV: the 256-bit `rs:rt` shifted right by `sa` bytes (`sa & 15`),
/// low 128 bits.
pub fn qfsrv(rs: u128, rt: u128, sa: u32) -> u128 {
    let s = (sa & 15) * 8;
    if s == 0 {
        rt
    } else {
        rt >> s | rs << (128 - s)
    }
}

/// The SA register's valid bits (byte count 0..=15, D66).
pub const SA_MASK: u32 = 15;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_unique_across_all_mmi_tables() {
        let mut seen = std::collections::HashSet::new();
        for op in crate::mmi::ALL {
            assert!(seen.insert(crate::mmi::encoding(op)));
        }
        for op in ALL_PERM {
            assert!(seen.insert(perm_encoding(op)), "{op:?}");
            assert_eq!(
                perm_from_encoding(perm_encoding(op).0, perm_encoding(op).1),
                Some(op)
            );
        }
        for op in ALL_HILO {
            assert!(seen.insert(hilo_encoding(op)), "{op:?}");
            assert_eq!(
                hilo_from_encoding(hilo_encoding(op).0, hilo_encoding(op).1),
                Some(op)
            );
        }
        assert!(seen.insert(QFSRV_ENC));
        for op in ALL_SHIFT {
            assert_eq!(shift_from_funct(shift_funct(op)), Some(op));
        }
    }

    #[test]
    fn small_known_values() {
        let v = from_lanes(32, [0x11, 0x22, 0x33, 0x44]);
        let s = from_lanes(32, [0xA1, 0xA2, 0xA3, 0xA4]);
        assert_eq!(
            perm(Pperm::Pextlw, s, v),
            from_lanes(32, [0x11, 0xA1, 0x22, 0xA2])
        );
        assert_eq!(
            perm(Pperm::Pextuw, s, v),
            from_lanes(32, [0x33, 0xA3, 0x44, 0xA4])
        );
        assert_eq!(
            perm(Pperm::Ppacw, s, v),
            from_lanes(32, [0x11, 0x33, 0xA1, 0xA3])
        );
        assert_eq!(
            perm(Pperm::Prot3w, 0, v),
            from_lanes(32, [0x22, 0x33, 0x11, 0x44])
        );
        assert_eq!(
            perm(Pperm::Pcpyld, s, v),
            from_lanes(32, [0x11, 0x22, 0xA1, 0xA2])
        );
        assert_eq!(
            perm(Pperm::Pcpyud, s, v),
            from_lanes(32, [0xA3, 0xA4, 0x33, 0x44])
        );
        assert_eq!(
            perm(
                Pperm::Pabsw,
                0,
                from_lanes(32, [0x8000_0000, 0xFFFF_FFFF, 5, 0])
            ),
            from_lanes(32, [0x7FFF_FFFF, 1, 5, 0])
        );
        assert_eq!(shift(Pshift::Psrah, 0x8000, 15), 0xFFFF);
        assert_eq!(qfsrv(1, 0, 15), 1 << 8);
        assert_eq!(mtsah(3, 0), 6);
        let r = hilo(Philo::Pmultw, 0xFFFF_FFFF, 2, 0, 0);
        assert_eq!(r.rd, Some(u64::MAX as u128 - 1));
        assert_eq!(r.lo, u64::MAX as u128 - 1);
        assert_eq!(r.hi, u64::MAX as u128);
    }
}
