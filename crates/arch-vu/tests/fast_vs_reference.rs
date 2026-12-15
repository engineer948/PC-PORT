// SPDX-License-Identifier: GPL-3.0-or-later
//! The fast interpreter (decode cache, fused lane flags, slice loads/stores)
//! against the frozen pre-speed-up copy (`Vu::step_reference`): random
//! programs from random register/memory states must leave identical state
//! after every pair, also when micro memory is rewritten between runs.

use pc_port_arch_vu::isa::{self, arith_forms, encode_upper, UnOp, Upper};
use pc_port_arch_vu::{Vu, VuKind};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A float bit pattern biased towards interesting values.
fn float(r: &mut Rng) -> u32 {
    match r.below(8) {
        0 => 0,
        1 => 0x8000_0000,
        2 => 0x7FFF_FFFF,
        3 => (r.next() as u32) & 0x807F_FFFF, // exponent 0
        4 => (r.next() as u32) | 0x7F00_0000, // huge
        _ => ((r.below(40) as u32 + 107) << 23) | (r.next() as u32 & 0x807F_FFFF),
    }
}

fn upper_word(r: &mut Rng, forms: &[(isa::VuArith, isa::VuSrc, bool)]) -> u32 {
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

fn lower_word(r: &mut Rng) -> u32 {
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
            0x40, 0x41, 0x42, 0x43, 0x64, 0x68, 0x69, 0x6C, 0x70, 0x71, 0x72, 0x73, 0x76, 0x78,
            0x79, 0x7A, 0x7B,
        ];
        let c = codes[r.below(codes.len() as u64) as usize];
        w = (w & !0x7FF) | (c >> 2) << 6 | 0x3C | (c & 3);
    }
    w
}

fn random_vu(r: &mut Rng, kind: VuKind) -> Vu {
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

fn program(r: &mut Rng, v: &mut Vu, pairs: u32, forms: &[(isa::VuArith, isa::VuSrc, bool)]) {
    for p in 0..pairs {
        let (l, u) = (lower_word(r), upper_word(r, forms));
        v.put_pair(8 * p, l, u);
    }
}

#[test]
fn fast_step_equals_reference_on_random_programs() {
    let forms = arith_forms();
    let mut r = Rng(0x0123_4567_89AB_CDEF);
    let mut steps = 0u64;
    for case in 0..600 {
        let kind = if case % 5 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let mut a = random_vu(&mut r, kind);
        program(&mut r, &mut a, 64, &forms);
        let start = 8 * r.below(64) as u32;
        a.start(start);
        let mut b = a.clone();
        for _ in 0..400 {
            let (x, y) = (a.step(), b.step_reference());
            assert_eq!(x, y, "case {case}");
            assert_eq!(a, b, "case {case}");
            steps += 1;
            if x != Ok(true) {
                break;
            }
        }
    }
    assert!(steps > 20_000, "{steps}");
}

/// The decode cache must notice a rewritten pair (MPG over a cached
/// program, or an EE store into micro memory) without any invalidation.
#[test]
fn rewritten_micro_memory_is_decoded_again() {
    let forms = arith_forms();
    let mut r = Rng(42);
    for _ in 0..50 {
        let mut a = random_vu(&mut r, VuKind::Vu1);
        program(&mut r, &mut a, 32, &forms);
        let mut b = a.clone();
        for round in 0..4 {
            a.start(0);
            b.start(0);
            assert_eq!(a.run(200), b.run_reference(200), "round {round}");
            assert_eq!(a, b);
            // Rewrite a few pairs in place, both through put_pair and raw
            // bytes (like the VIF MPG path does).
            for _ in 0..4 {
                let p = 8 * r.below(32) as u32;
                let (l, u) = (lower_word(&mut r), upper_word(&mut r, &forms));
                a.put_pair(p, l, u);
                b.micro[p as usize..p as usize + 4].copy_from_slice(&l.to_le_bytes());
                b.micro[p as usize + 4..p as usize + 8].copy_from_slice(&u.to_le_bytes());
            }
        }
    }
}
