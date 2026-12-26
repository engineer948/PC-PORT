// SPDX-License-Identifier: GPL-3.0-or-later
//! Random VU programs and states shared by the differential tests
//! (`fast_vs_reference`, `block_vs_reference`).

#![allow(dead_code)]

use pc_port_arch_vu::isa::{self, encode_upper, UnOp, Upper};
use pc_port_arch_vu::{Vu, VuKind};

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A float bit pattern biased towards interesting values.
pub fn float(r: &mut Rng) -> u32 {
    match r.below(8) {
        0 => 0,
        1 => 0x8000_0000,
        2 => 0x7FFF_FFFF,
        3 => (r.next() as u32) & 0x807F_FFFF, // exponent 0
        4 => (r.next() as u32) | 0x7F00_0000, // huge
        _ => ((r.below(40) as u32 + 107) << 23) | (r.next() as u32 & 0x807F_FFFF),
    }
}

pub fn upper_word(r: &mut Rng, forms: &[(isa::VuArith, isa::VuSrc, bool)]) -> u32 {
    let reg = |r: &mut Rng| r.below(8) as u8;
    let dest = r.below(16) as u8;
    let u = match r.below(10) {
        0 => Upper::Nop,
        1 => Upper::Un {
            op: match r.below(3) {
                0 => UnOp::Itof(r.below(4) as u8),
                1 => UnOp::Ftoi(r.below(4) as u8),
                _ => UnOp::Abs,
            },
            dest,
            ft: reg(r),
            fs: reg(r),
        },
        2 => Upper::Clip {
            fs: reg(r),
            ft: reg(r),
        },
        _ => {
            let (op, src, acc) = forms[r.below(forms.len() as u64) as usize];
            let dest = if op == isa::VuArith::Op {
                isa::DEST_XYZ
            } else {
                dest
            };
            isa::arith(op, src, acc, dest, reg(r), reg(r), reg(r))
        }
    };
    let mut w = encode_upper(&u);
    if r.below(12) == 0 {
        w |= isa::BIT_I;
    }
    if r.below(40) == 0 {
        w |= isa::BIT_E;
    }
    if r.below(200) == 0 {
        w = r.next() as u32; // anything, mostly reserved
    }
    w
}

pub fn lower_word(r: &mut Rng) -> u32 {
    if r.below(4) == 0 {
        return isa::LOWER_NOP;
    }
    // Opcode bits 31..25 from the implemented families, fields random but
    // registers kept small so ops interact.
    let ops = [
        0x00, 0x01, 0x04, 0x05, 0x08, 0x09, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
        0x1A, 0x1B, 0x1C, 0x20, 0x21, 0x28, 0x29, 0x2C, 0x2D, 0x2E, 0x2F, 0x40, 0x40, 0x40, 0x40,
    ];
    let op = ops[r.below(ops.len() as u64) as usize];
    let mut w = (op << 25) | (r.next() as u32 & 0x01FF_FFFF);
    // Small register numbers (t, s fields) and short branch offsets.
    w &= !(0x18 << 16 | 0x18 << 11);
    if (0x20..=0x2F).contains(&op) {
        w = (w & !0x7FF) | (r.below(9) as u32).wrapping_sub(4) & 0x7FF;
    }
    if op == 0x40 && r.below(2) == 0 {
        // special2 forms incl. DIV/EFU/R/MFP/XTOP/XGKICK/MOVE/LQI/...
        let codes = [
            0x30, 0x31, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F,
            0x40, 0x41, 0x42, 0x43, 0x64, 0x68, 0x69, 0x6C, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75,
            0x76, 0x78, 0x79, 0x7A, 0x7B, 0x7C, 0x7D, 0x7E,
        ];
        let c = codes[r.below(codes.len() as u64) as usize];
        w = (w & !0x7FF) | (c >> 2) << 6 | 0x3C | (c & 3);
    }
    w
}

