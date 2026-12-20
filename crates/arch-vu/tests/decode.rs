// SPDX-License-Identifier: GPL-3.0-or-later
//! Decoder tests: cross-check of the arch-vu upper decoder against the EE
//! COP2 macro decoder of arch-mips, encode/decode round trips, op count.

use pc_port_arch_mips::isa::{self as ee, Op, VuUnary};
use pc_port_arch_vu::isa::{
    self as vu, arith, arith_forms, decode_upper, encode_upper, UnOp, Upper, BIT_D, BIT_E, BIT_I,
    BIT_M, BIT_T,
};
use std::collections::HashSet;

/// Small deterministic splitmix64.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn u32(&mut self) -> u32 {
        (self.next() >> 32) as u32
    }
    fn reg(&mut self) -> u8 {
        (self.u32() & 31) as u8
    }
}

/// Comparable form shared by both decoders.
#[derive(Debug, PartialEq)]
enum Common {
    Arith(Upper),
    Un(Upper),
    Clip(u8, u8),
    Nop,
    /// Valid EE macro-mode op that has no upper counterpart.
    MacroOnly(&'static str),
    Reserved,
}

fn from_ee(op: &Op) -> Common {
    match *op {
        Op::Vu {
            op,
            src,
            acc,
            dest,
            fd,
            fs,
            ft,
        } => Common::Arith(arith(op, src, acc, dest, fd, fs, ft)),
        Op::VuUn { op, dest, ft, fs } => match op {
            VuUnary::Itof(n) => Common::Un(Upper::Un {
                op: UnOp::Itof(n),
                dest,
                ft,
                fs,
            }),
            VuUnary::Ftoi(n) => Common::Un(Upper::Un {
                op: UnOp::Ftoi(n),
                dest,
                ft,
                fs,
            }),
            VuUnary::Abs => Common::Un(Upper::Un {
                op: UnOp::Abs,
                dest,
                ft,
                fs,
            }),
            VuUnary::Move => Common::MacroOnly("vmove"),
            VuUnary::Mr32 => Common::MacroOnly("vmr32"),
        },
        Op::VuClip { fs, ft } => Common::Clip(fs, ft),
        Op::VuNop { waitq: false } => Common::Nop,
        Op::VuNop { waitq: true } => Common::MacroOnly("vwaitq"),
        Op::VuDiv { .. } => Common::MacroOnly("vdiv/vsqrt/vrsqrt"),
        Op::VuMtir { .. } => Common::MacroOnly("vmtir"),
        Op::VuMfir { .. } => Common::MacroOnly("vmfir"),
        Op::VuIalu { .. } => Common::MacroOnly("viadd/visub/viand/vior"),
        Op::VuIaddi { .. } => Common::MacroOnly("viaddi"),
        Op::VuCallms { .. } => Common::MacroOnly("vcallms"),
        Op::VuCallmsr => Common::MacroOnly("vcallmsr"),
        Op::VuMem { .. } => Common::MacroOnly("vilwr/viswr/vlqi/vsqi/vlqd/vsqd"),
        Op::VuR { .. } => Common::MacroOnly("vrnext/vrget/vrinit/vrxor"),
        Op::Reserved(_) => Common::Reserved,
        ref o => panic!("unexpected EE op for a COP2 CO word: {o:?}"),
    }
}

fn from_vu(u: &Upper) -> Common {
    match *u {
        Upper::Arith { .. } => Common::Arith(*u),
        Upper::Un { .. } => Common::Un(*u),
        Upper::Clip { fs, ft } => Common::Clip(fs, ft),
        Upper::Nop => Common::Nop,
        Upper::Reserved(_) => Common::Reserved,
    }
}

/// EE macro word equivalent of an upper word (D59).
fn ee_word(u: u32) -> u32 {
    0x4A00_0000 | (u & 0x01FF_FFFF)
}

#[test]
fn cross_check_against_ee_decoder() {
    let mut rng = Rng(0x5EED_0001);
    let mut macro_only: HashSet<&str> = HashSet::new();
    let mut agreed = 0u32;
    let mut checked = 0u32;
    for funct in 0u32..0x40 {
        let special = funct >= 0x3C;
        // bits 10..6: the second table index for 0x3C..0x3F, else fd.
        let sas: Vec<u32> = if special {
            (0..32).collect()
        } else {
            (0..4).map(|_| rng.u32() & 31).collect()
        };
        for sa in sas {
            for dest in 0u32..16 {
                for _ in 0..3 {
                    let (ft, fs) = (rng.u32() & 31, rng.u32() & 31);
                    let u = dest << 21 | ft << 16 | fs << 11 | sa << 6 | funct;
                    let flags = rng.u32() & (BIT_I | BIT_E | BIT_M | BIT_D | BIT_T);
                    let a = decode_upper(u);
                    // Flag bits 31..27 must not matter.
                    assert_eq!(decode_upper(u | flags), a, "flags changed decode {u:#x}");
                    let e = ee::decode(ee_word(u));
                    // The EE word of an upper word with flag bits set is the same.
                    assert_eq!(ee::decode(ee_word(u | flags)), e);
                    let ce = from_ee(&e);
                    checked += 1;
                    match ce {
                        Common::MacroOnly(name) => {
                            macro_only.insert(name);
                            assert!(
                                matches!(a, Upper::Reserved(_)),
                                "{name} {u:#010x} must be Reserved in arch-vu, got {a:?}"
                            );
                        }
                        _ => {
                            assert_eq!(from_vu(&a), ce, "word {u:#010x}");
                            if !matches!(ce, Common::Reserved) {
                                agreed += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(agreed > 5000, "too few agreeing words: {agreed}");
    assert_eq!(checked, 60 * 4 * 16 * 3 + 4 * 32 * 16 * 3);
    // Every macro-only family is actually exercised.
    for n in [
        "vmove",
        "vmr32",
        "vwaitq",
        "vdiv/vsqrt/vrsqrt",
        "vmtir",
        "vmfir",
        "viadd/visub/viand/vior",
        "viaddi",
        "vcallms",
        "vcallmsr",
    ] {
        assert!(macro_only.contains(n), "family {n} not seen");
    }
}

#[test]
fn macro_only_codes_are_reserved_explicitly() {
    // (word, name): hand-built COP2 CO words with dest = fs = ft = 1.
    let base = 1u32 << 21 | 1 << 16 | 1 << 11;
    let sp1 = |code: u32| base | code; // special1, fd = 0
    let sp2 = |code: u32| base | ((code >> 2) << 6) | 0x3C | (code & 3);
    let list = [
        ("viadd", sp1(0x30)),
        ("visub", sp1(0x31)),
        ("viaddi", sp1(0x32)),
        ("viand", sp1(0x34)),
        ("vior", sp1(0x35)),
        ("vcallms", sp1(0x38)),
        ("vcallmsr", sp1(0x39)),
        ("vmove", sp2(0x30)),
        ("vmr32", sp2(0x31)),
        ("vdiv", sp2(0x38)),
        ("vsqrt", sp2(0x39)),
        ("vrsqrt", sp2(0x3A)),
        ("vwaitq", sp2(0x3B)),
        ("vmtir", sp2(0x3C)),
        ("vmfir", sp2(0x3D)),
    ];
    for (name, w) in list {
        assert!(
            !matches!(ee::decode(ee_word(w)), Op::Reserved(_)),
            "{name}: EE should know it"
        );
        assert!(
            matches!(decode_upper(w), Upper::Reserved(_)),
            "{name} {w:#x} must be Reserved in arch-vu"
        );
    }
}

#[test]
fn raw_words_decode_as_expected() {
    // Hand-assembled from the field layout, independent of encode_upper.
    assert_eq!(decode_upper(0x0000_02FF), Upper::Nop);
    assert_eq!(
        decode_upper(0x01E0_08A2),
        arith(vu::VuArith::Add, vu::VuSrc::I, false, 0b1111, 2, 1, 0)
    );
    // clipw.xyz vf1, vf2w: dest 1110, ft 2, fs 1, code 0x1F -> sa 7, funct 0x3F.
    assert_eq!(
        decode_upper(0x01C0_0000 | 2 << 16 | 1 << 11 | 7 << 6 | 0x3F),
        Upper::Clip { fs: 1, ft: 2 }
    );
    // Flag bits only: still a NOP.
    assert_eq!(decode_upper(0xF800_02FF), Upper::Nop);
}

#[test]
fn encode_matches_ee_encoder() {
    let mut rng = Rng(0xE2E2);
    for (op, src, acc) in arith_forms() {
        for _ in 0..16 {
            let dest = if op == vu::VuArith::Op {
                vu::DEST_XYZ
            } else {
                (rng.u32() & 15) as u8
            };
            let (fd, fs, ft) = (rng.reg(), rng.reg(), rng.reg());
            let u = arith(op, src, acc, dest, fd, fs, ft);
            let e = ee::vu_op(op, src, acc, dest, fd, fs, ft);
            assert_eq!(ee_word(encode_upper(&u)), ee::encode(&e), "{u:?}");
        }
    }
}

fn random_upper_forms(rng: &mut Rng) -> Vec<Upper> {
    let mut v = Vec::new();
    for (op, src, acc) in arith_forms() {
        for _ in 0..24 {
            let dest = if op == vu::VuArith::Op {
                vu::DEST_XYZ
            } else {
                (rng.u32() & 15) as u8
            };
            v.push(arith(op, src, acc, dest, rng.reg(), rng.reg(), rng.reg()));
        }
    }
    for n in 0..4u8 {
        for op in [UnOp::Itof(n), UnOp::Ftoi(n)] {
            for _ in 0..24 {
                v.push(Upper::Un {
                    op,
                    dest: (rng.u32() & 15) as u8,
                    ft: rng.reg(),
                    fs: rng.reg(),
                });
            }
        }
    }
    for _ in 0..24 {
        v.push(Upper::Un {
            op: UnOp::Abs,
            dest: (rng.u32() & 15) as u8,
            ft: rng.reg(),
            fs: rng.reg(),
        });
        v.push(Upper::Clip {
            fs: rng.reg(),
            ft: rng.reg(),
        });
    }
    v.push(Upper::Nop);
    v
}

#[test]
fn encode_decode_round_trip() {
    let mut rng = Rng(0xAB_CDEF);
    let forms = random_upper_forms(&mut rng);
    assert!(forms.len() > 2000);
    for u in &forms {
        let w = encode_upper(u);
        assert_eq!(w & 0xFE00_0000, 0, "flag/unused bits must be zero");
        assert_eq!(decode_upper(w), *u, "round trip of {u:?} via {w:#x}");
    }
    assert_eq!(encode_upper(&Upper::Nop), 0x0000_02FF);
}

#[test]
fn decode_encode_decode_is_stable() {
    let mut rng = Rng(0x1234_5678);
    let mut valid = 0u32;
    for _ in 0..200_000 {
        let w = rng.u32();
        let d = decode_upper(w);
        let re = encode_upper(&d);
        assert_eq!(decode_upper(re), d, "word {w:#x}");
        match d {
            Upper::Reserved(p) => assert_eq!(p, w & 0x07FF_FFFF),
            _ => valid += 1,
        }
    }
    assert!(valid > 1000, "random words rarely valid: {valid}");
}

/// Kind of a valid upper op (everything but the register/dest fields).
fn kind(u: &Upper) -> Option<String> {
    match *u {
        Upper::Arith { op, src, acc, .. } => Some(format!("{op:?}/{src:?}/{acc}")),
        Upper::Un { op, .. } => Some(format!("{op:?}")),
        Upper::Clip { .. } => Some("Clip".into()),
        Upper::Nop => Some("Nop".into()),
        Upper::Reserved(_) => None,
    }
}

#[test]
fn valid_op_kind_count() {
    // Scan the whole (funct, bits 10..6, dest) space once.
    let mut kinds: HashSet<String> = HashSet::new();
    for funct in 0u32..0x40 {
        for sa in 0u32..32 {
            for dest in 0u32..16 {
                let w = dest << 21 | 1 << 16 | 1 << 11 | sa << 6 | funct;
                if let Some(k) = kind(&decode_upper(w)) {
                    kinds.insert(k);
                }
            }
        }
    }
    // Expected: arithmetic = 2 acc x (5 ops x 7 sources + OP) + MAX/MINI
    // 2 x 6 = 72 + 12 = 84; unary = ITOF x4 + FTOI x4 + ABS = 9; CLIP, NOP.
    assert_eq!(kinds.len(), 84 + 9 + 2);
    assert_eq!(kinds.len(), 95);
    // And agrees with the form table.
    assert_eq!(arith_forms().len(), 84);
}
