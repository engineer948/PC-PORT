// SPDX-License-Identifier: GPL-3.0-or-later
//! R5900 MMI parallel operations, part 1 (DECISIONS D65): lane-wise add/sub
//! (wrapping, signed-saturating, unsigned-saturating), compares, max/min and
//! 128-bit logic, plus PLZCW. This module is the oracle semantics; the lifter
//! (`lift.rs`) builds the same lane operations in IR.
//!
//! Encodings (MMI0..3 = opcode 0x1C with funct 0x08/0x28/0x09/0x29, sub-op in
//! bits 10..6) were cross-checked against the ghidra-emotionengine SLEIGH spec
//! (Apache-2.0; facts only, see CREDITS.md). Semantics are the standard lane
//! definitions; every lane op acts on the two 64-bit halves of a 128-bit GPR
//! independently (D30), so [`half`] is applied to (low, low) and (high, high).

/// A lane-wise MMI op `rd = op(rs, rt)` on 128-bit GPRs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pmmi {
    Paddw,
    Psubw,
    Paddh,
    Psubh,
    Paddb,
    Psubb,
    Paddsw,
    Psubsw,
    Paddsh,
    Psubsh,
    Paddsb,
    Psubsb,
    Padduw,
    Psubuw,
    Padduh,
    Psubuh,
    Paddub,
    Psubub,
    Pcgtw,
    Pcgth,
    Pcgtb,
    Pceqw,
    Pceqh,
    Pceqb,
    Pmaxw,
    Pmaxh,
    Pminw,
    Pminh,
    Pand,
    Por,
    Pxor,
    Pnor,
}

/// Every [`Pmmi`] op, in table order.
pub const ALL: [Pmmi; 32] = {
    use Pmmi::*;
    [
        Paddw, Psubw, Paddh, Psubh, Paddb, Psubb, Paddsw, Psubsw, Paddsh, Psubsh, Paddsb, Psubsb,
        Padduw, Psubuw, Padduh, Psubuh, Paddub, Psubub, Pcgtw, Pcgth, Pcgtb, Pceqw, Pceqh, Pceqb,
        Pmaxw, Pmaxh, Pminw, Pminh, Pand, Por, Pxor, Pnor,
    ]
};

/// The arithmetic kind of a lane op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneKind {
    Add,
    Sub,
    AddSat,
    SubSat,
    AddUSat,
    SubUSat,
    Gt,
    Eq,
    Max,
    Min,
}

/// 128-bit bitwise ops (no lanes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logic {
    And,
    Or,
    Xor,
    Nor,
}

/// How `op` computes: `Ok((kind, lane bits))` or `Err(logic op)`.
pub fn shape(op: Pmmi) -> Result<(LaneKind, u32), Logic> {
    use LaneKind as K;
    use Pmmi::*;
    Ok(match op {
        Paddw => (K::Add, 32),
        Psubw => (K::Sub, 32),
        Paddh => (K::Add, 16),
        Psubh => (K::Sub, 16),
        Paddb => (K::Add, 8),
        Psubb => (K::Sub, 8),
        Paddsw => (K::AddSat, 32),
        Psubsw => (K::SubSat, 32),
        Paddsh => (K::AddSat, 16),
        Psubsh => (K::SubSat, 16),
        Paddsb => (K::AddSat, 8),
        Psubsb => (K::SubSat, 8),
        Padduw => (K::AddUSat, 32),
        Psubuw => (K::SubUSat, 32),
        Padduh => (K::AddUSat, 16),
        Psubuh => (K::SubUSat, 16),
        Paddub => (K::AddUSat, 8),
        Psubub => (K::SubUSat, 8),
        Pcgtw => (K::Gt, 32),
        Pcgth => (K::Gt, 16),
        Pcgtb => (K::Gt, 8),
        Pceqw => (K::Eq, 32),
        Pceqh => (K::Eq, 16),
        Pceqb => (K::Eq, 8),
        Pmaxw => (K::Max, 32),
        Pmaxh => (K::Max, 16),
        Pminw => (K::Min, 32),
        Pminh => (K::Min, 16),
        Pand => return Err(Logic::And),
        Por => return Err(Logic::Or),
        Pxor => return Err(Logic::Xor),
        Pnor => return Err(Logic::Nor),
    })
}

/// (MMI funct, sub-op in bits 10..6) of `op`.
pub fn encoding(op: Pmmi) -> (u32, u32) {
    use Pmmi::*;
    const MMI0: u32 = 0x08;
    const MMI1: u32 = 0x28;
    const MMI2: u32 = 0x09;
    const MMI3: u32 = 0x29;
    match op {
        Paddw => (MMI0, 0x00),
        Psubw => (MMI0, 0x01),
        Pcgtw => (MMI0, 0x02),
        Pmaxw => (MMI0, 0x03),
        Paddh => (MMI0, 0x04),
        Psubh => (MMI0, 0x05),
        Pcgth => (MMI0, 0x06),
        Pmaxh => (MMI0, 0x07),
        Paddb => (MMI0, 0x08),
        Psubb => (MMI0, 0x09),
        Pcgtb => (MMI0, 0x0A),
        Paddsw => (MMI0, 0x10),
        Psubsw => (MMI0, 0x11),
        Paddsh => (MMI0, 0x14),
        Psubsh => (MMI0, 0x15),
        Paddsb => (MMI0, 0x18),
        Psubsb => (MMI0, 0x19),
        Pceqw => (MMI1, 0x02),
        Pminw => (MMI1, 0x03),
        Pceqh => (MMI1, 0x06),
        Pminh => (MMI1, 0x07),
        Pceqb => (MMI1, 0x0A),
        Padduw => (MMI1, 0x10),
        Psubuw => (MMI1, 0x11),
        Padduh => (MMI1, 0x14),
        Psubuh => (MMI1, 0x15),
        Paddub => (MMI1, 0x18),
        Psubub => (MMI1, 0x19),
        Pand => (MMI2, 0x12),
        Pxor => (MMI2, 0x13),
        Por => (MMI3, 0x12),
        Pnor => (MMI3, 0x13),
    }
}