pub fn random_vu(r: &mut Rng, kind: VuKind) -> Vu {
    let mut v = Vu::new(kind);
    for x in v.vf.iter_mut().flatten() {
        *x = float(r);
    }
    for x in v.vi.iter_mut() {
        *x = r.below(64) as u16;
    }
    v.acc = std::array::from_fn(|_| float(r));
    v.i = float(r);
    v.q = float(r);
    v.r = r.next() as u32 & 0x7F_FFFF;
    v.top = r.below(1024) as u16;
    v.itop = r.below(1024) as u16;
    for b in v.data.iter_mut() {
        *b = r.next() as u8;
    }
    // Some float data so loads give sensible operands too.
    for k in (0..v.data.len()).step_by(4) {
        if r.below(2) == 0 {
            let f = float(r);
            v.data[k..k + 4].copy_from_slice(&f.to_le_bytes());
        }
    }
    v
}

pub fn program(r: &mut Rng, v: &mut Vu, pairs: u32, forms: &[(isa::VuArith, isa::VuSrc, bool)]) {
    for p in 0..pairs {
        let (l, u) = (lower_word(r), upper_word(r, forms));
        v.put_pair(8 * p, l, u);
    }
}

/// Lower word biased towards the D95 pipeline: FDIV ops, WAITQ, vf loads,
/// moves and stores on a handful of registers, so FDIV-busy stalls, WAITQ
/// stalls and vf read-after-write stalls happen constantly.
pub fn pipeline_lower(r: &mut Rng) -> u32 {
    let reg = |r: &mut Rng| r.below(5) as u32;
    let sp2 = |code: u32, f4: u32, t: u32, s: u32| {
        0x8000_0000 | f4 << 21 | t << 16 | s << 11 | (code >> 2) << 6 | 0x3C | (code & 3)
    };
    match r.below(10) {
        0 | 1 => sp2(0x38 + r.below(3) as u32, r.below(16) as u32, reg(r), reg(r)),
        2 => sp2(0x3B, 0, 0, 0),                            // WAITQ
        3 => sp2(0x30, r.below(16) as u32, reg(r), reg(r)), // MOVE
        4 => sp2(0x31, r.below(16) as u32, reg(r), reg(r)), // MR32
        // LQ / SQ ft|fs, 0(vi0..vi3) + small imm
        5 => {
            (r.below(16) as u32) << 21
                | reg(r) << 16
                | (r.below(4) as u32) << 11
                | r.below(8) as u32
        }
        6 => {
            0x01 << 25
                | (r.below(16) as u32) << 21
                | (r.below(4) as u32) << 16
                | reg(r) << 11
                | r.below(8) as u32
        }
        7 => sp2(0x3C, r.below(4) as u32, r.below(4) as u32, reg(r)), // MTIR
        _ => isa::LOWER_NOP,
    }
}

/// Upper word biased towards Q readers and FMAC writers of few registers.
pub fn pipeline_upper(r: &mut Rng) -> u32 {
    let reg = |r: &mut Rng| r.below(5) as u8;
    let dest = r.below(16) as u8;
    let u = match r.below(8) {
        0 | 1 => isa::arith(
            isa::VuArith::Mul,
            isa::VuSrc::Q,
            false,
            dest,
            reg(r),
            reg(r),
            0,
        ),
        2 => isa::arith(
            isa::VuArith::Madd,
            isa::VuSrc::Vec,
            false,
            dest,
            reg(r),
            reg(r),
            reg(r),
        ),
        3 => isa::arith(
            isa::VuArith::Add,
            isa::VuSrc::Bc(r.below(4) as u8),
            false,
            dest,
            reg(r),
            reg(r),
            reg(r),
        ),
        4 => isa::arith(
            isa::VuArith::Op,
            isa::VuSrc::Vec,
            r.below(2) == 0,
            isa::DEST_XYZ,
            reg(r),
            reg(r),
            reg(r),
        ),
        5 => Upper::Clip {
            fs: reg(r),
            ft: reg(r),
        },
        6 => Upper::Un {
            op: UnOp::Abs,
            dest,
            ft: reg(r),
            fs: reg(r),
        },
        _ => Upper::Nop,
    };
    let mut w = encode_upper(&u);
    if r.below(60) == 0 {
        w |= isa::BIT_E;
    }
    w
}

/// Lower word for the half-interaction test: the families that read or
/// write vf registers, flags, Q/P/R, plus loads/stores, branches and
/// XGKICK, with every register field limited to vi0..vi3 / vf0..vf3 so the
/// two halves of a pair constantly touch the same registers.
pub fn shared_lower(r: &mut Rng) -> u32 {
    let sp2 = |code: u32, f4: u32, t: u32, s: u32| {
        0x8000_0000 | f4 << 21 | t << 16 | s << 11 | (code >> 2) << 6 | 0x3C | (code & 3)
    };
    let reg = |r: &mut Rng| r.below(4) as u32;
    let f4 = |r: &mut Rng| r.below(16) as u32;
    match r.below(16) {
        // MOVE, MR32, MTIR, MFIR, MFP, WAITQ/WAITP-free vf movers.
        0 => sp2(0x30, f4(r), reg(r), reg(r)),
        1 => sp2(0x31, f4(r), reg(r), reg(r)),
        2 => sp2(0x3C, f4(r) & 3, reg(r), reg(r)),
        3 => sp2(0x3D, f4(r), reg(r), reg(r)),
        4 => sp2(0x64, f4(r), reg(r), 0),
        // DIV / SQRT / RSQRT.
        5 => sp2(0x38 + r.below(3) as u32, f4(r), reg(r), reg(r)),
        // EFU (ESADD.. ERSQRT) and R ops (RNEXT/RGET/RINIT/RXOR).
        6 => sp2(0x70 + r.below(4) as u32, f4(r), 0, reg(r)),
        7 => sp2(0x40 + r.below(4) as u32, f4(r), reg(r), reg(r)),
        // Flag ops: opcode 0x10..0x1B family with small immediates/regs.
        8 | 9 => {
            let op = [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x1A, 0x1B, 0x1C,
            ][r.below(12) as usize];
            (op << 25) | (r.next() as u32 & 0x01E7_E7FF) & !(0x18 << 16 | 0x18 << 11)
        }
        // LQ / SQ / LQI / SQD at small addresses.
        10 => (f4(r) << 21) | reg(r) << 16 | reg(r) << 11 | r.below(8) as u32,
        11 => 0x01 << 25 | (f4(r) << 21) | reg(r) << 16 | reg(r) << 11 | r.below(8) as u32,
        12 => sp2(0x34 + r.below(4) as u32, f4(r), reg(r), reg(r)),
        // IADDIU and short branches on vi0..vi3.
        13 => 0x08 << 25 | reg(r) << 16 | reg(r) << 11 | r.below(8) as u32,
        14 => {
            let op = 0x20 + r.below(10) as u32;
            (op << 25) | reg(r) << 16 | reg(r) << 11 | (r.below(7) as u32).wrapping_sub(3) & 0x7FF
        }
        // XGKICK (VU1; VU0 stops on it).
        _ => sp2(0x6C, 0, 0, reg(r)),
    }
}

/// Upper word for the half-interaction test: FMAC forms (all sources, ACC
/// and fd), MAX/MINI, CLIP, ITOF/FTOI/ABS and NOP on vf0..vf3, with random
/// M/D/T bits (ignored by the model) and occasional E and I bits.
pub fn shared_upper(r: &mut Rng, forms: &[(isa::VuArith, isa::VuSrc, bool)]) -> u32 {
    let reg = |r: &mut Rng| r.below(4) as u8;
    let dest = r.below(16) as u8;
    let u = match r.below(8) {
        0 => Upper::Nop,
        1 => Upper::Clip {
            fs: reg(r),
            ft: reg(r),
        },
        2 => Upper::Un {
            op: match r.below(3) {
                0 => UnOp::Itof(r.below(4) as u8),
                1 => UnOp::Ftoi(r.below(4) as u8),
                _ => UnOp::Abs,
            },
            dest,
            ft: reg(r),
            fs: reg(r),
        },
        _ => {
            let (op, src, acc) = forms[r.below(forms.len() as u64) as usize];
            let dest = if op == isa::VuArith::Op {
                isa::DEST_XYZ
            } else {
                dest
            };
            isa::arith(op, src, acc, dest, reg(r), reg(r), reg(r))
        }
    };
    let mut w =
        encode_upper(&u) | (r.below(8) as u32) << 27 & (isa::BIT_M | isa::BIT_D | isa::BIT_T);
    if r.below(30) == 0 {
        w |= isa::BIT_E;
    }
    if r.below(16) == 0 {
        w |= isa::BIT_I;
    }
    w
}