/// The op with encoding (`funct`, `sub`), if any.
pub fn from_encoding(funct: u32, sub: u32) -> Option<Pmmi> {
    ALL.into_iter().find(|&op| encoding(op) == (funct, sub))
}

/// Assembler mnemonic.
pub fn name(op: Pmmi) -> &'static str {
    use Pmmi::*;
    match op {
        Paddw => "paddw",
        Psubw => "psubw",
        Paddh => "paddh",
        Psubh => "psubh",
        Paddb => "paddb",
        Psubb => "psubb",
        Paddsw => "paddsw",
        Psubsw => "psubsw",
        Paddsh => "paddsh",
        Psubsh => "psubsh",
        Paddsb => "paddsb",
        Psubsb => "psubsb",
        Padduw => "padduw",
        Psubuw => "psubuw",
        Padduh => "padduh",
        Psubuh => "psubuh",
        Paddub => "paddub",
        Psubub => "psubub",
        Pcgtw => "pcgtw",
        Pcgth => "pcgth",
        Pcgtb => "pcgtb",
        Pceqw => "pceqw",
        Pceqh => "pceqh",
        Pceqb => "pceqb",
        Pmaxw => "pmaxw",
        Pmaxh => "pmaxh",
        Pminw => "pminw",
        Pminh => "pminh",
        Pand => "pand",
        Por => "por",
        Pxor => "pxor",
        Pnor => "pnor",
    }
}

/// One lane: `a`, `b` are the lane's bits (zero-extended, `bits` wide);
/// returns the result lane (zero-extended).
pub fn lane(kind: LaneKind, bits: u32, a: u64, b: u64) -> u64 {
    let mask = u64::MAX >> (64 - bits);
    let sx = |x: u64| ((x << (64 - bits)) as i64) >> (64 - bits);
    let (smin, smax) = (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1);
    let (sa, sb) = (sx(a), sx(b));
    let r = match kind {
        LaneKind::Add => a.wrapping_add(b),
        LaneKind::Sub => a.wrapping_sub(b),
        LaneKind::AddSat => (sa + sb).clamp(smin, smax) as u64,
        LaneKind::SubSat => (sa - sb).clamp(smin, smax) as u64,
        LaneKind::AddUSat => (a + b).min(mask),
        LaneKind::SubUSat => a.saturating_sub(b),
        LaneKind::Gt => {
            if sa > sb {
                mask
            } else {
                0
            }
        }
        LaneKind::Eq => {
            if a == b {
                mask
            } else {
                0
            }
        }
        LaneKind::Max => {
            if sa > sb {
                a
            } else {
                b
            }
        }
        LaneKind::Min => {
            if sa < sb {
                a
            } else {
                b
            }
        }
    };
    r & mask
}

/// `op` on one 64-bit half: `a` from rs, `b` from rt.
pub fn half(op: Pmmi, a: u64, b: u64) -> u64 {
    match shape(op) {
        Err(Logic::And) => a & b,
        Err(Logic::Or) => a | b,
        Err(Logic::Xor) => a ^ b,
        Err(Logic::Nor) => !(a | b),
        Ok((kind, bits)) => {
            let mask = u64::MAX >> (64 - bits);
            (0..64 / bits).fold(0, |acc, k| {
                let s = k * bits;
                acc | lane(kind, bits, a >> s & mask, b >> s & mask) << s
            })
        }
    }
}

/// PLZCW on the low 64 bits of rs: per 32-bit word, the number of leading
/// bits equal to the sign bit, minus 1 (0..=31). The upper 64 bits of rd
/// are not written.
pub fn plzcw(x: u64) -> u64 {
    let word = |w: u32| {
        let v = if (w as i32) < 0 { !w } else { w };
        (v.leading_zeros() - 1) as u64
    };
    word(x as u32) | word((x >> 32) as u32) << 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_are_unique_and_round_trip() {
        for op in ALL {
            let (f, s) = encoding(op);
            assert_eq!(from_encoding(f, s), Some(op), "{op:?}");
        }
    }

    #[test]
    fn plzcw_known_values() {
        assert_eq!(plzcw(0), 31 | 31 << 32);
        assert_eq!(plzcw(0xFFFF_FFFF_FFFF_FFFF), 31 | 31 << 32);
        assert_eq!(plzcw(0x0000_0001), 30 | 31 << 32);
        assert_eq!(plzcw(0x4000_0000_8000_0000), 0);
        assert_eq!(plzcw(0x0001_0000), 14 | 31 << 32);
    }

    #[test]
    fn saturation_edges() {
        assert_eq!(half(Pmmi::Paddsh, 0x7FFF, 1), 0x7FFF);
        assert_eq!(half(Pmmi::Psubsh, 0x8000, 1), 0x8000);
        assert_eq!(half(Pmmi::Paddub, 0xF0, 0x20), 0xFF);
        assert_eq!(half(Pmmi::Psubub, 0x10, 0x20), 0);
        assert_eq!(half(Pmmi::Paddsw, 0x7FFF_FFFF, 0x7FFF_FFFF), 0x7FFF_FFFF);
        assert_eq!(
            half(Pmmi::Padduw, 0xFFFF_FFFF << 32, 1 << 32),
            0xFFFF_FFFF << 32
        );
    }
}
